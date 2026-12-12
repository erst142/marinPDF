//! Замер объединения и чистки: сколько стоит склейка однотипных файлов и
//! что даёт дедупликация ресурсов.
//!
//! Тест помечен `#[ignore]`: он долгий и нужен только для замеров.
//!
//! Запуск:
//!
//! ```text
//! cargo test --manifest-path src-tauri/Cargo.toml --test bench_merge -- --ignored --nocapture
//! ```
//!
//! Путь к файлу можно задать переменной `MARINPDF_BENCH_PDF`; по умолчанию
//! берётся книга на 520 листов из корпуса.

use std::path::{Path, PathBuf};
use std::time::Instant;

use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::ops::convert_to;
use marinpdf_lib::ops::optimize;
use marinpdf_lib::ops::organize::{self, MergeOptions};
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::pdfdoc;

/// Размер файла в байтах.
fn размер(путь: &Path) -> u64 {
    std::fs::metadata(путь).map(|m| m.len()).unwrap_or(0)
}

/// Мбайты — так числа читаются.
fn мб(байт: u64) -> f64 {
    байт as f64 / (1024.0 * 1024.0)
}

#[test]
#[ignore = "долгий замер, запускается вручную"]
fn замер_объединения_и_чистки() {
    let складка = std::env::temp_dir().join("marinpdf-bench-merge");
    std::fs::create_dir_all(&складка).expect("папка для замеров");

    let книга = match std::env::var("MARINPDF_BENCH_PDF") {
        Ok(путь) => PathBuf::from(путь),
        Err(_) => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("testdata")
            .join("djvu-corpus-pdf")
            .join("pathogenic_bacteria_1896.pdf"),
    };
    if !книга.exists() {
        println!("книги нет: {}", книга.display());
        return;
    }

    let размер_книги = размер(&книга);
    let страниц = pdfdoc::page_count(&pdfdoc::load(&книга, None).expect("открыть книгу"));
    println!(
        "\n=== книга: {} ({:.1} МБ, {} страниц) ===",
        книга.display(),
        мб(размер_книги),
        страниц
    );

    // --- Объединение книги с собой ---
    //
    // Две копии одного файла: без дедупликации итог весит вдвое больше
    // исходника, с ней — примерно как один.
    let итог = складка.join("merge.pdf");
    let источники = vec![
        SourceRef {
            path: книга.to_string_lossy().to_string(),
            pages: None,
            password: None,
        },
        SourceRef {
            path: книга.to_string_lossy().to_string(),
            pages: None,
            password: None,
        },
    ];
    let начало = Instant::now();
    let операция = organize::merge(&источники, &итог, &MergeOptions::default()).expect("объединить");
    let время = начало.elapsed();
    let размер_итога = размер(&итог);
    println!(
        "\n-- объединение с собой: {:.2} с, {:.1} МБ (без дедупликации вышло бы ~{:.1} МБ) --",
        время.as_secs_f64(),
        мб(размер_итога),
        мб(размер_книги * 2)
    );
    for примечание in &операция.notes {
        println!("   {примечание}");
    }

    // --- Чистка документа ---
    let обычный = складка.join("plain.pdf");
    let чистый = складка.join("clean.pdf");

    let начало = Instant::now();
    {
        let mut doc = pdfdoc::load(&книга, None).expect("открыть книгу");
        pdfdoc::save(&mut doc, &обычный).expect("записать как есть");
    }
    let время_обычного = начало.elapsed();

    let начало = Instant::now();
    let отчёт = {
        let mut doc = pdfdoc::load(&книга, None).expect("открыть книгу");
        let отчёт = optimize::cleanup(&mut doc, true);
        pdfdoc::save(&mut doc, &чистый).expect("записать после чистки");
        отчёт
    };
    let время_чистого = начало.elapsed();

    println!(
        "\n-- чистка: {:.2} с против {:.2} с без неё --",
        время_чистого.as_secs_f64(),
        время_обычного.as_secs_f64()
    );
    println!(
        "   было {:.1} МБ → стало {:.1} МБ",
        мб(размер(&обычный)),
        мб(размер(&чистый))
    );
    println!(
        "   миниатюр убрано: {}, /PieceInfo убрано: {}, потоков перепаковано: {} ({} байт)",
        отчёт.thumbnails, отчёт.piece_info, отчёт.repacked, отчёт.saved_bytes
    );

    let _ = std::fs::remove_file(&итог);
    let _ = std::fs::remove_file(&обычный);
    let _ = std::fs::remove_file(&чистый);
    let _ = std::fs::remove_dir(&складка);
}

/// Синтетический документ на `страниц` листов: текст, общий шрифт, рамка.
///
/// Мелких словарей тут много — именно их объектные потоки и упаковывают.
fn синтетический(страниц: u32) -> Document {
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
    doc
}

/// Записывает документ с объектными потоками или без них.
fn записать(док: &mut Document, путь: &Path, объектные_потоки: bool) -> u64 {
    let параметры = lopdf::SaveOptions::builder()
        .use_object_streams(объектные_потоки)
        .use_xref_streams(объектные_потоки)
        .compression_level(9)
        .build();
    let mut файл = std::fs::File::create(путь).expect("создать файл");
    док.save_with_options(&mut файл, параметры)
        .expect("записать документ");
    размер(путь)
}

