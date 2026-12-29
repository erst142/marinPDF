//! Сквозные сценарии абзацных рамок: разметка страницы нейросетью, список
//! рамок и запись правки с перечитыванием результата **другим движком** —
//! PDFium, а не `lopdf`, которым файл записан.
//!
//! Отдельный файл, а не `editor.rs`: рамки появились позже остальных сценариев
//! редактора, и их проверка не должна зависеть от чужих фикстур.

use std::path::{Path, PathBuf};

use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::{convert_to, info, layout_ai, typeset, SourceRef};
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

/// Текст без пробелов и переводов строк: вёрстка рамки переносит слова по
/// строкам, а PDFium читает их именно построчно.
fn squeeze(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn source(path: &Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

fn text_pdf(sandbox: &Sandbox, text: &str) -> PathBuf {
    let output = sandbox.path("text.pdf");
    convert_to::text_to_pdf(text, &Default::default(), &output).expect("собрать текстовый PDF");
    output
}

fn page_text(path: &Path, page: u16) -> String {
    let document = pdfium_engine::open(path, None).expect("PDFium открывает результат");
    document
        .pages()
        .get(page as i32)
        .expect("страница")
        .text()
        .expect("текстовый слой")
        .chars()
        .iter()
        .filter_map(|c| c.unicode_char())
        .collect::<String>()
}

/// Строки страницы по знакам PDFium: текст строки, левый край её первого
/// знака и высота строки.
///
/// Знаки идут в порядке чтения, а строки различаются по высоте: знаки одной
/// строки стоят на одной базовой линии.
fn lines_by_glyphs(path: &Path) -> Vec<(String, f32, f32)> {
    let document = pdfium_engine::open(path, None).expect("PDFium открывает результат");
    let page = document.pages().get(0).expect("страница");
    let glyphs = info::page_glyphs(&page).expect("знаки страницы");
    let mut rows: Vec<(String, f32, f32)> = Vec::new();
    for glyph in glyphs {
        if glyph.ch.is_whitespace() {
            continue;
        }
        match rows.last_mut() {
            Some(row) if (row.2 - glyph.rect.y0).abs() < 2.0 => row.0.push(glyph.ch),
            _ => rows.push((glyph.ch.to_string(), glyph.rect.x0, glyph.rect.y0)),
        }
    }
    rows.into_iter().map(|(text, left, y)| (text, left, y)).collect()
}

/// PDF с одной страницей и заданным содержимым.
///
/// Собираем вручную: в тесте нужна ровно та графика, которую мы хотим, а
/// собрать её через ядро нечем — ядро пишет текст, а не линейки таблицы.
fn raw_page_pdf(sandbox: &Sandbox, content: &str) -> PathBuf {
    let objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
    ];
    let mut body = String::from("%PDF-1.4\n");
    let mut offsets: Vec<usize> = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(body.len());
        body.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, object));
    }
    let xref = body.len();
    body.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in &offsets {
        body.push_str(&format!("{:010} 00000 n \n", offset));
    }
    body.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        xref
    ));
    let path = sandbox.path("paragraph.pdf");
    std::fs::write(&path, body).expect("записать PDF");
    path
}

/// Абзац с красной строкой: первая строка на 48 пунктов правее остальных.
///
/// Вторая строка — самая длинная: рамка абзаца идёт по её правому краю, и
/// места под первую строку с отступом хватает.
fn indented_paragraph_pdf(sandbox: &Sandbox) -> PathBuf {
    let content = concat!(
        "BT /F1 10 Tf 1 0 0 1 120 700 Tm [(First)-250(line)] TJ ",
        "1 0 0 1 72 688 Tm [(Second)-250(line)-250(of)-250(the)-250(paragraph)-250(is)-250(much)-250(longer)] TJ ",
        "1 0 0 1 72 676 Tm [(Third)-250(line)-250(of)-250(the)-250(paragraph)-250(goes)-250(on)] TJ ",
        "1 0 0 1 72 664 Tm [(Fourth)-250(line)] TJ ET"
    );
    raw_page_pdf(sandbox, content)
}

/// Два абзаца с пустой строкой между ними: рамки обязаны получиться разными.
const SAMPLE: &str = "Первая строка первого абзаца документа.\n\
                      Вторая строка первого абзаца документа.\n\
                      \n\
                      Третья строка второго абзаца документа.\n\
                      Четвёртая строка второго абзаца документа.";

