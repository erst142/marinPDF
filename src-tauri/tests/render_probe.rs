//! Отрисовка страниц файла в PNG — визуальная проверка вёрстки перевода.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test render_probe -- --nocapture --ignored'
//! Переменные: MARINPDF_RENDER_PDF, MARINPDF_RENDER_DIR, MARINPDF_RENDER_PAGES ("1,3,5"),
//! MARINPDF_RENDER_DPI (по умолчанию 100).

use std::path::{Path, PathBuf};

use marinpdf_lib::ops::info;
use marinpdf_lib::pdfium_engine;

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn render_pages() {
    let Ok(path) = std::env::var("MARINPDF_RENDER_PDF") else {
        println!("Файл не найден — задайте MARINPDF_RENDER_PDF");
        return;
    };
    let dir = PathBuf::from(
        std::env::var("MARINPDF_RENDER_DIR").unwrap_or_else(|_| r"D:\marinpdf-verify".into()),
    );
    std::fs::create_dir_all(&dir).expect("папка");
    let dpi: u32 = std::env::var("MARINPDF_RENDER_DPI")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100);
    let pages: Vec<usize> = std::env::var("MARINPDF_RENDER_PAGES")
        .unwrap_or_else(|_| "1".into())
        .split(',')
        .filter_map(|value| value.trim().parse().ok())
        .collect();

    let document = pdfium_engine::open(Path::new(&path), None).expect("открыть документ");
    for number in pages {
        let page = document.pages().get((number - 1) as i32).expect("страница");
        let image = info::render_page_image(&page, dpi).expect("растр");
        let out = dir.join(format!("page{number}.png"));
        image.to_rgb8().save(&out).expect("сохранить");
        println!("Сохранено: {}", out.display());
    }
}
