//! Разведка рамок редактора на реальном файле: печатает, какие блоки
//! правятся, каким шрифтом и ссылаются ли они на исходный шрифт страницы.
//!
//! Проверочный инструмент: файла с рамками в репозитории нет, а отчёт с
//! таблицей — лучший проверочный материал.
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test frames_probe -- --nocapture --ignored`
//!
//! Переменные окружения:
//! * `MARINPDF_FRAMES_PDF` — файл;
//! * `MARINPDF_FRAMES_PAGES` — номера страниц через запятую (по умолчанию 1–4).

use std::path::PathBuf;

use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::SourceRef;

/// Куда искать файл. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_FRAMES_PDF") {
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

/// Страницы: по умолчанию первые четыре.
fn pages() -> Vec<u32> {
    std::env::var("MARINPDF_FRAMES_PAGES")
        .ok()
        .map(|spec| {
            spec.split(',')
                .filter_map(|part| part.trim().parse().ok())
                .collect()
        })
        .unwrap_or_else(|| vec![1, 2, 3, 4])
}

#[test]
#[ignore = "нужен файл с рамками; запускается вручную"]
fn frames_of_the_real_file() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_FRAMES_PDF");
        return;
    };
    println!("файл: {}", path.display());
    let source = SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };
    for number in pages() {
        let Ok(frames) = lines::list_frames(&source, number) else {
            println!("страница {number}: не читается");
            continue;
        };
        let total = frames.frames.len();
        let editable = frames.frames.iter().filter(|frame| frame.editable).count();
        let with_font = frames
            .frames
            .iter()
            .filter(|frame| frame.spans.iter().any(|span| span.font_object_id.is_some()))
            .count();
        println!(
            "страница {number}: рамок {total}, правятся {editable}, ссылаются на исходный шрифт {with_font}"
        );
        for frame in frames.frames.iter() {
            let text: String = frame.text.chars().take(70).collect();
            println!(
                "  [{}] {:?} x {:.1}..{:.1} y {:.1}..{:.1} строк {} | правка: {} | «{text}»",
                frame.id,
                frame.kind,
                frame.bbox.left,
                frame.bbox.left + frame.bbox.width,
                frame.bbox.top,
                frame.bbox.top + frame.bbox.height,
                frame.lines,
                frame.editable,
            );
        }
    }
}