// ---------------------------------------------------------------------------
// Таблица без рамок
// ---------------------------------------------------------------------------

/// Кегль таблицы: как в отчёте, где дефект и был виден.
const TABLE_SIZE: f32 = 9.48;

/// Левая граница каждого столбца таблицы. Столбцы выровнены по левому краю —
/// иначе это не таблица, а набор строк.
const TABLE_COLUMNS: [f32; 4] = [60.0, 100.0, 320.0, 380.0];

/// Строки таблицы: номер, длинный текст, доля, индекс.
///
/// Во втором столбце больше четырёх слов: ячейкой считается только короткий
/// текст, и такой столбец ячейкой не становится вовсе.
const TABLE_ROWS: [[&str; 4]; 3] = [
    ["1", "Handbook of the general practice", "0,058", "VAK, RINC"],
    ["2", "Papers of the medical forum", "0,041", "VAK, RINC"],
    ["3", "Bulletin of the regional medicine", "0,033", "Scopus"],
];

/// Страница с таблицей без рамок: слева номер, посреди длинный текст, справа
/// два узких столбца.
fn borderless_table_pdf(sandbox: &Sandbox) -> PathBuf {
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

    let mut content = String::new();
    for (index, row) in TABLE_ROWS.iter().enumerate() {
        let y = 500.0 - index as f32 * 24.0;
        for (column, x) in TABLE_COLUMNS.iter().enumerate() {
            content.push_str(&format!(
                "BT /F1 {} Tf {} {} Td ({}) Tj ET\n",
                TABLE_SIZE, x, y, row[column]
            ));
        }
    }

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
                Object::Integer(842),
                Object::Integer(595),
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
    let output = sandbox.path("table.pdf");
    doc.save(&output).expect("сохранить страницу с таблицей");
    output
}

/// Длинный столбец таблицы без рамок остаётся своим текстом.
///
/// Столбец, в котором больше четырёх слов, ячейкой не считается: короткий
/// текст — это ячейка. Раньше слова такого столбца добирались до соседней
/// ячейки — она получала текст двух столбцов сразу, и рамка редактора ложилась
/// поверх соседних ячеек: текст съезжал.
#[test]
fn a_long_column_of_a_borderless_table_stays_in_its_place() {
    let sandbox = Sandbox::new("frames-table");
    let pdf = borderless_table_pdf(&sandbox);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    for frame in &frames.frames {
        println!(
            "рамка {} {:?} bbox=({:.1}, {:.1}, {:.1} × {:.1}) text={:?}",
            frame.id,
            frame.kind,
            frame.bbox.left,
            frame.bbox.top,
            frame.bbox.width,
            frame.bbox.height,
            frame.text
        );
    }
    assert!(!frames.frames.is_empty(), "рамок на странице нет");

    // Текст рамки — это текст одной ячейки: своего столбца и своей строки.
    // Текст, собранный из двух столбцов, в рамку не попадает никогда.
    let expected: Vec<String> = TABLE_ROWS
        .iter()
        .flat_map(|row| row.iter().map(|text| squeeze(text)))
        .collect();
    for frame in &frames.frames {
        let text = squeeze(&frame.text);
        if text.is_empty() {
            continue;
        }
        assert!(
            expected.contains(&text),
            "рамка собрала текст разных столбцов: {:?}",
            frame.text
        );
    }

    // И весь текст таблицы на месте: ни одна ячейка не потерялась.
    for text in &expected {
        assert!(
            frames
                .frames
                .iter()
                .any(|frame| squeeze(&frame.text) == *text),
            "текст «{text}» не найден среди рамок"
        );
    }
}

// ---------------------------------------------------------------------------
// Таблица, нарисованная линиями
// ---------------------------------------------------------------------------

/// Сетка таблицы: вертикали и горизонтали в пунктах страницы.
const RULED_VERTICALS: [f32; 4] = [60.0, 200.0, 320.0, 440.0];
const RULED_HORIZONTALS: [f32; 4] = [500.0, 460.0, 420.0, 380.0];

/// Ячейки таблицы: две строки текста в каждой.
///
/// Строк у таблицы три: коридор между столбцами подтверждается тремя
/// строками (MIN_SUPPORT в ops::columns), и на двух строках текст соседних
/// ячеек слился бы в одну строку текстового слоя.
const RULED_CELLS: [[&str; 2]; 9] = [
    ["First", "text"],
    ["Second", "text"],
    ["Third", "text"],
    ["Fourth", "text"],
    ["Fifth", "text"],
    ["Sixth", "text"],
    ["Seventh", "text"],
    ["Eighth", "text"],
    ["Ninth", "text"],
];

