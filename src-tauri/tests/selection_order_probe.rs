//! Проба порядка чтения на реальном конвейере: разрывы по колонкам,
//! табличный порядок и симптомы для пользователя.
//!
//! Проверочный инструмент, а не тест приёмки: ему нужны файлы, поэтому он
//! помечен `#[ignore]` и запускается вручную.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test selection_order_probe -- --ignored --nocapture`
//!
//! Переменные окружения:
//! * `MARINPDF_PROBE_PDF` — один файл;
//! * `MARINPDF_CORPUS_DIR` — папка с PDF (берутся все `*.pdf`, по алфавиту);
//! * `MARINPDF_PROBE_PAGES` — диапазон страниц, например `1-5`;
//! * `MARINPDF_PROBE_MAX_PAGES` — сколько страниц смотреть у каждого файла (40);
//! * `MARINPDF_PROBE_DUMP_DIR` — папка для дампов строк (для стенда на GNU).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use marinpdf_lib::ops::columns::{self, Gutter, Item};
use marinpdf_lib::ops::info::{self, Direction, Glyph, TextLine};
use marinpdf_lib::ops::regions;
use marinpdf_lib::pdfdoc;
use marinpdf_lib::pdfium_engine;

/// Страницы, которые смотрит проба: `1-5`, `3` или пусто — все до предела.
fn wanted_pages(spec: Option<&str>, total: usize, limit: usize) -> Vec<usize> {
    let mut pages: Vec<usize> = match spec.map(str::trim).filter(|s| !s.is_empty()) {
        Some(spec) => {
            let mut out: Vec<usize> = Vec::new();
            for part in spec.split(',') {
                let part = part.trim();
                if let Some((from, to)) = part.split_once('-') {
                    let from: usize = from.trim().parse().unwrap_or(1);
                    let to: usize = to.trim().parse().unwrap_or(total);
                    out.extend(from..=to.min(total));
                } else if let Ok(one) = part.parse::<usize>() {
                    out.push(one);
                }
            }
            out
        }
        None => (1..=total).collect(),
    };
    pages.retain(|page| *page >= 1 && *page <= total);
    pages.truncate(limit);
    pages
}

/// Строки одной группы направления — так же, как их собирает
/// `info::lines_by_direction_with_columns`: каждое направление в своей
/// системе строки, повёрнутый текст в общие строки не попадает.
struct Group {
    direction: Direction,
    lines: Vec<TextLine>,
}

fn groups_of(glyphs: Vec<Glyph>, upright: Direction) -> Vec<Group> {
    const ALL: [Direction; 4] = [
        Direction::Right,
        Direction::Up,
        Direction::Left,
        Direction::Down,
    ];
    let mut buckets: Vec<(Direction, Vec<Glyph>)> = ALL.iter().map(|&d| (d, Vec::new())).collect();
    for mut glyph in glyphs {
        glyph.rect = glyph.direction.to_line_space(glyph.rect);
        buckets[glyph.direction as usize].1.push(glyph);
    }
    buckets.retain(|(_, glyphs)| !glyphs.is_empty());
    buckets.sort_by_key(|(direction, glyphs)| (*direction != upright, std::cmp::Reverse(glyphs.len())));

    let mut out: Vec<Group> = Vec::new();
    for (direction, glyphs) in buckets {
        let mut lines = info::group_lines(info::group_words(&glyphs));
        for line in lines.iter_mut() {
            line.rect = direction.from_line_space(line.rect);
            for word in line.words.iter_mut() {
                word.rect = direction.from_line_space(word.rect);
                if let Some(ink) = word.ink_rect.as_mut() {
                    *ink = direction.from_line_space(*ink);
                }
            }
        }
        out.push(Group { direction, lines });
    }
    out
}

/// Строки в виде элементов для детектора колонок.
fn items_of(lines: &[TextLine]) -> Vec<Vec<Item>> {
    lines
        .iter()
        .map(|line| {
            line.words
                .iter()
                .map(|word| Item::new(word.rect, word.font_size))
                .collect()
        })
        .collect()
}

