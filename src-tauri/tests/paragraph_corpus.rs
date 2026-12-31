//! Прогон по корпусу: где абзац рвётся пополам.
//!
//! Проверочный инструмент: файлов с рамками в репозитории нет, а глазом
//! сотни страниц не проверить. Проба считает подозрительные разрывы: строка
//! кончилась у самого края (значит, абзац продолжался), а следующий абзац
//! начался с той же позиции — то есть абзац разрезали пополам.
//!
//! Заодно считаются рамки по видам: правка правил таблиц не должна убирать
//! настоящие таблицы и плодить новые.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test paragraph_corpus -- --ignored --nocapture`
//!
//! Переменные окружения:
//! * `MARINPDF_PARA_CORPUS` — папка с PDF (берутся все `*.pdf`);
//! * `MARINPDF_PARA_LIMIT` — сколько файлов взять (по умолчанию 100);
//! * `MARINPDF_PARA_PAGES` — сколько страниц у файла (по умолчанию 6);
//! * `MARINPDF_PARA_REPORT` — папка для подробного отчёта (не обязательно).

use std::path::{Path, PathBuf};

use marinpdf_lib::editor;
use marinpdf_lib::ops::layout::FrameKind;
use marinpdf_lib::pdfdoc;

/// Строка: рамка, к которой она относится, и её края.
struct Row {
    frame: usize,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

fn corpus() -> Option<PathBuf> {
    let path = std::env::var("MARINPDF_PARA_CORPUS").ok()?;
    let path = PathBuf::from(path);
    path.is_dir().then_some(path)
}

fn limit() -> usize {
    std::env::var("MARINPDF_PARA_LIMIT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(100)
}

fn pages() -> u32 {
    std::env::var("MARINPDF_PARA_PAGES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(6)
}

/// Короткий кусок текста.
fn brief(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= 60 {
        return one;
    }
    one.chars().take(60).collect()
}

#[test]
#[ignore = "нужен корпус: MARINPDF_PARA_CORPUS"]
fn corpus_report() {
    let Some(root) = corpus() else {
        println!("Корпус не найден — задайте MARINPDF_PARA_CORPUS");
        return;
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&root)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension().map(|ext| ext.eq_ignore_ascii_case("pdf")).unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files.truncate(limit());

    let mut files_with_breaks = 0usize;
    let mut total_breaks = 0usize;
    let mut pages_seen = 0usize;
    let mut failures: Vec<String> = Vec::new();
    let mut paragraphs = 0usize;
    let mut table_cells = 0usize;
    let mut callouts = 0usize;
    let mut single_lines = 0usize;
    let mut frames_total = 0usize;
    let mut lines_total = 0usize;

    for path in &files {
        let mut file_paragraphs = 0usize;
        let mut file_cells = 0usize;
        let mut file_callouts = 0usize;
        let mut file_lines = 0usize;
        let Ok(doc) = pdfdoc::load(path, None) else {
            failures.push(format!("{}: не читается", path.display()));
            continue;
        };
        let ids = pdfdoc::page_ids(&doc);
        for number in 1..=pages().min(ids.len() as u32) {
            let Some(id) = ids.get((number - 1) as usize) else {
                continue;
            };
            let (Ok(frames), Ok(lines)) = (
                editor::lines::page_frames(&doc, *id, number),
                editor::lines::page_lines(&doc, *id, number),
            ) else {
                failures.push(format!("{}: стр. {number}: рамки не собрались", path.display()));
                continue;
            };
            pages_seen += 1;
            frames_total += frames.frames.len();
            lines_total += lines.lines.len();
            let mut page_counts = [0usize; 4];
            for frame in &frames.frames {
                match frame.kind {
                    FrameKind::Paragraph => {
                        paragraphs += 1;
                        page_counts[0] += 1;
                    }
                    FrameKind::TableCell => {
                        table_cells += 1;
                        page_counts[1] += 1;
                    }
                    FrameKind::CalloutLine => {
                        callouts += 1;
                        page_counts[2] += 1;
                    }
                    FrameKind::SingleLine => {
                        single_lines += 1;
                        page_counts[3] += 1;
                    }
                }
            }
            file_paragraphs += page_counts[0];
            file_cells += page_counts[1];
            file_callouts += page_counts[2];
            file_lines += page_counts[3];
            // Строки к рамкам: по центру строки.
            let mut rows: Vec<Row> = Vec::new();
            for line in &lines.lines {
                let cx = line.rect.left + line.rect.width / 2.0;
                let cy = line.rect.top + line.rect.height / 2.0;
                let owner = frames
                    .frames
                    .iter()
                    .position(|frame| {
                        cx >= frame.bbox.left
                            && cx <= frame.bbox.left + frame.bbox.width
                            && cy >= frame.bbox.top
                            && cy <= frame.bbox.top + frame.bbox.height
                    });
                let Some(frame) = owner else {
                    continue;
                };
                rows.push(Row {
                    frame,
                    left: line.rect.left,
                    right: line.rect.left + line.rect.width,
                    top: line.rect.top,
                    bottom: line.rect.top + line.rect.height,
                });
            }
            // Разрывы: соседние абзацы одного столбца, где первый кончился у
            // самого края, а второй начался с той же позиции.
            let mut breaks_here = 0usize;
            for (position, frame) in frames.frames.iter().enumerate() {
                let Some(next) = frames.frames.get(position + 1) else {
                    continue;
                };
                if frame.kind != next.kind {
                    continue;
                }
                let first: Vec<&Row> = rows.iter().filter(|row| row.frame == position).collect();
                let second: Vec<&Row> = rows.iter().filter(|row| row.frame == position + 1).collect();
                if first.is_empty() || second.is_empty() {
                    continue;
                }
                let same_column = {
                    let a = frames.frames[position].bbox;
                    let b = frames.frames[position + 1].bbox;
                    let shared = (a.left.min(b.left + b.width) - a.left.max(b.left)).max(0.0);
                    let narrow = a.width.min(b.width).max(0.01);
                    shared / narrow > 0.8
                };
                if !same_column {
                    continue;
                }
                let last = first.iter().max_by(|a, b| a.bottom.total_cmp(&b.bottom)).unwrap();
                let start = second.iter().min_by(|a, b| a.top.total_cmp(&b.top)).unwrap();
                let edge = first.iter().map(|row| row.right).fold(f32::MIN, f32::max);
                let full = last.right >= edge - 3.0;
                let flush = (start.left - first.iter().map(|row| row.left).fold(f32::MAX, f32::min)).abs() <= 3.0;
                let gap = start.top - last.bottom;
                let close = gap <= (last.bottom - last.top).max(1.0) * 2.0;
                if full && flush && close {
                    breaks_here += 1;
                    println!(
                        "РАЗРЫВ {} стр. {position}: {:?} → {:?}",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        brief(&frame.text),
                        brief(&next.text)
                    );
                }
            }
            if breaks_here > 0 {
                files_with_breaks += 1;
                total_breaks += breaks_here;
            }
        }
        println!(
            "ФАЙЛ {} абзацев={} ячеек={} врезок={} строк={}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            file_paragraphs,
            file_cells,
            file_callouts,
            file_lines
        );
    }

    println!("\n=== Итог ===");
    println!("файлов: {}", files.len());
    println!("страниц: {pages_seen}");
    println!("файлов с разрывами: {files_with_breaks}");
    println!("разрывов всего: {total_breaks}");
    println!("рамок всего: {frames_total}");
    println!("абзацев: {paragraphs}");
    println!("ячеек таблиц: {table_cells}");
    println!("рамок-врезок: {callouts}");
    println!("одиночных строк: {single_lines}");
    println!("строк текста: {lines_total}");
    if !failures.is_empty() {
        println!("не прочитаны: {}", failures.len());
        for failure in failures.iter().take(20) {
            println!("  {failure}");
        }
    }
    let _ = Path::new("");
}