/// Страница с таблицей, нарисованной линиями: границы — тонкие полосы, а не
/// заливки.
///
/// `gap` — зазор, с которым боковые линии не достают до горизонталей: так
/// границу ячейки рисуют, и линии таблицы не достают друг до друга.
fn ruled_table_pdf(sandbox: &Sandbox, gap: f32) -> PathBuf {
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

    let mut content = String::new();
    // Вертикали и горизонтали — заливки в полпункта: так границу рисует
    // настоящий редактор, и заливок-подложек у таблицы нет вовсе.
    //
    // Боковые линии идут по строкам и не достают до горизонталей на зазор:
    // так границу ячейки рисуют, и линии таблицы не достают друг до друга.
    for row in 0..RULED_HORIZONTALS.len() - 1 {
        let bottom = RULED_HORIZONTALS[RULED_HORIZONTALS.len() - 1 - row];
        let top = RULED_HORIZONTALS[RULED_HORIZONTALS.len() - 2 - row];
        for x in RULED_VERTICALS {
            content.push_str(&format!(
                "{} {} 0.5 {} re f\n",
                x - 0.25,
                bottom + 0.25,
                top - gap - bottom - 0.25
            ));
        }
    }
    for y in RULED_HORIZONTALS {
        content.push_str(&format!(
            "{} {} 380 0.5 re f\n",
            RULED_VERTICALS[0] - 0.25,
            y - 0.25
        ));
    }
    // Текст: по две строки в каждой ячейке.
    for (index, cell) in RULED_CELLS.iter().enumerate() {
        let column = index % 3;
        let row = index / 3;
        let x = RULED_VERTICALS[column] + 10.0;
        let y = RULED_HORIZONTALS[row] - 8.0;
        content.push_str(&format!(
            "BT /F1 {TABLE_SIZE} Tf {x} {y} Td ({}) Tj ET\n",
            cell[0]
        ));
        content.push_str(&format!(
            "BT /F1 {TABLE_SIZE} Tf {x} {} Td ({}) Tj ET\n",
            y - 12.0,
            cell[1]
        ));
    }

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
                Object::Integer(842),
                Object::Integer(595),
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
    let output = sandbox.path("ruled.pdf");
    doc.save(&output).expect("сохранить страницу с таблицей на линиях");
    output
}

/// Таблица, нарисованная линиями, читается ячейками, а не строками.
///
/// Границы такой таблицы — тонкие полосы, а не заливки: по заливкам её не
/// видно вовсе, строки её ячеек склеивались в абзацы по колонке страницы, и
/// каждая строка ячейки становилась своей рамкой. Редактор читал таблицу
/// построчно, а человек ждал ячейку целиком.
#[test]
fn a_table_drawn_with_lines_is_read_by_cells() {
    let sandbox = Sandbox::new("frames-ruled");
    let pdf = ruled_table_pdf(&sandbox, 0.0);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    for frame in &frames.frames {
        println!(
            "рамка {} {:?} строк={} bbox=({:.1}, {:.1}, {:.1} × {:.1}) text={:?}",
            frame.id,
            frame.kind,
            frame.lines,
            frame.bbox.left,
            frame.bbox.top,
            frame.bbox.width,
            frame.bbox.height,
            frame.text
        );
    }

    // Ячейка — одна рамка, и обе её строки в ней.
    let cells: Vec<_> = frames
        .frames
        .iter()
        .filter(|frame| format!("{:?}", frame.kind) == "TableCell")
        .collect();
    assert_eq!(
        cells.len(),
        RULED_CELLS.len(),
        "ячеек таблицы должно быть {}, а получилось: {:?}",
        RULED_CELLS.len(),
        cells.iter().map(|frame| &frame.text).collect::<Vec<_>>()
    );
    for cell in RULED_CELLS.iter() {
        let expected = squeeze(&format!("{}{}", cell[0], cell[1]));
        let found = cells.iter().find(|frame| squeeze(&frame.text) == expected);
        let frame = found.unwrap_or_else(|| {
            let got: Vec<String> = cells.iter().map(|frame| squeeze(&frame.text)).collect();
            panic!(
                "текст ячейки «{expected}» не попал ни в одну рамку: {got:?}"
            )
        });
        assert_eq!(
            frame.lines, 2,
            "в рамке ячейки не обе строки: {:?}",
            frame.text
        );
    }

    // Строка ячейки не должна болтаться отдельным абзацем: иначе редактор
    // читает таблицу построчно, а человек видит не ячейку, а строки.
    for frame in &frames.frames {
        if format!("{:?}", frame.kind) != "Paragraph" {
            continue;
        }
        assert!(
            frame.text.trim().is_empty(),
            "в абзаце остался текст ячейки: {:?}",
            frame.text
        );
    }
}

