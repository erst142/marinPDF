//! Слой страницы: слово стоит в нём один раз, слова ячейки идут подряд.
//!
//! Word рисует текст ячейки таблицы дважды: первый раз — на странице, второй
//! — в слое поиска и копирования. Движок видит обе копии, и слой отдавал слово
//! дважды: в строке ряда и в строке ячейки. Выделение по словам тогда тянуло
//! за собой слова соседних строк — выделенные два слова накрывали пол-
//! ячейки, — а копирование повторяло слова.
//!
//! Проверка на настоящем файле из Word: в слое нет двух одинаковых слов на
//! одном месте, а слова одной ячейки стоят подряд.
//!
//! Файл взят из тестового набора `jsvine/pdfplumber` (лицензия MIT):
//! `tests/pdfs/word365_structure.pdf`.

use std::path::PathBuf;

use marinpdf_lib::ops::info::{self, ContentSource, TableCellRef};
use marinpdf_lib::pdfium_engine;

/// Фикстура: таблица из Word с переносом строки внутри ячейки.
fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("table_fixture")
        .join("word365_structure.pdf")
}

/// Ключ ячейки слова.
fn cell_key(cell: &Option<TableCellRef>) -> String {
    match cell {
        Some(cell) => format!("t{}:r{}:c{}", cell.table_id, cell.row, cell.col),
        None => String::new(),
    }
}

#[test]
fn a_word_stands_in_the_layer_once() {
    let path = fixture();
    assert!(path.exists(), "фикстура на месте: {}", path.display());
    let document = pdfium_engine::open(&path, None).expect("PDFium открывает страницу");
    let source = ContentSource {
        path: path.as_path(),
        password: None,
    };
    let layer = info::page_text_layer_from(&document, 1, Some(source)).expect("слой страницы");

    // Слово в слое одно: тот же текст на том же месте — это то же слово.
    let mut seen: Vec<(String, i32, i32, i32, i32)> = Vec::new();
    for line in layer.lines.iter() {
        for word in line.words.iter() {
            let key = (
                word.text.clone(),
                (word.left * 10.0).round() as i32,
                (word.top * 10.0).round() as i32,
                ((word.left + word.width) * 10.0).round() as i32,
                ((word.top + word.height) * 10.0).round() as i32,
            );
            assert!(
                !seen.contains(&key),
                "слово {:?} стоит в слое дважды",
                word.text
            );
            seen.push(key);
        }
    }

    // Плоский список слов слоя: слова идут в порядке чтения.
    let flat: Vec<(String, String)> = layer
        .lines
        .iter()
        .flat_map(|line| {
            line.words
                .iter()
                .map(|word| (word.text.clone(), cell_key(&word.table_cell)))
                .collect::<Vec<_>>()
        })
        .collect();

    // Слова одной ячейки идут подряд: иначе выделение внутри ячейки
    // захватило бы слова соседних.
    let mut cells: Vec<String> = Vec::new();
    for (_, cell) in flat.iter() {
        if !cell.is_empty() && !cells.contains(cell) {
            cells.push(cell.clone());
        }
    }
    assert!(!cells.is_empty(), "в файле есть таблица");
    for cell in cells {
        let inside: Vec<usize> = flat
            .iter()
            .enumerate()
            .filter(|(_, (_, key))| *key == cell)
            .map(|(index, _)| index)
            .collect();
        if inside.len() < 2 {
            continue;
        }
        let first = inside[0];
        let last = inside[inside.len() - 1];
        assert_eq!(
            last - first + 1,
            inside.len(),
            "ячейка {cell}: слова её разошлись по слою"
        );
    }
}
