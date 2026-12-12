//! Разведка регионов на реальном файле: заливки, таблицы и плашки, и то, как
//! текстовые объекты PDFium ложатся на ячейки.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test regions_probe -- --nocapture --ignored'

use std::path::PathBuf;

use marinpdf_lib::ops::regions;
use marinpdf_lib::pdfdoc::{self, Rect};
use marinpdf_lib::ops::tables;
use marinpdf_lib::pdfium_engine;
use pdfium_render::prelude::*;

fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_REGIONS_PDF") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

/// Доля площади 'inner', лежащая внутри 'outer'.
fn share(outer: Rect, inner: Rect) -> f32 {
    let width = (outer.x1.min(inner.x1) - outer.x0.max(inner.x0)).max(0.0);
    let height = (outer.y1.min(inner.y1) - outer.y0.max(inner.y0)).max(0.0);
    let area = (inner.width() * inner.height()).max(0.01);
    width * height / area
}

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn regions_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_REGIONS_PDF");
        return;
    };
    let doc = pdfdoc::load(&path, None).expect("lopdf");
    let ids = pdfdoc::page_ids(&doc);
    let engine = pdfium_engine::open(&path, None).expect("pdfium");
    println!("Файл: {}", path.display());

    for (index, id) in ids.iter().enumerate() {
        let fills = regions::page_fills(&doc, *id);
        let page = pdfdoc::visible_box(&doc, *id);
        let found = regions::regions_of(&fills, page);
        println!(
            "\n=== страница {}: заливок {}, регионов {} ===",
            index + 1,
            fills.len(),
            found.len()
        );
        for region in &found {
            println!(
                "  {:?} x={:.1}..{:.1} y={:.1}..{:.1} ячеек {}",
                region.kind,
                region.rect.x0,
                region.rect.x1,
                region.rect.y0,
                region.rect.y1,
                region.cells.len()
            );
        }

        // Линейки из заливок: тонкий прямоугольник — это линия таблицы.
        let (mut verticals, mut horizontals) = (Vec::new(), Vec::new());
        for fill in &fills {
            let (w, h) = (fill.rect.width(), fill.rect.height());
            if h <= 2.5 && w >= 18.0 {
                horizontals.push((fill.rect.y0 + fill.rect.y1) / 2.0);
            } else if w <= 2.5 && h >= 18.0 {
                verticals.push((fill.rect.x0 + fill.rect.x1) / 2.0);
            }
        }
        let mut verticals_sorted = verticals.clone();
        let mut horizontals_sorted = horizontals.clone();
        verticals_sorted.sort_by(f32::total_cmp);
        horizontals_sorted.sort_by(f32::total_cmp);
        let cluster = |mut values: Vec<f32>| -> Vec<f32> {
            values.sort_by(f32::total_cmp);
            let mut out: Vec<f32> = Vec::new();
            for value in values {
                match out.last_mut() {
                    Some(last) if (value - *last).abs() <= 3.0 => *last = (*last + value) / 2.0,
                    _ => out.push(value),
                }
            }
            out
        };
        let cv = cluster(verticals_sorted.clone());
        let ch = cluster(horizontals_sorted.clone());
        println!(
            "  линейки из заливок: вертикальных {} (кластеров {}), горизонтальных {} (кластеров {})",
            verticals.len(),
            cv.len(),
            horizontals.len(),
            ch.len()
        );
        println!("    вертикали: {:?}", cv);
        println!("    горизонтали: {:?}", ch);

        let pdfium_page = engine.pages().get(index as i32).expect("страница");
        // Линейки от PDFium: там видны и обводки, которых нет среди заливок.
        let area = Rect::new(0.0, 0.0, pdfium_page.width().value, pdfium_page.height().value);
        let (pv, ph) = tables::find_rulings(&pdfium_page, area);
        println!("  линейки от PDFium: вертикальных {}, горизонтальных {}", pv.len(), ph.len());
        let words: Vec<Rect> = pdfium_page
            .objects()
            .iter()
            .filter(|object| object.object_type() == PdfPageObjectType::Text)
            .filter_map(|object| object.bounds().ok())
            .map(|bounds| {
                Rect::new(
                    bounds.left().value,
                    bounds.bottom().value,
                    bounds.right().value,
                    bounds.top().value,
                )
            })
            .collect();
        let by_fills = regions::detect_ruled_grid_cells(&cv, &ch, &words);
        println!("  таблиц по линейкам из заливок: {}", by_fills.len());
        for table in &by_fills {
            println!(
                "    ячеек {} x={:.1}..{:.1} y={:.1}..{:.1}",
                table.cells.len(),
                table.bbox.x0,
                table.bbox.x1,
                table.bbox.y0,
                table.bbox.y1
            );
        }
        let ruled = regions::detect_ruled_grid_cells(&pv, &ph, &words);
        println!("  таблиц по линейкам PDFium: {}", ruled.len());
        for table in &ruled {
            println!(
                "    ячеек {} x={:.1}..{:.1} y={:.1}..{:.1}",
                table.cells.len(),
                table.bbox.x0,
                table.bbox.x1,
                table.bbox.y0,
                table.bbox.y1
            );
        }
        let (mut total, mut spanning, mut orphan) = (0, 0, 0);
        for object in pdfium_page.objects().iter() {
            if object.object_type() != PdfPageObjectType::Text {
                continue;
            }
            let Ok(bounds) = object.bounds() else {
                continue;
            };
            let rect = Rect::new(
                bounds.left().value,
                bounds.bottom().value,
                bounds.right().value,
                bounds.top().value,
            );
            total += 1;
            for region in &found {
                if share(region.rect, rect) < 0.5 {
                    continue;
                }
                let touched: Vec<usize> = region
                    .cells
                    .iter()
                    .enumerate()
                    .filter(|(_, cell)| share(cell.rect, rect) >= 0.1)
                    .map(|(cell, _)| cell)
                    .collect();
                if touched.is_empty() {
                    orphan += 1;
                    println!(
                        "    объект x={:.1}..{:.1} y={:.1}..{:.1} в регионе, но не в ячейке",
                        rect.x0, rect.x1, rect.y0, rect.y1
                    );
                } else if touched.len() > 1 {
                    spanning += 1;
                    println!(
                        "    объект x={:.1}..{:.1} y={:.1}..{:.1} пересекает ячейки {:?}",
                        rect.x0, rect.x1, rect.y0, rect.y1, touched
                    );
                }
            }
        }
        println!("  текстовых объектов {total}, пересекают несколько ячеек: {spanning}, без ячейки: {orphan}");
    }
}
