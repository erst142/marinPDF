//! Замер разделения: старый путь (клон документа с вырезанием) против нового
//! (импорт страниц в пустой документ).
//!
//! Тест помечен `#[ignore]`: он долгий и нужен только для замеров.
//!
//! Запуск:
//!
//! ```text
//! cargo test --manifest-path src-tauri/Cargo.toml --test bench_split -- --ignored --nocapture
//! ```
//!
//! Путь к файлу можно задать переменной `MARINPDF_BENCH_PDF`; по умолчанию
//! берётся книга на 520 листов из корпуса.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lopdf::{dictionary, Document, Object, Stream};
use sysinfo::{get_current_pid, ProcessesToUpdate, System};

use marinpdf_lib::pdfdoc;

/// Следит за памятью процесса и запоминает пик.
struct MemoryWatcher {
    stop: Arc<AtomicBool>,
    peak: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MemoryWatcher {
    fn start() -> MemoryWatcher {
        let stop = Arc::new(AtomicBool::new(false));
        let peak = Arc::new(AtomicU64::new(0));
        let (flag, counter) = (stop.clone(), peak.clone());
        let handle = std::thread::spawn(move || {
            let Ok(pid) = get_current_pid() else {
                return;
            };
            let Ok(mut system) = System::new() else {
                return;
            };
            while !flag.load(Ordering::Relaxed) {
                system.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
                if let Some(process) = system.process(pid) {
                    counter.fetch_max(process.memory(), Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        MemoryWatcher {
            stop,
            peak,
            handle: Some(handle),
        }
    }

    /// Останавливает слежение и отдаёт пик в мегабайтах.
    fn peak_mb(&mut self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.peak.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0)
    }
}

/// Группы страниц: по `размер` страниц в каждой.
fn группы(всего: u32, размер: u32) -> Vec<Vec<u32>> {
    (1..=всего)
        .collect::<Vec<u32>>()
        .chunks(размер as usize)
        .map(|chunk| chunk.to_vec())
        .collect()
}

/// Старый путь: клон всего документа и вырезание лишних страниц.
fn разделение_старым(
    base: &Document,
    группы: &[Vec<u32>],
    папка: &Path,
) -> std::io::Result<(Duration, u64)> {
    let всего = pdfdoc::page_count(base);
    let начало = Instant::now();
    let mut байт = 0u64;
    for (номер, группа) in группы.iter().enumerate() {
        let mut doc = base.clone();
        let keep: HashSet<u32> = группа.iter().copied().collect();
        let keep_ids = pdfdoc::page_ids_for(&doc, &keep);
        if keep_ids.len() as u32 != всего {
            pdfdoc::retain_pages(&mut doc, &keep_ids).expect("вырезать страницы");
        }
        let путь = папка.join(format!("старый-{номер}.pdf"));
        pdfdoc::save(&mut doc, &путь).expect("записать документ");
        байт += std::fs::metadata(&путь).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&путь);
    }
    Ok((начало.elapsed(), байт))
}

/// Новый путь: импорт нужных страниц в пустой документ.
fn разделение_новым(
    base: &Document,
    группы: &[Vec<u32>],
    папка: &Path,
) -> std::io::Result<(Duration, u64)> {
    let начало = Instant::now();
    let mut байт = 0u64;
    for (номер, группа) in группы.iter().enumerate() {
        let keep: HashSet<u32> = группа.iter().copied().collect();
        let keep_ids = pdfdoc::page_ids_for(base, &keep);
        let mut doc = pdfdoc::import_pages(base, &keep_ids).expect("импортировать страницы");
        let путь = папка.join(format!("новый-{номер}.pdf"));
        pdfdoc::save(&mut doc, &путь).expect("записать документ");
        байт += std::fs::metadata(&путь).map(|m| m.len()).unwrap_or(0);
        let _ = std::fs::remove_file(&путь);
    }
    Ok((начало.elapsed(), байт))
}

/// Извлечение нескольких страниц: старое (вырезание из документа) и новое
/// (импорт в пустой документ).
fn извлечение_старым(base: &Document, номера: &[u32], папка: &Path) -> (Duration, u64) {
    let начало = Instant::now();
    let keep: HashSet<u32> = номера.iter().copied().collect();
    let keep_ids = pdfdoc::page_ids_for(base, &keep);
    let mut doc = base.clone();
    pdfdoc::retain_pages(&mut doc, &keep_ids).expect("вырезать страницы");
    let путь = папка.join("извлечение-старое.pdf");
    pdfdoc::save(&mut doc, &путь).expect("записать документ");
    let байт = std::fs::metadata(&путь).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_file(&путь);
    (начало.elapsed(), байт)
}

fn извлечение_новым(base: &Document, номера: &[u32], папка: &Path) -> (Duration, u64) {
    let начало = Instant::now();
    let keep: HashSet<u32> = номера.iter().copied().collect();
    let keep_ids = pdfdoc::page_ids_for(base, &keep);
    let mut doc = pdfdoc::import_pages(base, &keep_ids).expect("импортировать страницы");
    let путь = папка.join("извлечение-новое.pdf");
    pdfdoc::save(&mut doc, &путь).expect("записать документ");
    let байт = std::fs::metadata(&путь).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_file(&путь);
    (начало.elapsed(), байт)
}

/// Синтетический документ на `страниц` листов: текст, общий шрифт, рамка.
fn синтетический(путь: &Path, страниц: u32) -> Document {
    let mut doc = Document::with_version("1.7");
    let шрифт = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let mut листы = Vec::new();
    for номер in 1..=страниц {
        let содержимое = doc.add_object(Stream::new(
            dictionary! {},
            format!("BT /F1 12 Tf 72 720 Td (page {номер}) Tj ET").into_bytes(),
        ));
        листы.push(doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(шрифт) },
            },
            "Contents" => Object::Reference(содержимое),
        }));
    }
    let узел = doc.add_object(dictionary! {
        "Type" => "Pages",
        "Count" => Object::Integer(страниц as i64),
        "Kids" => Object::Array(листы.iter().copied().map(Object::Reference).collect()),
    });
    for лист in &листы {
        doc.get_dictionary_mut(*лист)
            .unwrap()
            .set("Parent", Object::Reference(узел));
    }
    let каталог = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(узел),
    });
    doc.trailer.set("Root", Object::Reference(каталог));
    let _ = std::fs::remove_file(путь);
    doc
}