/// Таблица, границы которой не достают друг до друга, читается ячейками.
///
/// Границу ячейки рисуют с зазором: боковые линии не доходят до горизонталей
/// на пару пунктов. Без допуска на зазор линии не считались пересекающимися,
/// таблица распадалась на половины, и строки её ячеек снова читались по
/// частям — человек видел не ячейку, а отдельные строки.
#[test]
fn a_table_whose_borders_do_not_meet_is_read_by_cells() {
    let sandbox = Sandbox::new("frames-ruled-gap");
    let pdf = ruled_table_pdf(&sandbox, 3.0);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    let cells: Vec<_> = frames
        .frames
        .iter()
        .filter(|frame| format!("{:?}", frame.kind) == "TableCell")
        .collect();
    assert_eq!(
        cells.len(),
        RULED_CELLS.len(),
        "ячеек таблицы должно быть {}, а получилось: {:?}",
        RULED_CELLS.len(),
        cells.iter().map(|frame| &frame.text).collect::<Vec<_>>()
    );
    for cell in RULED_CELLS.iter() {
        let expected = squeeze(&format!("{}{}", cell[0], cell[1]));
        assert!(
            cells.iter().any(|frame| squeeze(&frame.text) == expected),
            "текст ячейки «{expected}» не попал ни в одну рамку: {:?}",
            cells.iter().map(|frame| &frame.text).collect::<Vec<_>>()
        );
    }
}

/// Где ядро ждёт файл модели и нашёлся ли он.
#[test]
fn the_layout_model_reports_its_file() {
    let status = layout_ai::status();
    println!("модель разметки: available={} path={}", status.available, status.path);
}

/// Модель на реальной странице: области внутри листа и не вырождены.
/// Печатает всё, что нашла, — по этому видно, совпадает ли разбор с картинкой.
#[test]
fn the_model_sees_the_text_of_a_simple_page() {
    if !pdfium_engine::is_available() {
        println!("PDFium недоступен — пропуск");
        return;
    }
    let status = layout_ai::status();
    if !status.available {
        println!("файла модели нет ({}) — пропуск", status.path);
        return;
    }
    let sandbox = Sandbox::new("frames-ai");
    let pdf = text_pdf(&sandbox, SAMPLE);
    let regions = layout_ai::regions_of_page(&pdf, None, 1).expect("модель обязана ответить");
    println!("областей: {}", regions.len());
    for region in &regions {
        println!(
            "  {:?} score={:.3} rect=({:.3}, {:.3}, {:.3}, {:.3})",
            region.kind, region.score, region.rect.0, region.rect.1, region.rect.2, region.rect.3
        );
    }
    assert!(!regions.is_empty(), "модель не нашла ни одной области");
    for region in &regions {
        let (x0, y0, x1, y1) = region.rect;
        assert!(
            (0.0..=1.0).contains(&x0) && (0.0..=1.0).contains(&y0) && (0.0..=1.0).contains(&x1) && (0.0..=1.0).contains(&y1),
            "область вышла за лист: {region:?}"
        );
        assert!(x1 > x0 && y1 > y0, "вырожденная область: {region:?}");
    }
}

