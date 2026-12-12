//! Разведка по шрифтам страниц: какие рамки ссылаются на какой ресурс
//! шрифта и есть ли блоки, которые прочесть нельзя.
//!
//! Проверочный инструмент: файла с рамками в репозитории нет.
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test fonts_probe -- --nocapture --ignored`

use std::collections::BTreeSet;
use std::path::PathBuf;

use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::SourceRef;

fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_FRAMES_PDF") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate =
        PathBuf::from(r"C:\Users\User\Downloads\report.pdf");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

#[test]
#[ignore = "нужен файл с рамками; запускается вручную"]
fn fonts_of_every_page() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_FRAMES_PDF");
        return;
    };
    let source = SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };
    let mut resources: BTreeSet<String> = BTreeSet::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut unreadable = 0usize;
    for number in 1..=20u32 {
        let Ok(frames) = lines::list_frames(&source, number) else {
            println!("страница {number}: не читается");
            continue;
        };
        let total = frames.frames.len();
        let editable = frames.frames.iter().filter(|frame| frame.editable).count();
        unreadable += total - editable;
        for frame in frames.frames.iter() {
            if let Some(first) = frame.spans.first() {
                let name = String::from_utf8_lossy(&first.font_resource_name).to_string();
                let object = first
                    .font_object_id
                    .map(|(id, gen)| format!("{id} {gen}"))
                    .unwrap_or_else(|| "—".to_string());
                resources.insert(format!("{name} ({object})"));
            }
        }
        println!(
            "страница {number}: рамок {total}, правятся {editable}, не правятся {}",
            total - editable
        );
    }
    println!("ресурсы шрифтов: {:?}", resources);
    println!("всего непрочитанных рамок: {unreadable}");

    // По одному примеру на каждый ресурс шрифта: что именно в них написано.
    for number in 1..=20u32 {
        let Ok(frames) = lines::list_frames(&source, number) else {
            continue;
        };
        for frame in frames.frames.iter() {
            let Some(first) = frame.spans.first() else {
                continue;
            };
            let name = String::from_utf8_lossy(&first.font_resource_name).to_string();
            if seen.contains(&name) {
                continue;
            }
            seen.insert(name.clone());
            let text: String = frame.text.chars().take(70).collect();
            println!("страница {number}, ресурс {name}: «{text}»");
            for span in frame.spans.iter() {
                let resource = String::from_utf8_lossy(&span.font_resource_name).to_string();
                println!(
                    "    прогон ресурса {resource}: «{}»",
                    span.text.chars().take(40).collect::<String>()
                );
            }
        }
    }
}
