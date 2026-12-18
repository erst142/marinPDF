//! Разведка таблицы с узким столбцом, где длинный текст лежит в ячейке и
//! перенесён на несколько строк.
//!
//! Четыре вида границ: без линий, линии-заливки, линии-штрихи по отрезкам,
//! линии-штрихи по прямоугольнику. Word рисует границы обводкой, и важно
//! знать, какие из них ядро видит.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test wrapped_table_probe -- --nocapture'

use std::path::PathBuf;

use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::{info, SourceRef};
use marinpdf_lib::{pdfium_engine, util};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("marinpdf-tests")
            .join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        Sandbox { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn source(path: &std::path::Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

/// Кегль таблицы.
const SIZE: f32 = 9.0;

/// Шаг строк внутри ячейки.
const LEAD: f32 = 9.0;

/// Вертикали таблицы: номер, длинный текст, авторы.
const VERTICALS: [f32; 4] = [60.0, 92.0, 160.0, 240.0];

/// Горизонтали таблицы: три строки.
const HORIZONTALS: [f32; 4] = [700.0, 600.0, 562.0, 524.0];

/// Длинный столбец: текст перенесён на десять строк.
const LONG: [&str; 10] = [
    "Algorithm", "diagnosis", "of", "non-alcoholic", "fatty", "liver", "disease", "with",
    "sarcopenia", "risk",
];

/// Короткий столбец: авторы, тоже перенесены.
const AUTHORS: [&str; 4] = ["Myazin R.G.", "Statsenko M.E.", "Ustinova M.N.", "Razvaleva O.V."];

/// Вид границ таблицы.
#[derive(Clone, Copy, PartialEq)]
enum Border {
    /// Без границ.
    None,
    /// Линии-заливки: тонкий прямоугольник.
    Filled,
    /// Линии-штрихи по отрезкам.
    StrokeSegments,
    /// Линия-штрих по прямоугольнику ячейки.
    StrokeRects,
}

/// Текст ячейки в содержимое страницы.
fn text_at(x: f32, y: f32, text: &str) -> String {
    format!("BT /F1 {SIZE} Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n")
}

/// Текст таблицы: три строки, у первой длинная перенесённая ячейка.
fn table_text() -> String {
    let mut content = String::new();
    // Первая строка.
    content.push_str(&text_at(64.0, 688.0, "1."));
    for (index, word) in LONG.iter().enumerate() {
        content.push_str(&text_at(100.0, 688.0 - index as f32 * LEAD, word));
    }
    for (index, name) in AUTHORS.iter().enumerate() {
        content.push_str(&text_at(164.0, 688.0 - index as f32 * LEAD, name));
    }
    // Вторая и третья строки.
    for (row, base) in [(2usize, 587.0f32), (3usize, 549.0)] {
        content.push_str(&text_at(64.0, base, &format!("{row}.")));
        for (index, word) in ["Algorithm", "diagnosis", "of"].iter().enumerate() {
            content.push_str(&text_at(100.0, base - index as f32 * LEAD, word));
        }
        for (index, name) in AUTHORS.iter().take(2).enumerate() {
            content.push_str(&text_at(164.0, base - index as f32 * LEAD, name));
        }
    }
    content
}

/// Границы таблицы выбранным видом.
fn table_borders(border: Border) -> String {
    let mut content = String::new();
    match border {
        Border::None => {}
        Border::Filled => {
            for x in VERTICALS {
                content.push_str(&format!(
                    "{} {} 0.5 {} re f\n",
                    x - 0.25,
                    HORIZONTALS[HORIZONTALS.len() - 1] + 0.25,
                    HORIZONTALS[0] - HORIZONTALS[HORIZONTALS.len() - 1] - 0.25
                ));
            }
            for y in HORIZONTALS {
                content.push_str(&format!(
                    "{} {} 180.5 0.5 re f\n",
                    VERTICALS[0] - 0.25,
                    y - 0.25
                ));
            }
        }
        Border::StrokeSegments => {
            content.push_str("q 0.8 0 0 RG 0.5 w\n");
            for x in VERTICALS {
                content.push_str(&format!(
                    "{} {} m {} {} l S\n",
                    x, HORIZONTALS[HORIZONTALS.len() - 1], x, HORIZONTALS[0]
                ));
            }
            for y in HORIZONTALS {
                content.push_str(&format!(
                    "{} {} m {} {} l S\n",
                    VERTICALS[0], y, VERTICALS[VERTICALS.len() - 1], y
                ));
            }
            content.push_str("Q\n");
        }
        Border::StrokeRects => {
            content.push_str("q 0.8 0 0 RG 0.5 w\n");
            for row in 0..HORIZONTALS.len() - 1 {
                let bottom = HORIZONTALS[HORIZONTALS.len() - 1 - row];
                let top = HORIZONTALS[HORIZONTALS.len() - 2 - row];
                for column in 0..VERTICALS.len() - 1 {
                    let x = VERTICALS[column];
                    let right = VERTICALS[column + 1];
                    content.push_str(&format!(
                        "{} {} {} {} re S\n",
                        x,
                        bottom,
                        right - x,
                        top - bottom
                    ));
                }
            }
            content.push_str("Q\n");
        }
    }
    content
}

/// Страница с таблицей выбранного вида границ.
fn table_pdf(sandbox: &Sandbox, border: Border, name: &str) -> PathBuf {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.new_object_id();
    let content_id = doc.new_object_id();
    let font_id = doc.new_object_id();

    doc.objects.insert(
        font_id,
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        }
        .into(),
    );

    let mut content = table_borders(border);
    content.push_str(&table_text());

    doc.objects.insert(
        content_id,
        Object::Stream(Stream::new(dictionary! {}, content.into_bytes())),
    );
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => Object::Integer(1),
        }
        .into(),
    );
    doc.objects.insert(
        page_id,
        dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ],
            "Resources" => dictionary! {
                "Font" => dictionary! {
                    "F1" => font_id,
                },
            },
            "Contents" => content_id,
        }
        .into(),
    );
    let catalog_id = doc.new_object_id();
    doc.objects.insert(
        catalog_id,
        dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        }
        .into(),
    );
    doc.trailer.set("Root", catalog_id);
    let output = sandbox.path(name);
    doc.save(&output).expect("сохранить страницу с таблицей");
    output
}

