//! Поиск страницы и дамп слоя: слой страницы ищется по слову.
//!
//! Два режима:
//! * `MARINPDF_PROBE_SEARCH` — слово для поиска: печатает страницы, где оно
//!   есть, вместе с найденной строкой;
//! * `MARINPDF_PROBE_PDF` + `MARINPDF_PROBE_PAGE` — дамп слоя страницы.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test layer_dump_probe -- --ignored --nocapture`

use std::path::PathBuf;

use marinpdf_lib::ops::info::{self, ContentSource, TableCellRef};
use marinpdf_lib::pdfium_engine;

/// Ключ ячейки слова.
fn cell_key(cell: &Option<TableCellRef>) -> String {
    match cell {
        Some(cell) => format!("t{}:r{}:c{}", cell.table_id, cell.row, cell.col),
        None => "-".to_string(),
    }
}

/// Слой страницы: слово под курсором — по рамке из файла.
fn layer_of(path: &PathBuf, page: u32) -> Option<info::PageTextLayer> {
    let document = pdfium_engine::open(path, None).ok()?;
    let source = ContentSource {
        path: path.as_path(),
        password: None,
    };
    info::page_text_layer_from(&document, page, Some(source)).ok()
}

#[test]
#[ignore]
fn layer_dump() {
    let Ok(raw) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("MARINPDF_PROBE_PDF не задан");
        return;
    };
    let path = PathBuf::from(raw);

    // Режим поиска: слово на странице.
    if let Ok(word) = std::env::var("MARINPDF_PROBE_SEARCH") {
        let needle = word.to_lowercase();
        // Ищем в одном файле или во всей папке.
        let mut files: Vec<PathBuf> = Vec::new();
        if path.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(&path)
                .map(|entries| {
                    entries
                        .filter_map(|entry| entry.ok().map(|e| e.path()))
                        .filter(|item| {
                            item.extension()
                                .map(|ext| ext.eq_ignore_ascii_case("pdf"))
                                .unwrap_or(false)
                        })
                        .collect()
                })
                .unwrap_or_default();
            entries.sort();
            files.append(&mut entries);
        } else {
            files.push(path.clone());
        }
        for file in files {
            let Ok(document) = pdfium_engine::open(&file, None) else {
                continue;
            };
            let total = document.pages().len() as u32;
            for number in 1..=total {
                let Some(layer) = layer_of(&file, number) else {
                    continue;
                };
                for line in layer.lines.iter() {
                    if line.text.to_lowercase().contains(&needle) {
                        let name = file.file_name().unwrap_or_default().to_string_lossy();
                        println!("{name} страница {number}: {:?}", line.text);
                    }
                }
            }
        }
        return;
    }

    let page: u32 = std::env::var("MARINPDF_PROBE_PAGE")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let Some(layer) = layer_of(&path, page) else {
        println!("страницу {page} не разобрать");
        return;
    };

    println!("=== строк {}", layer.lines.len());
    for (line_index, line) in layer.lines.iter().enumerate() {
        println!(
            "  [{line_index}] {:?}  x {:.1}..{:.1}",
            line.text,
            line.left,
            line.left + line.width
        );
        for (word_index, word) in line.words.iter().enumerate() {
            println!(
                "      ({word_index}) {:?}  ячейка {}  x {:.1}..{:.1}  y {:.1}..{:.1}",
                word.text,
                cell_key(&word.table_cell),
                word.left,
                word.left + word.width,
                word.top,
                word.top + word.height
            );
        }
    }
}