/// Есть ли в строке текст по обе стороны коридора.
fn both_sides(row: &[Item], gutter: &Gutter) -> bool {
    let left = row.iter().any(|item| item.rect.x1 <= gutter.x0 + 0.5);
    let right = row.iter().any(|item| item.rect.x0 >= gutter.x1 - 0.5);
    left && right
}

/// Межколонники, найденные хоть в одной полосе страницы.
fn page_gutters(split: &columns::Split) -> Vec<Gutter> {
    let mut all: Vec<Gutter> = Vec::new();
    for band in &split.bands {
        for gutter in &band.gutters {
            let known = all
                .iter()
                .any(|other| other.x0 <= gutter.x1 + 0.5 && other.x1 >= gutter.x0 - 0.5);
            if !known {
                all.push(*gutter);
            }
        }
    }
    all.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    all
}

/// Метрики страницы.
#[derive(Debug, Default, Clone, Copy)]
struct PageMetrics {
    rows: usize,
    bands: usize,
    columns: usize,
    /// Строки, где текст идёт по обе стороны межколонника своей полосы, а
    /// разрыва нет.
    merged_in_band: usize,
    /// То же, но по межколонникам, найденным в других полосах страницы.
    merged_context: usize,
    /// Разрывы с промежутком уже кегля: подозрение на разрез посреди прозы.
    narrow_breaks: usize,
    breaks: usize,
    /// Строки текстового слоя, где между словами широкий просвет: строка
    /// перескакивает из одного блока в другой.
    wide_gap_lines: usize,
    /// Строки слоя, в которых слова попали из разных строк одной таблицы.
    table_mixed_lines: usize,
    /// То же для слоя, собранного с заливками из файла (путь просмотрщика).
    wide_gap_lines_fills: usize,
    table_mixed_lines_fills: usize,
}

impl PageMetrics {
    fn add(&mut self, other: &PageMetrics) {
        self.rows += other.rows;
        self.bands += other.bands;
        self.merged_in_band += other.merged_in_band;
        self.merged_context += other.merged_context;
        self.narrow_breaks += other.narrow_breaks;
        self.breaks += other.breaks;
        self.wide_gap_lines += other.wide_gap_lines;
        self.table_mixed_lines += other.table_mixed_lines;
        self.wide_gap_lines_fills += other.wide_gap_lines_fills;
        self.table_mixed_lines_fills += other.table_mixed_lines_fills;
        self.columns = self.columns.max(other.columns);
    }
}

/// Считает метрики группы по строкам и плану колонок.
fn measure(lines: &[TextLine], split: &columns::Split) -> PageMetrics {
    let rows = items_of(lines);
    let mut metrics = PageMetrics {
        rows: rows.len(),
        bands: split.bands.len(),
        columns: split.count,
        ..PageMetrics::default()
    };
    let context = page_gutters(split);
    for (index, row) in rows.iter().enumerate() {
        let band = split.band_of(index);
        let own = split.gutters_of(band);
        for gutter in own {
            if both_sides(row, gutter) && split.breaks[index].is_empty() {
                metrics.merged_in_band += 1;
            }
        }
        for gutter in &context {
            let in_band = own
                .iter()
                .any(|other| other.x0 <= gutter.x1 + 0.5 && other.x1 >= gutter.x0 - 0.5);
            if !in_band && both_sides(row, gutter) {
                metrics.merged_context += 1;
            }
        }
        for &at in &split.breaks[index] {
            metrics.breaks += 1;
            let (Some(left), Some(right)) = (row.get(at - 1), row.get(at)) else {
                continue;
            };
            let gap = right.rect.x0 - left.rect.x1;
            let size = left.size.max(right.size).max(0.1);
            if gap < size {
                metrics.narrow_breaks += 1;
            }
        }
    }
    metrics
}