/// Правка абзаца доходит до страницы: PDFium читает новый текст и не находит
/// старого, а шрифт остаётся исходным — дубликат в файл не встроен.
#[test]
fn an_edited_paragraph_changes_the_page() {
    if !pdfium_engine::is_available() {
        println!("PDFium недоступен — пропуск");
        return;
    }
    let sandbox = Sandbox::new("frames-commit");
    let pdf = text_pdf(&sandbox, SAMPLE);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    for frame in &frames.frames {
        println!(
            "рамка {} {:?} editable={} bbox=({:.1}, {:.1}, {:.1} × {:.1}) text={:?}",
            frame.id,
            frame.kind,
            frame.editable,
            frame.bbox.left,
            frame.bbox.top,
            frame.bbox.width,
            frame.bbox.height,
            frame.text
        );
        for span in &frame.spans {
            println!(
                "  прогон {:?} font={:?} size={:.1} res={:?} obj={:?} tz={:.1}",
                span.text,
                span.font,
                span.size,
                String::from_utf8_lossy(&span.font_resource_name),
                span.font_object_id,
                span.original_horizontal_scale
            );
        }
    }

    let frame = frames
        .frames
        .iter()
        .find(|frame| frame.text.contains("Третья"))
        .unwrap_or_else(|| panic!("абзаца нет среди рамок: {frames:#?}"));
    assert!(frame.editable, "рамка не редактируема: {frame:#?}");

    // Дописываем слово, все буквы которого уже есть в тексте рамки, — так
    // правка обязана остаться в исходном шрифте страницы.
    let word = frame
        .text
        .split_whitespace()
        .next()
        .expect("в рамке есть слово")
        .to_string();
    let mut spans = frame.spans.clone();
    let last = spans.len() - 1;
    spans[last].text = format!("{} {}", spans[last].text.trim_end(), word);
    let expected = format!("{} {}", frame.text.trim_end(), word);

    let edit = typeset::TextFrameEdit {
        page: 1,
        frame: frame.id.clone(),
        spans,
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = sandbox.path("edited.pdf");
    let report = typeset::commit(&source(&pdf), &edit, &output).expect("запись правки");
    println!("отчёт: lines={} removed={} shifted={} overflow={}", report.lines, report.removed, report.shifted, report.overflow);
    for note in &report.outcome.notes {
        println!("  примечание: {note}");
    }

    let read = page_text(&output, 0);
    println!("текст страницы после правки:\n{read}");
    // Первый абзац правка не трогает, второй заменён целиком — вместе со
    // старым текстом, которого на странице остаться не должно.
    let whole = squeeze(&format!(
        "Первая строка первого абзаца документа. Вторая строка первого абзаца документа. {expected}"
    ));
    assert_eq!(squeeze(&read), whole, "на странице не тот текст: ждали «{expected}»");
    assert!(
        !report.outcome.notes.iter().any(|note| note.contains("не хватило букв")),
        "шрифт подменён системным: {:?}",
        report.outcome.notes
    );
}

/// Правка абзаца не теряет красную строку.
///
/// Отступ первой строки — часть абзаца, а не оформление прогона. Перенабор без
/// него ставил первую строку вровень с остальными, и абзац после правки
/// выглядел иначе, чем прежде.
#[test]
fn an_edited_paragraph_keeps_its_first_line_indent() {
    if !pdfium_engine::is_available() {
        println!("PDFium недоступен — пропуск");
        return;
    }
    let sandbox = Sandbox::new("frames-indent");
    let pdf = indented_paragraph_pdf(&sandbox);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    let frame = frames
        .frames
        .iter()
        .find(|frame| frame.text.contains("First"))
        .unwrap_or_else(|| panic!("абзаца нет среди рамок: {frames:#?}"));
    // Отступ абзаца — 48 пунктов: на столько первая строка стоит правее второй.
    assert!((frame.indent - 48.0).abs() < 2.0, "отступ: {}", frame.indent);

    // Правка: дописываем слово к первой строке абзаца. Вторую строку не трогаем:
    // она идёт по ширине рамки, и лишнее слово перенесло бы её на новую строку.
    let mut spans = frame.spans.clone();
    let last = spans.len() - 1;
    spans[last].text = spans[last].text.replacen('\n', " now\n", 1);
    let edit = typeset::TextFrameEdit {
        page: 1,
        frame: frame.id.clone(),
        spans,
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = sandbox.path("edited.pdf");
    let report = typeset::commit(&source(&pdf), &edit, &output).expect("запись правки");
    assert!(report.lines >= 2, "строк после правки: {}", report.lines);

    // Первая строка осталась с отступом, вторая — по левому краю колонки.
    let mut rows = lines_by_glyphs(&output);
    rows.sort_by(|a, b| b.2.total_cmp(&a.2));
    println!("строки после правки: {rows:?}");
    assert!(rows.len() >= 3, "строк на странице: {rows:?}");
    assert!((rows[0].1 - 120.0).abs() < 2.0, "первая строка: {:?}", rows[0]);
    assert!((rows[1].1 - 72.0).abs() < 2.0, "вторая строка: {:?}", rows[1]);
    assert!(rows[0].0.starts_with("First"), "первая строка: {:?}", rows[0]);
    assert!(rows[1].0.starts_with("Second"), "вторая строка: {:?}", rows[1]);
}

/// Поток содержимого страницы файла.
fn page_content(path: &Path) -> Vec<u8> {
    let doc = lopdf::Document::load(path).expect("файл");
    let page_id = doc.get_pages().into_iter().next().expect("страница").1;
    doc.get_page_content(page_id)
}

/// Страница со шрифтом, у которого `/ToUnicode` отдаёт «-» и для чужого кода.
///
/// Так устроены шрифты TeX: код `0xAD` в них — перенос в шрифте, и `/ToUnicode`
/// называет его дефисом, хотя нарисуется там «›». Настоящий дефис — код 45.
fn hyphen_font_pdf(sandbox: &Sandbox) -> PathBuf {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.new_object_id();
    let content_id = doc.new_object_id();
    let font_id = doc.new_object_id();
    let cmap_id = doc.new_object_id();

    let cmap = concat!(
        "/CIDInit /ProcSet findresource begin\n",
        "12 dict begin\n",
        "begincmap\n",
        "/CIDSystemInfo << /Registry (Test) /Ordering (Test) /Supplement 0 >> def\n",
        "/CMapName /Test-UCS2 def\n",
        "/CMapType 2 def\n",
        "1 begincodespacerange\n",
        "<00> <FF>\n",
        "endcodespacerange\n",
        "1 beginbfrange\n",
        "<20> <7E> <0020>\n",
        "endbfrange\n",
        "1 beginbfchar\n",
        "<AD> <002D>\n",
        "endbfchar\n",
        "endcmap\n",
        "CMapName currentdict /CMap defineresource pop\n",
        "end\n",
        "end\n"
    );
    doc.objects.insert(
        cmap_id,
        Object::Stream(Stream::new(dictionary! {}, cmap.as_bytes().to_vec())),
    );
    doc.objects.insert(
        font_id,
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => dictionary! {
                "Type" => "Encoding",
                // Код 173 в шрифте — перенос, а не дефис: так его и называют.
                "Differences" => vec![Object::Integer(173), Object::Name(b"hyphen".to_vec())],
            },
            "ToUnicode" => cmap_id,
        }
        .into(),
    );
    let content = "BT /F1 12 Tf 1 0 0 1 72 700 Tm (well-known) Tj ET";
    doc.objects.insert(
        content_id,
        Object::Stream(Stream::new(dictionary! {}, content.as_bytes().to_vec())),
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
                Object::Integer(842),
                Object::Integer(595),
            ],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => font_id },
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
    let output = sandbox.path("hyphen.pdf");
    doc.save(&output).expect("сохранить страницу");
    output
}