/// Один и тот же документ — двумя способами записи: размер и время.
///
/// Время здесь важно не меньше размера: объектные потоки жмут только словари
/// и метаданные, так что выигрыш в байтах на книге-скане копеечный, а вот
/// просядет ли запись — вопрос к самому инструменту.
fn сравнить_запись(док: &Document, имя: &str, складка: &Path) {
    let mut без = док.clone();
    pdfdoc::prune_unreferenced(&mut без);
    без.compress();
    let начало = Instant::now();
    let без_потоков = записать(&mut без, &складка.join(format!("{имя}-без.pdf")), false);
    let время_без = начало.elapsed();

    let mut с = док.clone();
    pdfdoc::prune_unreferenced(&mut с);
    с.compress();
    let начало = Instant::now();
    let с_потоками = записать(&mut с, &складка.join(format!("{имя}-с.pdf")), true);
    let время_с = начало.elapsed();

    let выигрыш = if без_потоков > 0 {
        (1.0 - с_потоками as f64 / без_потоков as f64) * 100.0
    } else {
        0.0
    };
    println!(
        "{имя:<28} без объектных потоков {:>8.3} МБ ({:.2} с)   с ними {:>8.3} МБ ({:.2} с)   выигрыш {:>5.1} %",
        мб(без_потоков),
        время_без.as_secs_f64(),
        мб(с_потоками),
        время_с.as_secs_f64(),
        выигрыш
    );

    let _ = std::fs::remove_file(складка.join(format!("{имя}-без.pdf")));
    let _ = std::fs::remove_file(складка.join(format!("{имя}-с.pdf")));
}

/// Что дают объектные потоки и сжатая таблица ссылок.
///
/// В отчёте по сжатию сказано, что прямых чисел ни у одного инструмента нет.
/// Вот они, на нашем корпусе.
#[test]
#[ignore = "долгий замер, запускается вручную"]
fn замер_объектных_потоков() {
    let складка = std::env::temp_dir().join("marinpdf-bench-objstm");
    std::fs::create_dir_all(&складка).expect("папка для замеров");

    // Книга из корпуса: страниц много, но мелких словарей мало — картинки
    // весят сами по себе.
    let книга = match std::env::var("MARINPDF_BENCH_PDF") {
        Ok(путь) => PathBuf::from(путь),
        Err(_) => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("testdata")
            .join("djvu-corpus-pdf")
            .join("pathogenic_bacteria_1896.pdf"),
    };
    if книга.exists() {
        let doc = pdfdoc::load(&книга, None).expect("открыть книгу");
        println!(
            "\n=== книга: {} страниц, {} объектов ===",
            pdfdoc::page_count(&doc),
            doc.objects.len()
        );
        сравнить_запись(&doc, "книга (скан)", &складка);
    } else {
        println!("книги нет: {}", книга.display());
    }

    // Текстовый документ: страниц много и мелких словарей много — как
    // клиническая рекомендация.
    let синтетика = синтетический(3000);
    println!(
        "\n=== синтетический текстовый документ: 3000 страниц, {} объектов ===",
        синтетика.objects.len()
    );
    сравнить_запись(&синтетика, "текст (3000 листов)", &складка);

    // Маленький документ: объектные потоки тут только мешают — платим за
    // словарь потока и за строку заголовка, а выигрывать не на чем.
    let малый = синтетический(2);
    println!(
        "\n=== маленький документ: 2 страницы, {} объектов ===",
        малый.objects.len()
    );
    сравнить_запись(&малый, "маленький (2 листа)", &складка);

    let _ = std::fs::remove_dir(&складка);
}

/// Сборка PDF из DjVu: сколько стоит и сколько весит.
///
/// Это другой писатель — [`marinpdf_lib::pdfstream::PdfStream`], свой для книг
/// и для сборки из DjVu. Он тоже перешёл на объектные потоки, и на книге-скане
/// выигрыш должен быть небольшим: картинки весят сами по себе, а упаковывать
/// больше нечего.
///
/// Честное сравнение со старым писателем делается вручную: правки ядра кладутся
/// в `stash`, стенд запускается снова, `stash` возвращается. Сравнивать с
/// `testdata/djvu-corpus-pdf` нельзя — там другая сборка, с другими настройками
/// картинок, и разницу покажет не формат записи.
#[test]
#[ignore = "долгий замер, запускается вручную"]
fn замер_сборки_из_djvu() {
    let складка = std::env::temp_dir().join("marinpdf-bench-djvu");
    std::fs::create_dir_all(&складка).expect("папка для замеров");

    let djvu = match std::env::var("MARINPDF_BENCH_DJVU") {
        Ok(путь) => PathBuf::from(путь),
        Err(_) => Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("testdata")
            .join("djvu-corpus")
            .join("pathogenic_bacteria_1896.djvu"),
    };
    if !djvu.exists() {
        println!("файла нет: {}", djvu.display());
        return;
    }

    let параметры = convert_to::DjvuToPdfOptions {
        quality: 80,
        picture_dpi: 300,
        text_layer: true,
        outline: true,
        threads: 0,
    };
    let итог = складка.join("djvu.pdf");
    let начало = Instant::now();
    let отчёт = convert_to::djvu_to_pdf(&djvu, &итог, &параметры).expect("собрать PDF");
    let время = начало.elapsed();

    println!(
        "\n=== сборка из DjVu: {} листов, {:.2} с, {} байт ({:.3} МБ) ===",
        отчёт.page_count,
        время.as_secs_f64(),
        размер(&итог),
        мб(размер(&итог))
    );
    for примечание in &отчёт.notes {
        println!("   {примечание}");
    }

    let _ = std::fs::remove_file(&итог);
    let _ = std::fs::remove_dir(&складка);
}