/// Пишет строки группы в текстовый файл — их читает стенд на GNU.
fn dump_rows(out: &mut String, page: usize, group: &Group) {
    let _ = writeln!(out, "page {page} group {:?}", group.direction);
    for (index, line) in group.lines.iter().enumerate() {
        let _ = writeln!(out, "row {index} y {:.2} {:.2}", line.rect.y0, line.rect.y1);
        for word in &line.words {
            let text: String = word
                .text
                .chars()
                .map(|ch| if ch.is_whitespace() { '_' } else { ch })
                .collect();
            let _ = writeln!(
                out,
                "item {:.2} {:.2} {:.2} {:.2} {:.2} {text}",
                word.rect.x0, word.rect.y0, word.rect.x1, word.rect.y1, word.font_size
            );
        }
    }
}

/// Метрики настоящего текстового слоя: широкие просветы и смешанные строки
/// таблиц.
///
/// Слой — то, что видит пользователь при протяжке выделения: слова стоят в
/// порядке чтения, и строка с широким просветом внутри — это переход из
/// одного блока в другой (из колонки в колонку или из ячейки в ячейку).
fn measure_layer(
    layer: &info::PageTextLayer,
    tables: &[regions::Region],
) -> (usize, usize) {
    let mut wide = 0usize;
    let mut mixed = 0usize;
    for line in &layer.lines {
        let mut widest = 0.0f32;
        for pair in line.words.windows(2) {
            let gap = pair[1].left - (pair[0].left + pair[0].width);
            widest = widest.max(gap);
        }
        let size = line
            .words
            .iter()
            .map(|word| word.font_size)
            .fold(0.1f32, f32::max);
        if widest > 2.5 * size {
            wide += 1;
        }
        // Строка, в которой слова из разных строк одной таблицы: порядок
        // чтения потерян, выделение захватит чужой столбец.
        for table in tables {
            let mut rows: Vec<usize> = Vec::new();
            for word in &line.words {
                let center_x = word.left + word.width / 2.0;
                let center_y = word.top + word.height / 2.0;
                let mut found = false;
                for (index, cell) in table.cells.iter().enumerate() {
                    if center_x >= cell.rect.x0
                        && center_x <= cell.rect.x1
                        && center_y >= cell.rect.y0
                        && center_y <= cell.rect.y1
                    {
                        if !rows.contains(&index) {
                            rows.push(index);
                        }
                        found = true;
                        break;
                    }
                }
                let _ = found;
            }
            if rows.len() > 1 {
                mixed += 1;
                break;
            }
        }
    }
    (wide, mixed)
}

/// Печатает группу: полосы, межколонники и строки, которые не порвались.
fn print_group(
    page: usize,
    group: &Group,
    split: &columns::Split,
    metrics: &PageMetrics,
    tables: usize,
) {
    println!(
        "  стр. {page} {:?}: строк {}, полос {}, колонок {}, таблиц {}, слитых в полосе {}, слитых по контексту {}, разрывов {} (узких {})",
        group.direction,
        metrics.rows,
        metrics.bands,
        metrics.columns,
        tables,
        metrics.merged_in_band,
        metrics.merged_context,
        metrics.breaks,
        metrics.narrow_breaks
    );
    for (index, band) in split.bands.iter().enumerate() {
        let gutters: Vec<String> = band
            .gutters
            .iter()
            .map(|g| {
                format!(
                    "{:.1}..{:.1} (опора {}, слева {}, справа {}, заполнение {:.2}/{:.2})",
                    g.x0, g.x1, g.merged, g.left, g.right, g.fill_left, g.fill_right
                )
            })
            .collect();
        println!(
            "    полоса {index}: строк {}, межколонники [{}]",
            band.rows.len(),
            gutters.join("; ")
        );
    }
    let rows = items_of(&group.lines);
    let context = page_gutters(split);
    for (index, row) in rows.iter().enumerate() {
        let band = split.band_of(index);
        let own = split.gutters_of(band);
        let mut crossed: Vec<String> = Vec::new();
        for gutter in own {
            if both_sides(row, gutter) && split.breaks[index].is_empty() {
                crossed.push(format!("{:.1}..{:.1}", gutter.x0, gutter.x1));
            }
        }
        for gutter in &context {
            let in_band = own
                .iter()
                .any(|other| other.x0 <= gutter.x1 + 0.5 && other.x1 >= gutter.x0 - 0.5);
            if !in_band && both_sides(row, gutter) {
                crossed.push(format!("контекст {:.1}..{:.1}", gutter.x0, gutter.x1));
            }
        }
        if !crossed.is_empty() {
            let text: Vec<&str> = group.lines[index]
                .words
                .iter()
                .map(|word| word.text.as_str())
                .collect();
            println!(
                "    строка {index} (y {:.1}): через [{}] «{}»",
                group.lines[index].rect.y0,
                crossed.join(", "),
                text.join(" ")
            );
        }
    }
}