/// Дефис пишется кодом шрифта страницы, а не тем, что отдан в `/ToUnicode`.
///
/// У шрифтов TeX `/ToUnicode` отдаёт «-» и для кода `0xAD` — переноса в шрифте, —
/// хотя нарисуется там «›». Если писать текст по `/ToUnicode`, дефис уходит на
/// чужой код: в правленом файле вместо переноса окажется пустое место, а слово
/// разорвётся без дефиса. Кодировка шрифта (`/Encoding` + `/Differences`) решает,
/// какой глиф нарисует код, — значит, писать надо её кодами.
#[test]
fn a_hyphen_is_written_with_the_code_of_the_page_font() {
    let sandbox = Sandbox::new("frames-hyphen");
    let pdf = hyphen_font_pdf(&sandbox);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    let frame = frames
        .frames
        .iter()
        .find(|frame| frame.text.contains("well"))
        .unwrap_or_else(|| panic!("абзаца нет среди рамок: {frames:#?}"));
    assert_eq!(frame.text.trim(), "well-known", "текст рамки: {:?}", frame.text);

    let edit = typeset::TextFrameEdit {
        page: 1,
        frame: frame.id.clone(),
        spans: frame.spans.clone(),
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = sandbox.path("edited.pdf");
    typeset::commit(&source(&pdf), &edit, &output).expect("запись правки");

    let content = page_content(&output);
    let at = content
        .windows(4)
        .position(|window| window == b"well")
        .unwrap_or_else(|| panic!("текста на странице нет: {:?}", String::from_utf8_lossy(&content)));
    // Дефис — код 45, а не 173: по кодировке шрифта.
    assert_eq!(
        content[at + 4],
        45,
        "дефис записан кодом {}: {:?}",
        content[at + 4],
        String::from_utf8_lossy(&content[at..(at + 12).min(content.len())])
    );
}