/// Глифы страницы в координатах страницы: ими заполняются ячейки сетки.
fn glyphs_of(pdf: &PathBuf, page: u32) -> Vec<marinpdf_lib::ops::info::Glyph> {
    let document = pdfium_engine::open(pdf, None).expect("PDFium открывает страницу");
    let page_ref = document.pages().get((page - 1) as i32).expect("страница");
    info::page_glyphs(&page_ref).expect("глифы страницы")
}

/// Отчёт по странице: слой страницы и рамки редактора.
fn report(pdf: &PathBuf, page: u32) {
    let document = pdfium_engine::open(pdf, None).expect("PDFium открывает страницу");
    let layer = info::page_text_layer_of(&document, page).expect("слой страницы");
    println!("=== слой: {} строк", layer.lines.len());
    for line in &layer.lines {
        println!(
            "  x {:.1}..{:.1}  {:?}",
            line.left,
            line.left + line.width,
            line.text
        );
    }

    // Нарисованные линии и заливки: по ним видно, что таблица нарисована
    // линиями и почему сетка ячеек не собралась.
    if let Ok(doc) = lopdf::Document::load(pdf) {
        if let Some(page_id) = doc.get_pages().get(&page).copied() {
            let painted = marinpdf_lib::ops::regions::page_painted(&doc, page_id);
            println!(
                "=== линеек: {}, заливок: {}",
                painted.rulings.len(),
                painted.fills.len()
            );
            let mut rulings = painted.rulings.clone();
            rulings.sort_by(|a, b| a.y0.total_cmp(&b.y0).then(a.x0.total_cmp(&b.x0)));
            for rect in rulings.iter() {
                println!(
                    "  x {:.1}..{:.1} y {:.1}..{:.1}",
                    rect.x0, rect.x1, rect.y0, rect.y1
                );
            }
        }
    }
    // Поток страницы: по нему видно, чем нарисованы границы.
    if let Ok(doc) = lopdf::Document::load(pdf) {
        if let Some(page_id) = doc.get_pages().get(&page).copied() {
            if let Ok(raw) = marinpdf_lib::editor::content::read_raw(&doc, page_id) {
                let dump = std::env::temp_dir().join(format!("marinpdf-page-{page}.txt"));
                let text: String = raw
                    .bytes
                    .iter()
                    .map(|&byte| {
                        if byte.is_ascii_graphic() || byte == b' ' || byte == b'\n' {
                            byte as char
                        } else {
                            '.'
                        }
                    })
                    .collect();
                let _ = std::fs::write(&dump, text);
                println!("  поток: {} байт -> {}", raw.bytes.len(), dump.display());
            }
        }
    }
    // Сетка ячеек по нарисованным линиям: что из них собралось.
    if let Ok(doc) = lopdf::Document::load(pdf) {
        if let Some(page_id) = doc.get_pages().get(&page).copied() {
            if let Ok(dictionary) = doc.get_dictionary(page_id) {
                if let Ok(media) = dictionary.get(b"MediaBox") {
                    println!("  MediaBox: {:?}", media);
                }
            }
            let painted = marinpdf_lib::ops::regions::page_painted(&doc, page_id);
            let glyphs = glyphs_of(pdf, page);
            let words: Vec<marinpdf_lib::pdfdoc::Rect> =
                glyphs.iter().map(|glyph| glyph.rect).collect();
            for region in marinpdf_lib::ops::regions::ruled_regions(&painted.rulings, &words) {
                println!(
                    "  регион x {:.1}..{:.1} y {:.1}..{:.1} ячеек {}",
                    region.rect.x0,
                    region.rect.x1,
                    region.rect.y0,
                    region.rect.y1,
                    region.cells.len()
                );
                for cell in region.cells.iter() {
                    println!(
                        "    ячейка x {:.1}..{:.1} y {:.1}..{:.1}",
                        cell.rect.x0, cell.rect.x1, cell.rect.y0, cell.rect.y1
                    );
                }
            }
        }
    }
    let frames = lines::list_frames(&source(pdf), page).expect("рамки страницы");
    println!("=== рамок: {}", frames.frames.len());
    for frame in &frames.frames {
        println!(
            "  {:?} x {:.1}..{:.1} y {:.1}..{:.1}  {:?}",
            frame.kind,
            frame.bbox.left,
            frame.bbox.left + frame.bbox.width,
            frame.bbox.top,
            frame.bbox.top + frame.bbox.height,
            frame.text
        );
    }
}