/// Прогоняет один файл.
fn run_file(
    path: &Path,
    spec: Option<&str>,
    limit: usize,
    dump: Option<&Path>,
    quiet: bool,
) -> PageMetrics {
    let mut total_metrics = PageMetrics::default();
    if !quiet {
        println!("=== {}", path.display());
    }
    let Ok(doc) = pdfium_engine::open(path, None) else {
        println!("  не открылся");
        return PageMetrics::default();
    };
    let total = doc.pages().len().max(0) as usize;
    let mut dump_out = String::new();
    for page in wanted_pages(spec, total, limit) {
        let Ok(sheet) = doc.pages().get((page - 1) as i32) else {
            continue;
        };
        let Ok(glyphs) = info::page_glyphs(&sheet) else {
            continue;
        };
        let upright = Direction::upright(info::page_rotation(&sheet));
        for group in groups_of(glyphs, upright) {
            // План считается так же, как в ядре: с таблицами.
            let split = info::columns_plan(&group.lines);
            let metrics = measure(&group.lines, &split);
            if !quiet {
                print_group(page, &group, &split, &metrics, info::tables_count(&group.lines));
            }
            total_metrics.add(&metrics);
            if dump.is_some() {
                dump_rows(&mut dump_out, page, &group);
            }
        }
        // Настоящий слой: то, что видит пользователь.
        let tables = table_regions(path, page);
        if let Ok(layer) = info::page_text_layer_of(&doc, page as u32) {
            let (wide, mixed) = measure_layer(&layer, &tables);
            total_metrics.wide_gap_lines += wide;
            total_metrics.table_mixed_lines += mixed;
            if !quiet {
                println!(
                    "    слой: строк {}, широких просветов {}, смешанных строк таблиц {}",
                    layer.lines.len(),
                    wide,
                    mixed
                );
            }
        }
        // Тот же слой с заливками из файла — путь просмотрщика.
        if let Ok(layer) = info::page_text_layer_from(
            &doc,
            page as u32,
            Some(info::ContentSource {
                path,
                password: None,
            }),
        ) {
            let (wide, mixed) = measure_layer(&layer, &tables);
            total_metrics.wide_gap_lines_fills += wide;
            total_metrics.table_mixed_lines_fills += mixed;
            if !quiet {
                println!(
                    "    слой с заливками: строк {}, широких просветов {}, смешанных строк таблиц {}",
                    layer.lines.len(),
                    wide,
                    mixed
                );
            }
        }
    }
    if !quiet {
        println!(
            "  ИТОГО: строк {}, слитых в полосе {}, слитых по контексту {}, разрывов {} (узких {}), широких просветов {}, смешанных строк таблиц {}",
            total_metrics.rows,
            total_metrics.merged_in_band,
            total_metrics.merged_context,
            total_metrics.breaks,
            total_metrics.narrow_breaks,
            total_metrics.wide_gap_lines,
            total_metrics.table_mixed_lines
        );
    }
    if let Some(target) = dump {
        if let Err(error) = std::fs::write(target, dump_out) {
            println!("  дамп не записан: {error}");
        }
    }
    total_metrics
}

/// Регионы-таблицы страницы по заливкам потока содержимого.
fn table_regions(path: &Path, page: usize) -> Vec<regions::Region> {
    let Ok(doc) = pdfdoc::load(path, None) else {
        return Vec::new();
    };
    let ids = pdfdoc::page_ids(&doc);
    let Some(id) = ids.get(page - 1).copied() else {
        return Vec::new();
    };
    regions::page_regions(&doc, id)
        .into_iter()
        .filter(|region| region.kind == regions::RegionKind::Table && region.cells.len() >= 4)
        .collect()
}

