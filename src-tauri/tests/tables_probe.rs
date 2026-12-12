//! Разведка таблиц на реальном файле: печатает, сколько слов попало в
//! ячейки, и какие это ячейки.
//!
//! Проверочный инструмент для разбора вёрстки: файла с таблицей в
//! репозитории нет, а отчёт с таблицей — лучший проверочный материал.
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test tables_probe -- --nocapture --ignored`

use std::path::PathBuf;

use marinpdf_lib::ops::info;

/// Куда искать файл с таблицей. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_TABLES_PDF") {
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
#[ignore = "нужен файл с таблицей; запускается вручную"]
fn tables_in_the_text_layer() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_TABLES_PDF");
        return;
    };
    println!("файл: {}", path.display());
    for number in 1..=6u32 {
        let Ok(layer) = info::page_text_layer(&path, None, number) else {
            println!("страница {number}: не читается");
            continue;
        };
        let words: usize = layer.lines.iter().map(|line| line.words.len()).sum();
        let with_cell: Vec<_> = layer
            .lines
            .iter()
            .flat_map(|line| line.words.iter())
            .filter(|word| word.table_cell.is_some())
            .collect();
        let mut cells: Vec<String> = with_cell
            .iter()
            .filter_map(|word| {
                let cell = word.table_cell.as_ref()?;
                Some(format!(
                    "{}:{}:{}",
                    cell.table_id, cell.row, cell.col
                ))
            })
            .collect();
        cells.sort();
        cells.dedup();
        println!(
            "страница {number}: строк {}, слов {}, с ячейкой {} (ячеек {})",
            layer.lines.len(),
            words,
            with_cell.len(),
            cells.len()
        );
        for word in with_cell.iter().take(4) {
            let cell = word.table_cell.as_ref().expect("ячейка есть");
            println!(
                "  {:?} -> таблица {} строка {} столбец {}",
                word.text, cell.table_id, cell.row, cell.col
            );
        }
    }
}
