//! Разведка рамок редактора на реальном файле: печатает, какие блоки
//! правятся, каким шрифтом и ссылаются ли они на исходный шрифт страницы.
//!
//! Проверочный инструмент: файла с рамками в репозитории нет, а отчёт с
//! таблицей — лучший проверочный материал.
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test frames_probe -- --nocapture --ignored`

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
    for number in 1..=4u32 {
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
        for frame in frames.frames.iter().take(6) {
            let text: String = frame.text.chars().take(60).collect();
            let first = frame.spans.first();
            println!(
                "  [{}] {} | шрифт «{}» | кегль {:.1} | правка: {} | ресурс: {:?}",
                frame.id,
                text,
                frame.font_family,
                frame.font_size,
                frame.editable,
                first.map(|span| (
                    span.font_object_id.is_some(),
                    String::from_utf8_lossy(&span.font_resource_name).to_string()
                ))
            );
        }
    }
}