/// Один файл: метрики и дамп строк.
#[test]
#[ignore = "нужен файл; запускается вручную"]
fn file_report() {
    let Ok(path) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("Задайте MARINPDF_PROBE_PDF");
        return;
    };
    let spec = std::env::var("MARINPDF_PROBE_PAGES").ok();
    let limit = std::env::var("MARINPDF_PROBE_MAX_PAGES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(40);
    let dump = std::env::var("MARINPDF_PROBE_DUMP").ok().map(PathBuf::from);
    run_file(Path::new(&path), spec.as_deref(), limit, dump.as_deref(), false);
}

/// Папка с PDF: метрики по каждому файлу и общий итог.
#[test]
#[ignore = "нужна папка с PDF; запускается вручную"]
fn corpus_report() {
    let Ok(dir) = std::env::var("MARINPDF_CORPUS_DIR") else {
        println!("Задайте MARINPDF_CORPUS_DIR");
        return;
    };
    let limit = std::env::var("MARINPDF_PROBE_MAX_PAGES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(40);
    let dump_dir = std::env::var("MARINPDF_PROBE_DUMP_DIR").ok().map(PathBuf::from);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.extension()
                        .and_then(|ext| ext.to_str())
                        .map(|ext| ext.eq_ignore_ascii_case("pdf"))
                        .unwrap_or(false)
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut grand = PageMetrics::default();
    for file in &files {
        let dump = dump_dir.as_ref().map(|dir| {
            let stem = file.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            dir.join(format!("{stem}.txt"))
        });
        let metrics = run_file(file, None, limit, dump.as_deref(), false);
        grand.add(&metrics);
        println!(
            "ФАЙЛ {}: широких просветов {}, смешанных строк таблиц {}, слитых в полосе {}, по контексту {} (с заливками: просветов {}, смешанных {})",
            file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            metrics.wide_gap_lines,
            metrics.table_mixed_lines,
            metrics.merged_in_band,
            metrics.merged_context,
            metrics.wide_gap_lines_fills,
            metrics.table_mixed_lines_fills
        );
    }
    println!(
        "КОРПУС: файлов {}, строк {}, слитых в полосе {}, слитых по контексту {}, разрывов {} (узких {}), широких просветов {}, смешанных строк таблиц {}",
        files.len(),
        grand.rows,
        grand.merged_in_band,
        grand.merged_context,
        grand.breaks,
        grand.narrow_breaks,
        grand.wide_gap_lines,
        grand.table_mixed_lines
    );
    println!(
        "КОРПУС С ЗАЛИВКАМИ: широких просветов {}, смешанных строк таблиц {}",
        grand.wide_gap_lines_fills,
        grand.table_mixed_lines_fills
    );
}

/// Блоки перевода на странице: рамка, межколонники, выравнивание.
///
/// Это то, что видит переводчик: если рамка шире своей колонки, перевод
/// встанет поверх коридора.
#[test]
#[ignore = "нужен файл; запускается вручную"]
fn block_report() {
    let Ok(path) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("Задайте MARINPDF_PROBE_PDF");
        return;
    };
    let spec = std::env::var("MARINPDF_PROBE_PAGES").ok();
    let Ok(doc) = pdfium_engine::open(std::path::Path::new(&path), None) else {
        println!("не открылся");
        return;
    };
    let total = doc.pages().len().max(0) as usize;
    for number in wanted_pages(spec.as_deref(), total, 40) {
        let page = doc.pages().get((number - 1) as i32).expect("страница");
        let blocks =
            marinpdf_lib::ops::layout::extract_page(&page, number as u32).expect("блоки");
        println!("=== стр. {number}: блоков {}", blocks.len());
        for block in blocks.iter() {
            let column = match block.column {
                Some(limits) => format!("{:.1}..{:.1}", limits.min_x, limits.max_x),
                None => "нет".to_string(),
            };
            let text: String = block.plain().chars().take(38).collect();
            println!(
                "  рамка {:.1}..{:.1} колонка {column} выравнивание {:?} «{text}»",
                block.rect.x0,
                block.rect.x1,
                block.align
            );
        }
    }
}