#[test]
fn wrapped_table_report() {
    // Настоящий файл: путь и номер страницы — в переменных окружения.
    if let Ok(path) = std::env::var("MARINPDF_PROBE_PDF") {
        let page = std::env::var("MARINPDF_PROBE_PAGE")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(1);
        println!("\n######## реальный файл: {} (стр. {}) ########", path, page);
        report(&PathBuf::from(path), page);
        return;
    }
    let sandbox = Sandbox::new("wrapped-table");
    for (border, name, title) in [
        (Border::None, "borderless.pdf", "без границ"),
        (Border::Filled, "filled.pdf", "линии-заливки"),
        (Border::StrokeSegments, "segments.pdf", "линии-штрихи по отрезкам"),
        (Border::StrokeRects, "rects.pdf", "линии-штрихи по прямоугольникам"),
    ] {
        println!("\n######## {title} ########");
        let pdf = table_pdf(&sandbox, border, name);
        report(&pdf, 1);
    }
}

/// Итог проверки страницы.
struct PageCheck {
    tables: usize,
    cells: usize,
    cell_frames: usize,
    leak: usize,
    wide: usize,
}

/// Прямоугольник страницы → прямоугольник на экране.
fn to_box(
    rect: marinpdf_lib::pdfdoc::Rect,
    display: &info::PageDisplay,
) -> (f32, f32, f32, f32) {
    let (ax, ay) = display.to_display(rect.x0, rect.y1);
    let (bx, by) = display.to_display(rect.x1, rect.y0);
    (ax.min(bx), ay.min(by), (bx - ax).abs(), (by - ay).abs())
}

