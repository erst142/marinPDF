//! Разведка перекрёстных ссылок на реальном файле: какие цели упоминаются
//! в тексте и где они стоят.
//!
//! Проверочный инструмент для `ops::crossref`: файла с медицинскими
//! таблицами в репозитории нет, а журнальная вёрстка — лучший проверочный
//! материал. Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test crossref_probe -- --nocapture --ignored`

use std::path::PathBuf;

use marinpdf_lib::ops::crossref;
use marinpdf_lib::pdfium_engine;

/// Куда искать файл. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_CROSSREF_PDF") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate = PathBuf::from(r"E:\corpus\articles (1).pdf");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Упоминания целей на одной странице: что написано в тексте и где.
#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn mentions_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let page_number = std::env::var("MARINPDF_CROSSREF_PAGE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1);
    let layer = marinpdf_lib::ops::info::page_text_layer_of(&doc, page_number).expect("слой");
    println!("Страница {page_number}: упоминаний {}", layer.mentions.len());
    for mention in layer.mentions.iter() {
        println!(
            "  {:?} «{}» на {} → цель {:?} @ ({:.0},{:.0} {:.0}×{:.0})",
            mention.kind,
            mention.label,
            mention.page,
            mention.target_page,
            mention.left,
            mention.top,
            mention.width,
            mention.height
        );
    }
}

/// Строки, которые начинаются с названия цели: как они на самом деле
/// напечатаны. Нужен, когда заголовок не нашёлся — видно, что написано.
#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn caption_lines_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let total = doc.pages().len();
    for index in 0..total {
        let page = doc.pages().get(index as i32).expect("страница");
        let layer = marinpdf_lib::ops::info::page_text_layer_of(&doc, index as u32 + 1)
            .expect("слой");
        for line in layer.lines.iter() {
            let text = line.text.trim();
            if text.len() > 90 {
                continue;
            }
            let lower = text.to_lowercase();
            if !(lower.starts_with("рис")
                || lower.starts_with("fig")
                || lower.starts_with("табл")
                || lower.starts_with("table"))
            {
                continue;
            }
            println!("стр. {}: {text}", index + 1);
        }
    }
}

#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn suspects_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let total = doc.pages().len();
    let mut total_mentions = 0usize;
    for index in 0..total {
        let layer = marinpdf_lib::ops::info::page_text_layer_of(&doc, index as u32 + 1)
            .expect("слой");
        total_mentions += layer.mentions.len();
        for mention in layer.mentions.iter() {
            // Подозрительно: номер не из цифр — «table of» и подобное.
            if !mention.number.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') {
                println!(
                    "стр. {}: {:?} «{}» номер «{}»",
                    mention.page, mention.kind, mention.label, mention.number
                );
            }
        }
    }
    println!("Всего упоминаний в документе: {total_mentions}");
}

#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn glossary_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let entries = marinpdf_lib::ops::glossary::document_glossary(&path, None).expect("глоссарий");
    println!("Сокращений с расшифровкой: {}", entries.len());
    let all = std::env::var("MARINPDF_CROSSREF_ALL").is_ok();
    for entry in entries.iter().take(if all { usize::MAX } else { 40 }) {
        println!("  стр. {}: {} — {}", entry.page, entry.abbr, entry.definition);
    }
}

/// Строки страницы как есть: нужны, чтобы понять, чем список сокращений
/// отличается от таблицы ссылок на исследования.
///
/// Страницы задаются переменной `MARINPDF_CROSSREF_LINES`: «5,107,121».
#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn page_lines_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let pages = std::env::var("MARINPDF_CROSSREF_LINES").unwrap_or_default();
    for piece in pages.split(',') {
        let Ok(number) = piece.trim().parse::<u32>() else {
            continue;
        };
        let layer = marinpdf_lib::ops::info::page_text_layer_of(&doc, number).expect("слой");
        println!("--- стр. {number} ---");
        for line in layer.lines.iter() {
            println!("  [{:.0}] {}", line.top, line.text.trim());
        }
    }
}

/// Поиск строк по всему документу: нужно найти, откуда взялись строки-мусор.
///
/// Печатаются строки, в которых есть длинное тире, — это кандидаты в
/// «строки списка». Подстрока для фильтра — `MARINPDF_CROSSREF_PATTERN`
/// (если пусто, берутся все строки с тире).
#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn grep_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let needle = std::env::var("MARINPDF_CROSSREF_PATTERN").unwrap_or_default();
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let total = doc.pages().len();
    for index in 0..total {
        let layer = marinpdf_lib::ops::info::page_text_layer_of(&doc, index as u32 + 1)
            .expect("слой");
        for line in layer.lines.iter() {
            let text = line.text.trim();
            if !text.contains('—') && !text.contains('–') {
                continue;
            }
            if !needle.is_empty() && !text.contains(&needle) {
                continue;
            }
            println!("стр. {} [{}]: {}", index + 1, line.top, text);
        }
    }
}

#[test]
#[ignore = "нужен файл со статьёй; запускается вручную"]
fn headings_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_CROSSREF_PDF");
        return;
    };
    let headings = crossref::document_headings(&path, None).expect("цели");
    println!("Целей в документе: {}", headings.len());
    for heading in headings.iter().take(60) {
        println!(
            "  стр. {}: «{}» — блок {:.0}..{:.0}, полоса {:.0}..{:.0}, заголовок «{}»",
            heading.page,
            heading.label,
            heading.top,
            heading.block_bottom,
            heading.band_left,
            heading.band_right,
            heading.title
        );
        if let Some(image) = heading.image.as_ref() {
            println!(
                "      рисунок: ({:.0},{:.0}) {:.0}×{:.0}",
                image.left, image.top, image.width, image.height
            );
        }
    }
}
