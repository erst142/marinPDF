//! Разведка колонок на реальном файле: находит страницы с двумя колонками и
//! печатает их строки.
//!
//! Проверочный инструмент для разбора вёрстки: файла с колонками в
//! репозитории нет, а журнальная вёрстка — лучший проверочный материал.
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test columns_probe -- --nocapture --ignored`

use std::path::PathBuf;

use marinpdf_lib::ops::columns;
use marinpdf_lib::ops::info;
use marinpdf_lib::pdfium_engine;

/// Куда искать файл с колонками. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_COLUMNS_PDF") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate = PathBuf::from(r"E:\corpus\articles (1).pdf");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Страница с двумя колонками: на ней есть строки, слипшиеся из двух
/// половинок, — их рамка шире половины полосы набора.
fn looks_two_column(lines: &[info::TextLine], page_width: f32) -> bool {
    let wide = lines
        .iter()
        .filter(|line| line.rect.width() > page_width * 0.62)
        .count();
    let narrow = lines
        .iter()
        .filter(|line| line.rect.width() < page_width * 0.42)
        .count();
    wide >= 4 && narrow >= 8
}

/// Склеивает обратно строки, оказавшиеся на одной базовой линии.
///
/// После разрыва по колонкам левая и правая половины одной строки стоят на
/// одной высоте, но идут отдельно. Склеив их обратно, получаем строку в том
/// виде, в каком её увидел бы человек без разрыва.
fn merged_rows(lines: &[info::TextLine]) -> Vec<Vec<columns::Item>> {
    let mut rows: Vec<Vec<info::Word>> = Vec::new();
    let mut heights: Vec<f32> = Vec::new();
    for line in lines {
        let center = (line.rect.y0 + line.rect.y1) / 2.0;
        match heights.iter().position(|h| (h - center).abs() <= 4.0) {
            Some(index) => {
                rows[index].extend(line.words.iter().cloned());
                heights[index] = center;
            }
            None => {
                heights.push(center);
                rows.push(line.words.clone());
            }
        }
    }
    rows.into_iter()
        .map(|words| {
            let mut words = words;
            words.sort_by(|a, b| a.rect.x0.partial_cmp(&b.rect.x0).unwrap());
            words
                .iter()
                .map(|word| columns::Item::new(word.rect, word.font_size))
                .collect()
        })
        .collect()
}

/// Сырые строки страницы — те, что видит `split_columns`, до разрыва.
///
/// Тип страницы в `pdfium_engine` приватный, поэтому функция принимает
/// готовые глифы, а не страницу.
fn raw_rows(glyphs: &[info::Glyph]) -> Vec<Vec<columns::Item>> {
    info::group_lines(info::group_words(glyphs))
        .into_iter()
        .map(|line| {
            line.words
                .iter()
                .map(|word| columns::Item::new(word.rect, word.font_size))
                .collect()
        })
        .collect()
}

/// Что нашлось межколонником и какие строки по нему разорвались.
#[test]
#[ignore = "нужен файл с колонками; запускается вручную"]
fn gutter_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_COLUMNS_PDF");
        return;
    };
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let total = doc.pages().len();
    println!("Файл: {}", path.display());
    println!("Страниц: {total}");

    let mut with_columns = 0;
    for index in 0..total {
        let page = doc.pages().get(index as i32).expect("страница");
        let glyphs = info::page_glyphs(&page).expect("глифы");
        let rows = raw_rows(&glyphs);
        let plan = columns::plan(&rows);
        if plan.count > 1 {
            with_columns += 1;
            if with_columns <= 200 {
                let bands: Vec<String> = plan
                    .bands
                    .iter()
                    .map(|band| {
                        let gutters: Vec<String> = band
                            .gutters
                            .iter()
                            .map(|g| {
                                format!(
                                    "{:.1}..{:.1} → {} (заполнение {:.2}/{:.2})",
                                    g.x0, g.x1, g.merged, g.fill_left, g.fill_right
                                )
                            })
                            .collect();
                        format!("{{{} → {}}}", gutters.join(", "), band.rows.len())
                    })
                    .collect();
                println!(
                    "страница {}: колонок {}, полосы {:?}",
                    index + 1,
                    plan.count,
                    bands
                );
            }
        }
    }
    println!("Страниц, разобранных на колонки: {with_columns} из {total}");
}

/// Подробный разбор одной страницы: промежутки, полосы и разрыв строк.
#[test]
#[ignore = "нужен файл с колонками; запускается вручную"]
fn columns_probe() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_COLUMNS_PDF");
        return;
    };
    println!("Файл: {}", path.display());

    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let total = doc.pages().len();
    println!("Страниц: {total}");

    let mut found: Vec<(u32, usize, f32)> = Vec::new();
    for index in 0..total {
        let page = doc.pages().get(index as i32).expect("страница");
        let lines = info::page_text_lines(&page).expect("строки");
        let width = page.width().value;
        if looks_two_column(&lines, width) {
            found.push(((index + 1) as u32, lines.len(), width));
        }
    }
    println!("Страниц с признаком двух колонок: {}", found.len());
    for (number, count, width) in found.iter().take(20) {
        println!("  страница {number}: строк {count}, ширина {width:.1}");
    }

    // Страница для подробного разбора.
    let Some(first) = std::env::var("MARINPDF_COLUMNS_PAGE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .or_else(|| found.first().map(|(number, _, _)| *number))
    else {
        println!("Двухколоночных страниц не найдено");
        return;
    };
    let page = doc.pages().get((first - 1) as i32).expect("страница");
    println!("\n=== Страница {first} ===");

    let glyphs = info::page_glyphs(&page).expect("глифы");
    let rows = raw_rows(&glyphs);
    println!("Сырых строк (до разрыва): {}", rows.len());

    // Промежутки внутри строк: видно, чем межколонник отличается от
    // обычного пробела.
    println!("\n=== Широкие промежутки первых строк ===");
    for (index, row) in rows.iter().take(6).enumerate() {
        let mut gaps: Vec<(f32, f32)> = row
            .windows(2)
            .map(|pair| (pair[0].rect.x1, pair[1].rect.x0))
            .filter(|(from, to)| to - from > 4.0)
            .collect();
        gaps.sort_by(|a, b| (b.1 - b.0).partial_cmp(&(a.1 - a.0)).unwrap());
        let text: String = row.iter().take(6).map(|item| item.rect.x0.to_string()).collect();
        let _ = text;
        let widths: Vec<String> = gaps
            .iter()
            .take(6)
            .map(|(from, to)| format!("{from:.0}..{to:.0} ({:.0})", to - from))
            .collect();
        println!("  строка {index}: {}", widths.join(", "));
    }

    let split = columns::plan(&rows);
    println!("\n=== Полосы страницы: {} ===", split.bands.len());
    for (index, band) in split.bands.iter().enumerate() {
        let gutters: Vec<String> = band
            .gutters
            .iter()
            .map(|g| {
                format!(
                    "{:.1}..{:.1} (разорвано {}, слева {}, справа {})",
                    g.x0, g.x1, g.merged, g.left, g.right
                )
            })
            .collect();
        println!(
            "  полоса {index}: строк {}, колонок {} → {:?}",
            band.rows.len(),
            band.gutters.len() + 1,
            gutters
        );
    }

    let broken = split.breaks.iter().filter(|b| !b.is_empty()).count();
    println!("Строк, разорванных по колонкам: {broken}");

    // Как строки встали после разрыва: читаются ли они по колонкам.
    let lines = info::page_text_lines(&page).expect("строки");
    println!("\n=== Строки после разрыва (первые 12) ===");
    for line in lines.iter().take(12) {
        let text = line.text().chars().take(40).collect::<String>();
        println!(
            "  x0={:7.1} x1={:7.1} w={:6.1} | {}",
            line.rect.x0,
            line.rect.x1,
            line.rect.width(),
            text
        );
    }
}

/// Рамки колонок, которые уходят на фронтенд: что именно видит просмотрщик.
#[test]
#[ignore = "нужен файл с колонками; запускается вручную"]
fn layer_columns_report() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_COLUMNS_PDF");
        return;
    };
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let page_number = std::env::var("MARINPDF_COLUMNS_PAGE")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1);
    let layer = info::page_text_layer_of(&doc, page_number).expect("слой");
    println!(
        "Страница {page_number}: {}×{} pt, строк {}, колонок {}",
        layer.width_pt,
        layer.height_pt,
        layer.lines.len(),
        layer.columns.len()
    );
    for (index, column) in layer.columns.iter().enumerate() {
        println!(
            "  колонка {index}: x {:.1}..{:.1} (ширина {:.1}), y {:.1}..{:.1}",
            column.left,
            column.left + column.width,
            column.width,
            column.top,
            column.top + column.height
        );
    }
}

/// Сколько стоит открытие документа рядом с отрисовкой страницы.
///
/// Открыть PDF заново на каждую картинку — заметная часть времени. Меряем,
/// чтобы решить, стоит ли держать документ открытым между страницами.
#[test]
#[ignore = "нужен файл с колонками; запускается вручную"]
fn open_versus_render() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_COLUMNS_PDF");
        return;
    };
    let rounds = 10;

    // Открытие — сколько стоит разобрать файл.
    let start = std::time::Instant::now();
    for _ in 0..rounds {
        let doc = pdfium_engine::open(&path, None).expect("открыть документ");
        std::hint::black_box(doc.pages().len());
    }
    let open = start.elapsed() / rounds;

    // Отрисовка — на уже открытом документе: столько и займёт каждая
    // картинка, если документ держать открытым.
    let doc = pdfium_engine::open(&path, None).expect("открыть документ");
    let start = std::time::Instant::now();
    for index in 0..rounds {
        let page = doc.pages().get(index as i32).expect("страница");
        let image = marinpdf_lib::ops::info::render_page_image(&page, 150).expect("растр");
        std::hint::black_box(image);
    }
    let render = start.elapsed() / rounds;

    println!(
        "открытие: {open:?} на документ, отрисовка: {render:?} на страницу — открытие {:.0}% от страницы",
        100.0 * open.as_secs_f64() / (open + render).as_secs_f64().max(0.0001)
    );
}
