//! Аудит рамок: не потерян ли текст и не склеились ли две колонки.
//!
//! Проба корпуса (paragraph_corpus) считает рамки и разрывы абзаца, но не
//! отвечает на главный вопрос: не пропал ли текст. Здесь считается прямо:
//!
//! * без_рамки — строки текста, не попавшие ни в одну рамку: их редактор не
//!   увидит, текст пропал;
//! * на_две_колонки — рамки, в которых строки стоят в двух столбцах: такая
//!   рамка накрывает текст двух колонок, и выделение по ней идёт через
//!   межколонник;
//! * знаки — число знаков в строках и в рамках: рамки не должны терять текст,
//!   который есть в строках.
//!
//! Запуск:
//! cargo test --manifest-path src-tauri\Cargo.toml --test paragraph_audit -- --ignored --nocapture
//!
//! Переменные окружения:
//! * MARINPDF_PARA_CORPUS — папка с PDF;
//! * MARINPDF_PARA_LIMIT — сколько файлов взять (по умолчанию 100);
//! * MARINPDF_PARA_PAGES — сколько страниц у файла (по умолчанию 6).

use std::path::PathBuf;

use marinpdf_lib::editor;
use marinpdf_lib::ops::layout::FrameKind;
use marinpdf_lib::pdfdoc;

/// Рамка со строками, попавшими в неё по центру.
struct Frame {
    kind: FrameKind,
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    size: f32,
    text: String,
    /// Текст рамки без пробелов: с ним сравнивается текст строки.
    plain: String,
    lines: Vec<(f32, f32)>,
    /// Ячейки таблиц, чьи строки попали в рамку: у абзаца их быть не должно.
    cells: Vec<usize>,
}

impl Frame {
    /// Строки рамки стоят в двух столбцах.
    ///
    /// Строки сортируются по левому краю, и ищется самый широкий разрыв между
    /// ними. Разрыв шире полутора кегля — это межколонник: в одном столбце
    /// строки перекрываются по горизонтали, а в двух — нет.
    fn in_two_columns(&self) -> bool {
        if self.lines.len() < 2 {
            return false;
        }
        let mut spans: Vec<(f32, f32)> = self.lines.clone();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let limit = (self.size * 1.5).max(8.0);
        let mut gap: f32 = 0.0;
        let mut end = spans[0].1;
        for (left, right) in spans.iter().skip(1) {
            gap = gap.max(left - end);
            end = end.max(*right);
        }
        gap > limit
    }
}

/// Знаки без пробелов: длину текста сравниваем по ним.
fn marks(text: &str) -> usize {
    text.chars().filter(|ch| !ch.is_whitespace()).count()
}

fn corpus() -> Option<PathBuf> {
    let path = std::env::var("MARINPDF_PARA_CORPUS").ok()?;
    let path = PathBuf::from(path);
    path.is_dir().then_some(path)
}

