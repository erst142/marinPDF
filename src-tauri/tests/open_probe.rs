//! Проба открытия документа: сколько памяти и времени берёт каждый шаг.
//!
//! Нужна, когда файл открывается медленно или приложение падает по памяти:
//! видно, какой именно шаг раздувается, а не «что-то при открытии».
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test open_probe -- --nocapture --ignored`
//!
//! Путь к файлу — `MARINPDF_OPEN_PDF`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use marinpdf_lib::{ops::info, pdfdoc, pdfium_engine, textprobe};
use sysinfo::{Pid, ProcessesToUpdate, System};

/// Пик рабочего набора процесса за время шага.
fn peak_sampler() -> (Arc<AtomicU64>, Arc<AtomicBool>, std::thread::JoinHandle<()>) {
    let peak = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let handle = {
        let peak = Arc::clone(&peak);
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let pid = Pid::from_u32(std::process::id());
            let pids = [pid];
            let Ok(mut system) = System::new() else { return };
            while !stop.load(Ordering::Relaxed) {
                system.refresh_processes(ProcessesToUpdate::Some(&pids), false);
                if let Some(process) = system.process(pid) {
                    peak.fetch_max(process.memory(), Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        })
    };
    (peak, stop, handle)
}

/// Выполняет шаг и печатает время и пик памяти.
fn step<T>(name: &str, action: impl FnOnce() -> T) -> T {
    let (peak, stop, handle) = peak_sampler();
    let started = Instant::now();
    let result = action();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    println!(
        "{name}: {elapsed:?}, пик {:.0} МБ",
        peak.load(Ordering::Relaxed) as f64 / 1_048_576.0
    );
    result
}

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn open_probe() {
    let Some(path) = std::env::var_os("MARINPDF_OPEN_PDF").map(PathBuf::from) else {
        println!("Задайте MARINPDF_OPEN_PDF");
        return;
    };
    println!("Файл: {}", path.display());

    step("lopdf: загрузка", || {
        let doc = pdfdoc::load(&path, None).expect("загрузить");
        std::hint::black_box(doc.objects.len());
    });

    step("lopdf: страницы + признак текста", || {
        let doc = pdfdoc::load(&path, None).expect("загрузить");
        let ids = pdfdoc::page_ids(&doc);
        let presence = textprobe::document_presence(&doc, &ids);
        println!("  страниц {}, текст на {}", ids.len(), presence.iter().filter(|p| p.is_present()).count());
    });

    let info = step("document_info", || info::document_info(&path, None).expect("сведения"));
    println!("  страниц {}", info.page_count);

    let outline = step("outline", || info::outline(&path, None).expect("оглавление"));
    println!("  корней {}", outline.len());

    let doc = step("pdfium: открытие", || pdfium_engine::open(&path, None).expect("открыть"));
    println!("  страниц {}", doc.pages().len());

    step("pdfium: текстовый слой 1..=5", || {
        for number in 1..=5u32 {
            let layer = info::page_text_layer_of(&doc, number).expect("слой");
            std::hint::black_box(layer.lines.len());
        }
    });

    step("pdfium: эскизы 1..=5", || {
        for index in 0..5 {
            let page = doc.pages().get(index).expect("страница");
            let image = info::render_thumbnail_image(&page, 200).expect("эскиз");
            std::hint::black_box(image);
        }
    });

    step("pdfium: лист 1 в 150 dpi", || {
        let page = doc.pages().get(0).expect("страница");
        let image = info::render_page_image(&page, 150).expect("растр");
        std::hint::black_box(image);
    });

    step("pdfium: все страницы — глифы", || {
        let total = doc.pages().len();
        for index in 0..total {
            let page = doc.pages().get(index as i32).expect("страница");
            let glyphs = info::page_glyphs(&page).expect("глифы");
            std::hint::black_box(glyphs.len());
        }
    });
}
