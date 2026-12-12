//! Разведка абзацев страницы: текст с плейсхолдерами, прогоны начертания,
//! фрагменты и ячейки. Нужна, когда вёрстка поехала, а по картинке не понять,
//! где именно: в разбиении строк, в колонках или в прогонах начертания.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test blocks_probe -- --nocapture --ignored'
//!
//! Переменные: MARINPDF_BLOCKS_PDF, MARINPDF_BLOCKS_PAGES ('3,4'),
//! MARINPDF_BLOCKS_NEEDLE (подстроки через ';', пусто — все абзацы).

use std::path::PathBuf;

use marinpdf_lib::ops::{layout, regions};
use marinpdf_lib::pdfdoc;
use marinpdf_lib::pdfium_engine;
use pdfium_render::prelude::*;

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn blocks_report() {
    let Ok(input) = std::env::var("MARINPDF_BLOCKS_PDF") else {
        println!("Файл не найден — задайте MARINPDF_BLOCKS_PDF");
        return;
    };
    let path = PathBuf::from(input);
    let pages: Vec<u32> = std::env::var("MARINPDF_BLOCKS_PAGES")
        .unwrap_or_else(|_| "1".into())
        .split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    let needles: Vec<String> = std::env::var("MARINPDF_BLOCKS_NEEDLE")
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_string)
        .collect();

    let doc = pdfdoc::load(&path, None).expect("lopdf");
    let ids = pdfdoc::page_ids(&doc);
    let engine = pdfium_engine::open(&path, None).expect("pdfium");
    println!("Файл: {}", path.display());

    for number in pages {
        let index = (number - 1) as usize;
        let Some(id) = ids.get(index) else {
            continue;
        };
        let fills = regions::page_fills(&doc, *id);
        let found = regions::regions_of(&fills, pdfdoc::visible_box(&doc, *id));
        let page = engine.pages().get(index as i32).expect("страница");
        let blocks = layout::extract_page_in(&page, number, &found).expect("абзацы");
        println!("\n=== страница {number}: абзацев {} ===", blocks.len());
        for (position, block) in blocks.iter().enumerate() {
            if !needles.is_empty()
                && !needles
                    .iter()
                    .any(|needle| block.text.contains(needle.as_str()))
            {
                continue;
            }
            println!(
                "[{position}] x={:.1}..{:.1} y={:.1}..{:.1} строк {} кегль {:.1} {:?} выравнивание {:?} ячейка {}",
                block.rect.x0,
                block.rect.x1,
                block.rect.y0,
                block.rect.y1,
                block.line_count,
                block.font_size,
                block.family,
                block.align,
                block.cell.is_some()
            );
            println!("    текст: {:?}", block.text);
            for run in &block.styles {
                let slice: String = block
                    .text
                    .chars()
                    .skip(run.from)
                    .take(run.to.saturating_sub(run.from))
                    .collect();
                println!(
                    "    прогон {}..{} {:?} цвет {:?} → {:?}",
                    run.from, run.to, run.family, run.color, slice
                );
            }
            for (fragment_index, fragment) in block.fragments.iter().enumerate() {
                println!(
                    "    фрагмент {fragment_index}: {:?} кегль {:.1} подъём {:.1} формула {} {:?}",
                    fragment.text, fragment.size, fragment.rise, fragment.formula, fragment.family
                );
            }
        }
    }
}