fn number(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
#[ignore = "нужен корпус: MARINPDF_PARA_CORPUS"]
fn audit_report() {
    let Some(root) = corpus() else {
        println!("Корпус не найден — задайте MARINPDF_PARA_CORPUS");
        return;
    };
    let limit = number("MARINPDF_PARA_LIMIT", 100);
    let pages = number("MARINPDF_PARA_PAGES", 6) as u32;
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
    files.truncate(limit);

    let mut lost_lines = 0usize;
    let mut two_columns = 0usize;
    let mut line_marks = 0usize;
    let mut frame_marks = 0usize;
    let mut files_with_lost = 0usize;
    let mut files_with_two = 0usize;
    let mut two_paragraphs = 0usize;
    let mut paragraphs_over_cells = 0usize;
    let mut missing_text = 0usize;
    let mut files_with_missing = 0usize;
    let mut pages_seen = 0usize;

    for path in &files {
        let Ok(doc) = pdfdoc::load(path, None) else {
            println!("НЕ ЧИТАЕТСЯ {}", path.file_name().unwrap_or_default().to_string_lossy());
            continue;
        };
        let ids = pdfdoc::page_ids(&doc);
        let (mut file_lost, mut file_two) = (0usize, 0usize);
        let mut file_two_paragraphs = 0usize;
        let mut file_over_cells = 0usize;
        let (mut file_line_marks, mut file_frame_marks) = (0usize, 0usize);
        let (mut file_frames, mut file_lines) = (0usize, 0usize);
        let (mut file_missing, mut file_cells) = (0usize, 0usize);
        for number in 1..=pages.min(ids.len() as u32) {
            let Some(id) = ids.get((number - 1) as usize) else {
                continue;
            };
            let (Ok(frames), Ok(lines)) = (
                editor::lines::page_frames(&doc, *id, number),
                editor::lines::page_lines(&doc, *id, number),
            ) else {
                continue;
            };
            pages_seen += 1;
            let mut boxes: Vec<Frame> = frames
                .frames
                .iter()
                .map(|frame| Frame {
                    kind: frame.kind,
                    left: frame.bbox.left,
                    right: frame.bbox.left + frame.bbox.width,
                    top: frame.bbox.top,
                    bottom: frame.bbox.top + frame.bbox.height,
                    size: frame.font_size,
                    text: frame.text.clone(),
                    plain: frame.text.split_whitespace().collect::<Vec<_>>().join(" "),
                    lines: Vec::new(),
                    cells: Vec::new(),
                })
                .collect();
            file_frames += boxes.len();
            file_cells += boxes.iter().filter(|frame| frame.kind == FrameKind::TableCell).count();
            file_frame_marks += boxes.iter().map(|frame| marks(&frame.text)).sum::<usize>();
            // Строки раздаются рамкам по центру: как это делает редактор.
            for line in &lines.lines {
                let cx = line.rect.left + line.rect.width / 2.0;
                let cy = line.rect.top + line.rect.height / 2.0;
                file_lines += 1;
                file_line_marks += marks(&line.text);
                let plain = line.text.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut owner: Option<usize> = None;
                let mut owner_area = f32::MAX;
                // Рамки страницы перекрываются: широкая строка попадает и в
                // узкую рамку рядом. Поэтому сначала ищем рамку, чей текст
                // содержит строку, — и только потом берём самую узкую.
                for (index, frame) in boxes.iter().enumerate() {
                    if cx < frame.left || cx > frame.right || cy < frame.top || cy > frame.bottom {
                        continue;
                    }
                    if plain.is_empty() || !frame.plain.contains(&plain) {
                        continue;
                    }
                    let area = (frame.right - frame.left) * (frame.bottom - frame.top);
                    if area < owner_area {
                        owner_area = area;
                        owner = Some(index);
                    }
                }
                if owner.is_none() {
                    for (index, frame) in boxes.iter().enumerate() {
                        if cx < frame.left || cx > frame.right || cy < frame.top || cy > frame.bottom {
                            continue;
                        }
                        let area = (frame.right - frame.left) * (frame.bottom - frame.top);
                        if area < owner_area {
                            owner_area = area;
                            owner = Some(index);
                        }
                    }
                }
                // Ячейки таблиц, в которые попала строка: у абзаца их быть
                // не должно — иначе абзац накрыл две ячейки сразу.
                let mut cell_owners: Vec<usize> = Vec::new();
                for (index, frame) in boxes.iter().enumerate() {
                    if frame.kind == FrameKind::TableCell
                        && cx >= frame.left
                        && cx <= frame.right
                        && cy >= frame.top
                        && cy <= frame.bottom
                        && !cell_owners.contains(&index)
                    {
                        cell_owners.push(index);
                    }
                }
                match owner {
                    Some(index) => {
                        let right = line.rect.left + line.rect.width;
                        boxes[index].lines.push((line.rect.left, right));
                        for cell in cell_owners {
                            if !boxes[index].cells.contains(&cell) {
                                boxes[index].cells.push(cell);
                            }
                        }
                        // Текст строки должен быть в тексте рамки: рамка, в
                        // которой строки нет, теряет текст.
                        if !plain.is_empty() && !boxes[index].plain.contains(&plain) {
                            file_missing += 1;
                            if file_missing <= 3 {
                                println!(
                                    "  ТЕКСТ НЕ В РАМКЕ {} стр. {number}: {}",
                                    path.file_name().unwrap_or_default().to_string_lossy(),
                                    plain.chars().take(60).collect::<String>()
                                );
                            }
                        }
                    }
                    None => {
                        file_lost += 1;
                        if file_lost <= 3 {
                            println!(
                                "  БЕЗ РАМКИ {} стр. {number}: {}",
                                path.file_name().unwrap_or_default().to_string_lossy(),
                                line.text.chars().take(60).collect::<String>()
                            );
                        }
                    }
                }
            }
            for frame in &boxes {
                if frame.in_two_columns() {
                    file_two += 1;
                    if frame.kind == FrameKind::Paragraph {
                        file_two_paragraphs += 1;
                    }
                    if frame.kind == FrameKind::Paragraph && frame.cells.len() > 1 {
                        file_over_cells += 1;
                        if file_over_cells <= 3 {
                            println!(
                                "  АБЗАЦ НАКРЫЛ ЯЧЕЙКИ {} стр. {number}: {}",
                                path.file_name().unwrap_or_default().to_string_lossy(),
                                frame.text.chars().take(70).collect::<String>()
                            );
                        }
                    }
                    if file_two <= 3 {
                        println!(
                            "  ДВЕ КОЛОНКИ {} стр. {number}: {:?} {}",
                            path.file_name().unwrap_or_default().to_string_lossy(),
                            frame.kind,
                            frame.text.chars().take(70).collect::<String>()
                        );
                    }
                }
            }
        }
        lost_lines += file_lost;
        two_columns += file_two;
        two_paragraphs += file_two_paragraphs;
        paragraphs_over_cells += file_over_cells;
        missing_text += file_missing;
        if file_missing > 0 {
            files_with_missing += 1;
        }
        line_marks += file_line_marks;
        frame_marks += file_frame_marks;
        if file_lost > 0 {
            files_with_lost += 1;
        }
        if file_two > 0 {
            files_with_two += 1;
        }
        println!(
            "ФАЙЛ {} строк={} знаков_строк={} рамок={} ячеек={} знаков_рамок={} без_рамки={} текст_не_в_рамке={} две_колонки={} две_колонки_абзац={} абзац_накрыл_ячейки={}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            file_lines,
            file_line_marks,
            file_frames,
            file_cells,
            file_frame_marks,
            file_lost,
            file_missing,
            file_two,
            file_two_paragraphs,
            file_over_cells
        );
    }

    println!("\n=== Итог аудита ===");
    println!("файлов: {}", files.len());
    println!("страниц: {pages_seen}");
    println!("знаков в строках: {line_marks}");
    println!("знаков в рамках: {frame_marks}");
    println!("строк без рамки: {lost_lines} (файлов: {files_with_lost})");
    println!("строк, чей текст не в рамке: {missing_text} (файлов: {files_with_missing})");
    println!("рамок на две колонки: {two_columns} (файлов: {files_with_two})");
    println!("из них абзацев: {two_paragraphs}");
    println!("абзацев, накрывших две ячейки таблицы: {paragraphs_over_cells}");
}