/// Таблицы по сетке на странице: сколько найдено и какие ячейки.
///
/// Это то, что видит детектор: по числу ячеек судят, узнана ли таблица.
#[test]
#[ignore = "нужен файл; запускается вручную"]
fn table_report() {
    let Ok(path) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("Задайте MARINPDF_PROBE_PDF");
        return;
    };
    let spec = std::env::var("MARINPDF_PROBE_PAGES").ok();
    let Ok(doc) = pdfium_engine::open(std::path::Path::new(&path), None) else {
        println!("не открылся");
        return;
    };
    let total = doc.pages().len().max(0) as usize;
    for number in wanted_pages(spec.as_deref(), total, 40) {
        let page = doc.pages().get((number - 1) as i32).expect("страница");
        let Ok(glyphs) = info::page_glyphs(&page) else {
            continue;
        };
        let upright = Direction::upright(info::page_rotation(&page));
        for group in groups_of(glyphs, upright) {
            let rows: Vec<regions::BorderlessRow> = group
                .lines
                .iter()
                .map(|line| regions::BorderlessRow {
                    text: line.words.iter().map(|w| w.text.as_str()).collect(),
                    words: line
                        .words
                        .iter()
                        .map(|word| regions::BorderlessWord {
                            rect: word.rect,
                            size: word.font_size,
                            chars: word.text.chars().count(),
                        })
                        .collect(),
                })
                .collect();
            let tables = regions::grid_tables(&rows);
            println!("=== стр. {number}: таблиц {}", tables.len());
            for table in &tables {
                println!(
                    "  ячеек {}, рамка {:.1}..{:.1} y {:.1}..{:.1}",
                    table.cells.len(),
                    table.rect.x0,
                    table.rect.x1,
                    table.rect.y0,
                    table.rect.y1
                );
                for cell in &table.cells {
                    println!(
                        "    ячейка {:.1}..{:.1} y {:.1}..{:.1}",
                        cell.rect.x0, cell.rect.x1, cell.rect.y0, cell.rect.y1
                    );
                }
            }
        }
    }
}

/// Слой просмотрщика: заливки и регионы по исходному файлу.
///
/// Путь просмотрщика — тот, что идёт через `pdfpage://`: слой строится у
/// уже открытого движком документа, а заливки приходят из файла. Проба
/// показывает, сколько их и что с ними стало в порядке чтения.
#[test]
#[ignore = "нужен файл; запускается вручную"]
fn fills_report() {
    let Ok(path) = std::env::var("MARINPDF_PROBE_PDF") else {
        println!("Задайте MARINPDF_PROBE_PDF");
        return;
    };
    let spec = std::env::var("MARINPDF_PROBE_PAGES").ok();
    let limit = std::env::var("MARINPDF_PROBE_MAX_PAGES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(40);
    let file = Path::new(&path);
    let Ok(doc) = pdfium_engine::open(file, None) else {
        println!("не открылся");
        return;
    };
    let total = doc.pages().len().max(0) as usize;
    for page in wanted_pages(spec.as_deref(), total, limit) {
        let source = info::ContentSource {
            path: file,
            password: None,
        };
        let Ok(layer) = info::page_text_layer_from(&doc, page as u32, Some(source)) else {
            println!("стр. {page}: слой не собрался");
            continue;
        };
        let regions = table_regions(file, page);
        println!(
            "стр. {page}: строк {}, колонок {}, заливок {}, регионов-таблиц {}",
            layer.lines.len(),
            layer.columns.len(),
            layer.fills.len(),
            regions.len()
        );
        for fill in layer.fills.iter().take(6) {
            println!(
                "  заливка {:.1}..{:.1} y {:.1}..{:.1} цвет {:.2}/{:.2}/{:.2}",
                fill.left,
                fill.left + fill.width,
                fill.top,
                fill.top + fill.height,
                fill.color.r,
                fill.color.g,
                fill.color.b
            );
        }
    }
}
