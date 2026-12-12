//! Проверка нового поиска QR-кодов на страницах книги.
//!
//! ## Зачем
//!
//! Человек открывает книгу, включает режим QR-ссылок и видит не все коды.
//! Старый поиск смотрел на лист целиком и находил на страницах 11, 12, 18,
//! 21, 22 лишь часть кодов: при 150 dpi — три из восьми, при 300 dpi — три
//! (и то другие), при 600 dpi — все восемь.
//!
//! Новый поиск смотрит на лист и по кускам. Проба проверяет, сколько кодов
//! он находит и сколько времени это стоит.
//!
//! ## Запуск
//!
//! ```text
//! set MARINPDF_QR_PROBE=C:\Users\User\Downloads\report.pdf
//! set MARINPDF_QR_PAGES=11,12,18,21,22
//! cargo test --manifest-path src-tauri\Cargo.toml --test qr_probe -- --nocapture --ignored
//! ```
//!
//! Страницы задаются через `MARINPDF_QR_PAGES` (список номеров через
//! запятую), книга — через `MARINPDF_QR_PROBE`. По умолчанию берётся книга
//! из загрузок и страницы с кодами.

use std::path::PathBuf;
use std::time::Instant;

use marinpdf_lib::ops::info;
use marinpdf_lib::ops::qr;
use marinpdf_lib::pdfium_engine;

/// Книга для пробы.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_QR_PROBE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate = PathBuf::from(r"C:\Users\User\Downloads\report.pdf");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Страницы для пробы: список номеров через запятую.
fn pages() -> Vec<u32> {
    std::env::var("MARINPDF_QR_PAGES")
        .ok()
        .map(|value| {
            value
                .split(',')
                .filter_map(|piece| piece.trim().parse::<u32>().ok())
                .collect()
        })
        .unwrap_or_else(|| vec![11, 12, 18, 21, 22])
}

#[test]
#[ignore]
fn коды_на_выбранных_страницах() {
    let Some(source) = sample() else {
        eprintln!("Книга для пробы не задана");
        return;
    };
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен для пробы");
        return;
    }

    let doc = pdfium_engine::open(&source, None).expect("открыть книгу");
    eprintln!("СТРАНИЦ В КНИГЕ: {}", doc.pages().len());

    let mut all: Vec<String> = Vec::new();
    for number in pages() {
        let sheet = doc.pages().get((number - 1) as i32).expect("страница");
        eprintln!("--- стр. {number} ---");
        for dpi in [150u32, 300, 600] {
            let started = Instant::now();
            let image = info::render_page_image(&sheet, dpi).expect("нарисовать лист");
            let render_ms = started.elapsed().as_millis();
            let started = Instant::now();
            let hits = qr::detect(&image);
            let detect_ms = started.elapsed().as_millis();
            eprintln!(
                "  {dpi} dpi: {} код(а), рендер {render_ms} мс, поиск {detect_ms} мс",
                hits.len()
            );
            for hit in &hits {
                eprintln!(
                    "      {:?} рамка {:.4},{:.4} {:.4}x{:.4}",
                    hit.value, hit.x, hit.y, hit.width, hit.height
                );
                if dpi == 600 && !all.contains(&hit.value) {
                    all.push(hit.value.clone());
                }
            }
        }
    }
    eprintln!("ВСЕГО РАЗНЫХ КОДОВ ПРИ 600 dpi: {}", all.len());
    for value in &all {
        eprintln!("  {value}");
    }
}