/// Печатает строку замера и возвращает её же — так видно в выводе теста.
fn отчёт(имя: &str, время: Duration, пик: f64, байт: u64) {
    println!(
        "{имя:<28} время {:>8.2} с   пик памяти {:>7.1} МБ   вышло {:>7.1} МБ",
        время.as_secs_f64(),
        пик,
        байт as f64 / (1024.0 * 1024.0)
    );
}

#[test]
#[ignore = "долгий замер, запускается вручную"]
fn замер_разделения() {
    let mut складка = std::env::temp_dir();
    складка.push("marinpdf-bench");
    std::fs::create_dir_all(&складка).expect("папка для замеров");

    // --- Настоящая книга: 520 листов, 55 МБ ---
    let книга = match std::env::var("MARINPDF_BENCH_PDF") {
        Ok(путь) => PathBuf::from(путь),
        Err(_) => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("testdata")
            .join("djvu-corpus-pdf")
            .join("pathogenic_bacteria_1896.pdf"),
    };
    if книга.exists() {
        let разбор = Instant::now();
        let base = pdfdoc::load(&книга, None).expect("открыть книгу");
        let страниц = pdfdoc::page_count(&base);
        println!(
            "\n=== книга: {} ({} МБ, {} страниц, разбор {:.2} с) ===",
            книга.display(),
            std::fs::metadata(&книга).map(|m| m.len()).unwrap_or(0) as f64 / (1024.0 * 1024.0),
            страниц,
            разбор.elapsed().as_secs_f64()
        );

        for размер in [10u32, 1] {
            let группы = группы(страниц, размер);
            let подпись = if размер == 1 {
                "постранично".to_string()
            } else {
                format!("по {размер} страниц")
            };
            println!("\n-- разделение {подпись}: файлов {} --", группы.len());

            let mut watcher = MemoryWatcher::start();
            let (время, байт) = разделение_старым(&base, &группы, &складка).expect("старое разделение");
            let пик = watcher.peak_mb();
            отчёт("старое (клон+вырезание)", время, пик, байт);

            let mut watcher = MemoryWatcher::start();
            let (время, байт) = разделение_новым(&base, &группы, &складка).expect("новое разделение");
            let пик = watcher.peak_mb();
            отчёт("новое (импорт страниц)", время, пик, байт);
        }

        // --- Извлечение пяти страниц из книги ---
        println!("\n-- извлечение 5 страниц из книги --");
        let пять = [7u32, 8, 9, 10, 11];
        let mut watcher = MemoryWatcher::start();
        let (время, байт) = извлечение_старым(&base, &пять, &складка);
        let пик = watcher.peak_mb();
        отчёт("старое (вырезание)", время, пик, байт);

        let mut watcher = MemoryWatcher::start();
        let (время, байт) = извлечение_новым(&base, &пять, &складка);
        let пик = watcher.peak_mb();
        отчёт("новое (импорт страниц)", время, пик, байт);
    } else {
        println!("книги нет: {}", книга.display());
    }

    // --- Синтетический документ: 600 листов ---
    println!("\n=== синтетический документ: 600 страниц ===");
    let синтетика = синтетический(&складка.join("synthetic.pdf"), 600);
    let mut сохранить = Document::with_version("1.7");
    сохранить.objects = синтетика.objects.clone();
    сохранить.trailer = синтетика.trailer.clone();
    сохранить.max_id = синтетика.max_id;
    let путь_синтетики = складка.join("synthetic.pdf");
    pdfdoc::save(&mut сохранить, &путь_синтетики).expect("записать синтетику");
    let base = pdfdoc::load(&путь_синтетики, None).expect("открыть синтетику");

    for размер in [10u32, 1] {
        let группы = группы(600, размер);
        let подпись = if размер == 1 {
            "постранично".to_string()
        } else {
            format!("по {размер} страниц")
        };
        println!("\n-- разделение {подпись}: файлов {} --", группы.len());

        let mut watcher = MemoryWatcher::start();
        let (время, байт) = разделение_старым(&base, &группы, &складка).expect("старое разделение");
        let пик = watcher.peak_mb();
        отчёт("старое (клон+вырезание)", время, пик, байт);

        let mut watcher = MemoryWatcher::start();
        let (время, байт) = разделение_новым(&base, &группы, &складка).expect("новое разделение");
        let пик = watcher.peak_mb();
        отчёт("новое (импорт страниц)", время, пик, байт);
    }

    let _ = std::fs::remove_file(&путь_синтетики);
    let _ = std::fs::remove_dir(&складка);
}
