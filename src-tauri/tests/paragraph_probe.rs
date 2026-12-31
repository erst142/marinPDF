//! Разведка абзацев: как страница делится на рамки и почему абзац рвётся.
//!
//! Проверочный инструмент: файлов с рамками в репозитории нет, а по
//! картинке не понять, где именно рвётся абзац — в геометрии или в областях
//! нейросети. Проба печатает и рамки, и строки рядом.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test paragraph_probe -- --ignored --nocapture`
//!
//! Переменные окружения:
//! * `MARINPDF_PARAGRAPH_PDF` — файл;
//! * `MARINPDF_PARAGRAPH_PAGES` — номера страниц через запятую (пусто — все);
//! * `MARINPDF_PARAGRAPH_NEEDLE` — подстрока: страницы с ней печатаются
//!   целиком, даже если в списке страниц её нет;
//! * `MARINPDF_PARAGRAPH_AI` — `1`, чтобы печатать и рамки с областями
//!   нейросети (по умолчанию — только геометрия, как и предписывает
//!   `docs/грабли.md`).

use std::path::PathBuf;

use marinpdf_lib::editor;
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::pdfdoc;

fn env_path(name: &str) -> Option<PathBuf> {
    let raw = std::env::var(name).ok()?;
    let path = PathBuf::from(raw);
    path.is_file().then_some(path)
}

/// Номера страниц из переменной окружения: пусто — все.
fn pages() -> Vec<u32> {
    std::env::var("MARINPDF_PARAGRAPH_PAGES")
        .unwrap_or_default()
        .split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect()
}

/// Короткий кусок текста: рамка длинная, а читать надо начало и конец.
fn brief(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= 110 {
        return one;
    }
    let head: String = one.chars().take(55).collect();
    let tail: String = one
        .chars()
        .skip(one.chars().count().saturating_sub(55))
        .collect();
    format!("{head} … {tail}")
}

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn paragraph_report() {
    let Some(path) = env_path("MARINPDF_PARAGRAPH_PDF") else {
        println!("Файл не найден — задайте MARINPDF_PARAGRAPH_PDF");
        return;
    };
    let needle = std::env::var("MARINPDF_PARAGRAPH_NEEDLE").unwrap_or_default();
    let want_ai = std::env::var("MARINPDF_PARAGRAPH_AI").is_ok();

    let doc = pdfdoc::load(&path, None).expect("документ не читается");
    let ids = pdfdoc::page_ids(&doc);
    let source = SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };

    println!("Файл: {}", path.display());
    println!("Страниц: {}", ids.len());

    let mut wanted = pages();
    if !needle.is_empty() {
        for (index, id) in ids.iter().enumerate() {
            let number = index as u32 + 1;
            if wanted.contains(&number) {
                continue;
            }
            let Ok(lines) = editor::lines::page_lines(&doc, *id, number) else {
                continue;
            };
            if lines.lines.iter().any(|line| line.text.contains(&needle)) {
                wanted.push(number);
            }
        }
    }
    if wanted.is_empty() {
        wanted = (1..=ids.len() as u32).collect();
    }
    wanted.sort_unstable();
    wanted.dedup();

    for number in wanted {
        let Some(id) = ids.get((number - 1) as usize) else {
            continue;
        };
        let Ok(frames) = editor::lines::page_frames(&doc, *id, number) else {
            println!("\n=== страница {number}: не читается ===");
            continue;
        };
        let lines = match editor::lines::page_lines(&doc, *id, number) {
            Ok(lines) => lines,
            Err(_) => continue,
        };
        println!("\n=== страница {number}: рамок {}, строк {} ===", frames.frames.len(), lines.lines.len());
        for frame in &frames.frames {
            println!(
                "  рамка {} {:?} строк {} шрифт {:?} кегль {:.1} выравнивание {:?} рамка x={:.1}..{:.1} y={:.1}..{:.1} ширины {:?}",
                frame.id,
                frame.kind,
                frame.lines,
                frame.font_family,
                frame.font_size,
                frame.alignment,
                frame.bbox.left,
                frame.bbox.left + frame.bbox.width,
                frame.bbox.top,
                frame.bbox.top + frame.bbox.height,
                frame.line_widths,
            );
            println!("    текст: {}", brief(&frame.text));
        }
        if want_ai {
            match editor::lines::list_frames(&source, number) {
                Ok(with_ai) => {
                    println!("  --- с областями нейросети: рамок {} ---", with_ai.frames.len());
                    for frame in &with_ai.frames {
                        println!(
                            "  рамка {} {:?} строк {} ширины {:?}",
                            frame.id,
                            frame.kind,
                            frame.lines,
                            frame.line_widths,
                        );
                        println!("    текст: {}", brief(&frame.text));
                    }
                }
                Err(error) => println!("  --- с областями нейросети: не читается ({error}) ---"),
            }
        }
        println!("  --- строки ---");
        for line in &lines.lines {
            println!(
                "  строка {} абзац {} x={:.1}..{:.1} y={:.1}..{:.1} кегль {:.1} шрифт {:?} rtl {}",
                line.index,
                line.paragraph,
                line.rect.left,
                line.rect.left + line.rect.width,
                line.rect.top,
                line.rect.top + line.rect.height,
                line.font_size,
                line.font,
                line.rtl,
            );
            println!("    текст: {}", brief(&line.text));
        }
    }
}