/// Проверка страницы: что видно по линиям и что получилось в рамках редактора.
///
/// Текст внутри таблицы должен попасть в ячейку: иначе рамка редактора
/// накрывает несколько столбцов сразу — это и есть жалоба.
/// Проверка страницы: что видно по линиям и что получилось в рамках редактора.
///
/// Текст внутри таблицы должен попасть в ячейку: иначе рамка редактора
/// накрывает несколько столбцов сразу — это и есть жалоба.
fn check_page(pdf: &PathBuf, page: u32) -> Option<PageCheck> {
    let document = pdfium_engine::open(pdf, None).ok()?;
    let page_ref = document.pages().get((page - 1) as i32).ok()?;
    let display = info::PageDisplay::of(&page_ref);
    let doc = lopdf::Document::load(pdf).ok()?;
    let page_id = doc.get_pages().get(&page).copied()?;
    let painted = marinpdf_lib::ops::regions::page_painted(&doc, page_id);
    let glyphs = info::page_glyphs(&page_ref).ok()?;
    let words: Vec<marinpdf_lib::pdfdoc::Rect> =
        glyphs.iter().map(|glyph| glyph.rect).collect();
    let regions = marinpdf_lib::ops::regions::ruled_regions(&painted.rulings, &words);
    let tables: Vec<(f32, f32, f32, f32)> = regions
        .iter()
        .map(|region| to_box(region.rect, &display))
        .collect();
    let cells: Vec<(f32, f32, f32, f32)> = regions
        .iter()
        .flat_map(|region| region.cells.iter().map(|cell| to_box(cell.rect, &display)))
        .collect();
    let frames = lines::list_frames(&source(pdf), page).ok()?;
    let mut check = PageCheck {
        tables: tables.len(),
        cells: cells.len(),
        cell_frames: 0,
        leak: 0,
        wide: 0,
    };
    for frame in frames.frames.iter() {
        let cx = frame.bbox.left + frame.bbox.width / 2.0;
        let cy = frame.bbox.top + frame.bbox.height / 2.0;
        let inside = tables.iter().any(|table| {
            cx >= table.0
                && cx <= table.0 + table.2
                && cy >= table.1
                && cy <= table.1 + table.3
        });
        if !inside {
            continue;
        }
        if frame.kind == marinpdf_lib::ops::layout::FrameKind::TableCell {
            check.cell_frames += 1;
            continue;
        }
        // Текст внутри таблицы, но вне её ячеек: ячейка не собралась.
        let in_cell = cells.iter().any(|cell| {
            cx >= cell.0
                && cx <= cell.0 + cell.2
                && cy >= cell.1
                && cy <= cell.1 + cell.3
        });
        if !in_cell {
            check.leak += 1;
        }
        // Рамка, накрывшая несколько ячеек: это жалоба пользователя.
        let touched = cells
            .iter()
            .filter(|cell| {
                frame.bbox.left < cell.0 + cell.2 - 1.0
                    && cell.0 < frame.bbox.left + frame.bbox.width - 1.0
                    && frame.bbox.top < cell.1 + cell.3 - 1.0
                    && cell.1 < frame.bbox.top + frame.bbox.height - 1.0
            })
            .count();
        if touched > 1 {
            check.wide += 1;
            if check.wide <= 3 {
                println!(
                    "    широкая {:?} x {:.1}..{:.1} y {:.1}..{:.1} ячеек {} {:?}",
                    frame.kind,
                    frame.bbox.left,
                    frame.bbox.left + frame.bbox.width,
                    frame.bbox.top,
                    frame.bbox.top + frame.bbox.height,
                    touched,
                    frame.text.chars().take(40).collect::<String>()
                );
            }
        }
    }
    Some(check)
}

/// Проверка папки с документами: где таблица нарисована, а рамки не собрались.
#[test]
fn table_check() {
    let Ok(dir) = std::env::var("MARINPDF_CHECK_DIR") else {
        println!("MARINPDF_CHECK_DIR не задан — проверка пропущена");
        return;
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("папка с файлами")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .map(|ext| ext.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    let mut pages = 0usize;
    let mut leak = 0usize;
    let mut wide = 0usize;
    for file in files {
        let Ok(document) = pdfium_engine::open(&file, None) else {
            println!("{}: не открылся", file.display());
            continue;
        };
        let count = document.pages().len() as u32;
        for page in 1..=count {
            let Some(check) = check_page(&file, page) else {
                continue;
            };
            if check.tables == 0 && check.leak == 0 {
                continue;
            }
            println!(
                "{} | стр {} | таблиц {} | ячеек {} | рамок-ячеек {} | утекло {} | широких {}",
                file.file_name().unwrap_or_default().to_string_lossy(),
                page,
                check.tables,
                check.cells,
                check.cell_frames,
                check.leak,
                check.wide
            );
            pages += 1;
            leak += check.leak;
            wide += check.wide;
        }
    }
    println!(
        "ИТОГО: страниц с таблицами {} | утекло {} | широких рамок {}",
        pages, leak, wide
    );
}
