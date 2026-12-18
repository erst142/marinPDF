//! Слой страницы без дедупа и без таблиц: так видно, что лежит в самом файле.
//!
//! Слой строк строится прямо из глифов — без таблиц и без снятия дублей
//! (`group_words` + `group_lines`, без `lines_by_direction_with_columns_in`,
//! где дедуп уже есть). Если слово встречается здесь дважды с одной и той же
//! рамкой, значит файл рисует его дважды (так делает Word: текст ячейки идёт и
//! на странице, и в слое поиска), и слой обязан это снять.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test raw_layer_probe -- --ignored --nocapture`

use std::collections::HashMap;
use std::path::PathBuf;

use marinpdf_lib::ops::info;
use marinpdf_lib::pdfdoc::Rect;
use marinpdf_lib::pdfium_engine;

/// Ключ слова: текст и рамка с округлением до десятой пункта.
fn key_of(text: &str, rect: &Rect) -> (String, i32, i32, i32, i32) {
    (
        text.to_string(),
        (rect.x0 * 10.0).round() as i32,
        (rect.y0 * 10.0).round() as i32,
        (rect.x1 * 10.0).round() as i32,
        (rect.y1 * 10.0).round() as i32,
    )
}

#[test]
#[ignore]
fn raw_layer() {
    let Ok(raw) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("MARINPDF_PROBE_PDF не задан");
        return;
    };
    let path = PathBuf::from(raw);
    let page: u32 = std::env::var("MARINPDF_PROBE_PAGE")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let needle = std::env::var("MARINPDF_PROBE_SEARCH")
        .ok()
        .map(|value| value.to_lowercase());

    let Ok(document) = pdfium_engine::open(&path, None) else {
        println!("файл не открыть");
        return;
    };
    let Ok(page_ref) = document.pages().get((page - 1) as i32) else {
        println!("страницу {page} не взять");
        return;
    };
    // Слой без дедупа: глифы → слова → строки.
    let glyphs = match info::page_glyphs(&page_ref) {
        Ok(glyphs) => glyphs,
        Err(error) => {
            println!("глифы не взять: {error}");
            return;
        }
    };
    println!("=== глифов {}", glyphs.len());
    let lines = info::group_lines(info::group_words(&glyphs));

    let mut counts: HashMap<(String, i32, i32, i32, i32), (usize, f32, f32, f32, f32)> =
        HashMap::new();
    let mut total = 0usize;
    for line in &lines {
        for word in &line.words {
            total += 1;
            let entry = counts
                .entry(key_of(&word.text, &word.rect))
                .or_insert((0, word.rect.x0, word.rect.y0, word.rect.x1, word.rect.y1));
            entry.0 += 1;
        }
    }
    let mut dups: Vec<_> = counts.into_iter().filter(|(_, v)| v.0 > 1).collect();
    dups.sort_by_key(|(_, v)| std::cmp::Reverse(v.0));
    println!("=== строк {}, слов {}, дублей {}", lines.len(), total, dups.len());
    for (key, value) in dups.iter() {
        println!(
            "  {:?} x{} в {:.1}..{:.1} {:.1}..{:.1}",
            key.0, value.0, value.1, value.3, value.2, value.4
        );
    }

    // Строки, где встречается искомое слово: с номерами строк и словами.
    if let Some(needle) = needle {
        println!("=== строки со словом");
        for (index, line) in lines.iter().enumerate() {
            if line.text().to_lowercase().contains(&needle) {
                println!("  [{index}] {:?}", line.text());
                for (word_index, word) in line.words.iter().enumerate() {
                    println!(
                        "      ({word_index}) {:?}  x {:.1}..{:.1}  y {:.1}..{:.1}",
                        word.text,
                        word.rect.x0,
                        word.rect.x1,
                        word.rect.y0,
                        word.rect.y1
                    );
                }
            }
        }
    }
}
