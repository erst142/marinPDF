//! Проба блоков перевода: что ядро считает абзацем на странице.
//!
//! Проверочный инструмент, а не тест приёмки: ему нужен файл, поэтому он
//! помечен `#[ignore]` и запускается вручную.
//!
//! Переменные окружения:
//! * `MARINPDF_PROBE_PDF` — один файл;
//! * `MARINPDF_PROBE_PAGES` — номера страниц через запятую.

use marinpdf_lib::ops::layout;
use marinpdf_lib::ops::regions;
use marinpdf_lib::pdfdoc;
use marinpdf_lib::pdfium_engine;

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn block_report() {
    let Ok(input) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("Файл не найден — задайте MARINPDF_PROBE_PDF");
        return;
    };
    let pages: Vec<u32> = std::env::var("MARINPDF_PROBE_PAGES")
        .ok()
        .map(|spec| {
            spec.split(',')
                .filter_map(|part| part.trim().parse().ok())
                .collect()
        })
        .unwrap_or_else(|| vec![1]);
    let path = std::path::PathBuf::from(&input);
    let document = pdfium_engine::open(&path, None).expect("документ");
    let doc = pdfdoc::load(&path, None).ok();
    let ids = doc.as_ref().map(pdfdoc::page_ids).unwrap_or_default();
    for number in pages {
        let page = document.pages().get((number as i32) - 1).expect("страница");
        let found = match doc.as_ref() {
            Some(doc) => ids
                .get((number as usize) - 1)
                .map(|id| regions::page_regions(doc, *id))
                .unwrap_or_default(),
            None => Vec::new(),
        };
        println!("=== страница {number}: регионов {}", found.len());
        for region in &found {
            println!(
                "  регион {:?} x {:.1}..{:.1} y {:.1}..{:.1} ячеек {}",
                region.kind, region.rect.x0, region.rect.x1, region.rect.y0, region.rect.y1,
                region.cells.len()
            );
        }
        let blocks = layout::extract_page_in(&page, number, &found).expect("блоки");
        println!("  блоков {}", blocks.len());
        for block in &blocks {
            let text: String = block.plain().chars().take(70).collect();
            println!(
                "  блок x {:.1}..{:.1} y {:.1}..{:.1} строк {} ячейка {} текст «{text}»",
                block.rect.x0,
                block.rect.x1,
                block.rect.y0,
                block.rect.y1,
                block.line_count,
                block.cell.is_some()
            );
        }
    }
}
