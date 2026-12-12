//! Разведка книжного файла: сколько стоит превращение книги в PDF и сколько
//! стоит отрисовка страницы готовой книги.
//!
//! Проверочный инструмент: файла с настоящей книгой в репозитории нет, а
//! плавность прокрутки и зума на книге ломается иначе, чем на обычном PDF.
//! Путь задаётся переменной окружения.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test book_probe -- --nocapture --ignored`

use std::path::PathBuf;
use std::time::Instant;

use marinpdf_lib::book;
use marinpdf_lib::ops::info;
use marinpdf_lib::pdfium_engine;

/// Книга для замера. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_BOOK_FB2") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate = PathBuf::from(r"C:\Users\User\Downloads\book.fb2");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Сколько стоит книга: превращение в PDF и отрисовка страниц готовой книги.
#[test]
fn книга_измеряется() {
    let Some(source) = sample() else {
        eprintln!("файла книги нет — замер пропущен");
        return;
    };
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — замер пропущен");
        return;
    }

    let out = std::env::temp_dir().join("marinpdf-book-probe.pdf");

    // --- Превращение в PDF ---
    let started = Instant::now();
    let pages = book::to_pdf(&source, &out).expect("собрать PDF из книги");
    let convert_ms = started.elapsed().as_millis();
    let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
    eprintln!(
        "КОНВЕРТАЦИЯ: {convert_ms} мс, страниц {pages}, PDF {:.1} МБ (исходник {:.1} МБ)",
        size as f64 / 1_048_576.0,
        std::fs::metadata(&source).map(|m| m.len()).unwrap_or(0) as f64 / 1_048_576.0
    );

    // --- Разбор и вёрстка по отдельности ---
    // Замер нужен, чтобы понимать, что именно тормозит: разбор файла или
    // набор текста. Склеенные два числа ничего не говорят.
    let started = Instant::now();
    let parsed = book::open(&source).expect("разобрать книгу");
    let parse_ms = started.elapsed().as_millis();
    let started = Instant::now();
    let laid_out = book::render::book_to_pdf(
        &parsed,
        &out,
        &book::BookLayout::default(),
        None,
    )
    .expect("сверстать книгу");
    let layout_ms = started.elapsed().as_millis();
    eprintln!(
        "РАЗБОР: {parse_ms} мс, ВЁРСТКА: {layout_ms} мс, глав {}, листов {laid_out}",
        parsed.chapters.len()
    );

    // --- Отрисовка страниц готовой книги ---
    let doc = pdfium_engine::open(&out, None).expect("открыть PDF");
    // `pages().len()` у PDFium отдаёт `i32` — счётчик листов с нуля.
    let total = doc.pages().len();
    for dpi in [96u32, 150, 300] {
        let mut worst = 0u128;
        let mut sum = 0u128;
        let mut count = 0usize;
        for number in [1i32, 2, 3, total / 2, total - 1] {
            if number <= 0 || number > total {
                continue;
            }
            let page = doc.pages().get(number - 1).expect("страница");
            let started = Instant::now();
            let image = info::render_page_image(&page, dpi).expect("растр");
            let elapsed = started.elapsed().as_millis();
            worst = worst.max(elapsed);
            sum += elapsed;
            count += 1;
            eprintln!(
                "  растр {dpi} dpi, страница {number}: {elapsed} мс ({}×{})",
                image.width(),
                image.height()
            );
        }
        if count > 0 {
            eprintln!(
                "РАСТР {dpi} dpi: средний {} мс, худший {worst} мс",
                sum / count as u128
            );
        }
    }

    // --- Текстовый слой: он тоже нужен при прокрутке ---
    for number in [1i32, 2, total / 2, total - 1] {
        if number <= 0 || number > total {
            continue;
        }
        let started = Instant::now();
        let layer = info::page_text_layer(&out, None, number as u32).expect("текстовый слой");
        eprintln!(
            "  текстовый слой, страница {number}: {} мс, строк {}",
            started.elapsed().as_millis(),
            layer.lines.len()
        );
    }

    let _ = std::fs::remove_file(&out);
}
