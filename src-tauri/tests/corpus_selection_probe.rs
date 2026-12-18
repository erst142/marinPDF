//! Корпусная проверка текстового слоя: слово одно и слова ячейки подряд.
//!
//! Два правила, которые держат слой:
//! * слово в слое одно — совпадение по тексту и рамке;
//! * слова одной ячейки идут подряд — иначе выделение внутри ячейки
//!   захватывает слова соседних.
//!
//! Проба идёт по корпусу PDF и печатает файлы, где правило нарушено.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test corpus_selection_probe -- --ignored --nocapture`
//!
//! Переменные окружения:
//! * `MARINPDF_CORPUS_DIR` — папка с PDF (берутся все `*.pdf`, по алфавиту).

use std::path::{Path, PathBuf};

use marinpdf_lib::ops::info::{self, ContentSource, TableCellRef};
use marinpdf_lib::pdfium_engine;

/// Ключ ячейки слова.
fn cell_key(cell: &Option<TableCellRef>) -> String {
    match cell {
        Some(cell) => format!("t{}:r{}:c{}", cell.table_id, cell.row, cell.col),
        None => String::new(),
    }
}

/// Слово слоя: где оно стоит и в какой ячейке.
struct WordAt {
    line: usize,
    text: String,
    cell: String,
    /// Рамка слова — округлённая до десятой пункта.
    box_key: (i32, i32, i32, i32),
}

/// Слова страницы в порядке слоя.
fn words_of(layer: &info::PageTextLayer) -> Vec<WordAt> {
    let mut out = Vec::new();
    for (line_index, line) in layer.lines.iter().enumerate() {
        for word in line.words.iter() {
            out.push(WordAt {
                line: line_index,
                text: word.text.clone(),
                cell: cell_key(&word.table_cell),
                box_key: (
                    (word.left * 10.0).round() as i32,
                    (word.top * 10.0).round() as i32,
                    ((word.left + word.width) * 10.0).round() as i32,
                    ((word.top + word.height) * 10.0).round() as i32,
                ),
            });
        }
    }
    out
}

/// Нарушения на странице: дубли слов и разрывы ячеек.
fn violations(words: &[WordAt]) -> (usize, Vec<(String, Vec<String>)>) {
    let mut duplicates = 0;
    let mut seen: Vec<(String, i32, i32, i32, i32)> = Vec::new();
    for word in words {
        let key = (
            word.text.clone(),
            word.box_key.0,
            word.box_key.1,
            word.box_key.2,
            word.box_key.3,
        );
        if seen.contains(&key) {
            duplicates += 1;
        } else {
            seen.push(key);
        }
    }

    let mut broken: Vec<(String, Vec<String>)> = Vec::new();
    let mut cells: Vec<String> = words.iter().map(|word| word.cell.clone()).collect();
    cells.dedup();
    for cell in cells {
        if cell.is_empty() {
            continue;
        }
        let inside: Vec<usize> = words
            .iter()
            .enumerate()
            .filter(|(_, word)| word.cell == cell)
            .map(|(index, _)| index)
            .collect();
        if inside.len() < 2 {
            continue;
        }
        let first = inside[0];
        let last = inside[inside.len() - 1];
        let foreign: Vec<String> = words[first..=last]
            .iter()
            .filter(|word| word.cell != cell)
            .map(|word| format!("{} (строка {})", word.text, word.line))
            .collect();
        if !foreign.is_empty() {
            broken.push((cell, foreign));
        }
    }
    (duplicates, broken)
}

/// Файлы корпуса.
fn corpus() -> Vec<PathBuf> {
    let dir = std::env::var("MARINPDF_CORPUS_DIR").unwrap_or_default();
    if dir.is_empty() {
        return Vec::new();
    }
    let mut entries: Vec<PathBuf> = match std::fs::read_dir(Path::new(&dir)) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.extension()
                    .map(|ext| ext.eq_ignore_ascii_case("pdf"))
                    .unwrap_or(false)
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    entries.sort();
    entries
}

#[test]
#[ignore]
fn corpus_selection_report() {
    let files = corpus();
    if files.is_empty() {
        println!("MARINPDF_CORPUS_DIR не задан или папка пуста");
        return;
    }
    let mut files_broken = 0;
    let mut pages = 0;
    let mut duplicates = 0;
    for path in files {
        let Ok(document) = pdfium_engine::open(&path, None) else {
            continue;
        };
        let total = document.pages().len() as u32;
        let source = ContentSource {
            path: path.as_path(),
            password: None,
        };
        for number in 1..=total.min(3) {
            let Ok(layer) = info::page_text_layer_from(&document, number, Some(source)) else {
                continue;
            };
            pages += 1;
            let words = words_of(&layer);
            let (dups, broken) = violations(&words);
            duplicates += dups;
            if dups > 0 || !broken.is_empty() {
                files_broken += 1;
                println!(
                    "{} страница {number}: дублей слов {dups}, ячеек с разрывом {}",
                    path.file_name().unwrap_or_default().to_string_lossy(),
                    broken.len()
                );
                for (cell, foreign) in broken.iter().take(2) {
                    let names: Vec<&str> = foreign.iter().take(6).map(|item| item.as_str()).collect();
                    println!("  ячейка {cell}: между её словами стоят {}", names.join(", "));
                }
            }
        }
    }
    println!("\nстраниц {pages}, страниц с нарушениями {files_broken}, дублей слов {duplicates}");
}
