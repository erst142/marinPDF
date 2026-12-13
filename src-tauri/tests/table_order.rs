//! Таблица с длинным столбцом читается построчно.
//!
//! Дефект был в том, что ячейкой считался только короткий текст (не больше
//! четырёх слов). В журнальной таблице столбец «авторы» состоит из длинных
//! ячеек, и такой столбец в таблицу не попадал: таблица читалась по столбцам,
//! и протяжка выделения по строке захватывала чужой столбец.
//!
//! Таблица здесь из статьи: три столбца, первый — с длинными ячейками, в
//! среднем и в последнем — короткие. Порядок чтения проверяется по слою:
//! сначала строка, потом её ячейки слева направо.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test table_order'

use std::path::PathBuf;

use marinpdf_lib::ops::info;
use marinpdf_lib::pdfium_engine;

/// Отдельная временная папка на каждый сценарий: тесты идут параллельно и не
/// должны наступать друг другу на файлы.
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

/// Строка PDF-литерала: скобки и обратные слэши экранируются.
fn literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Текст на странице: шрифт `/F1`, точка отсчёта в левом нижнем углу.
fn text_at(size: f32, x: f32, y: f32, text: &str) -> String {
    format!(
        "BT /F1 {size} Tf 1 0 0 1 {x} {y} Tm ({}) Tj ET\n",
        literal(text)
    )
}

/// Строки таблицы: три ячейки в строке.
///
/// Первый столбец — длинный: пять слов, как «Vinyals & Kaiser el al. (2014)
/// [37]» в статье. Второй и третий — короткие, по одному-два слова.
const ROWS: [[&str; 3]; 5] = [
    ["Parser", "Training", "WSJ 23 F1"],
    ["Li and Kaiser et al.", "WSJ only,", "88.3"],
    ["Petrov and Smith et al.", "WSJ only,", "90.4"],
    ["Wang and Huang et al.", "semi-supervised", "91.3"],
    ["Zhu and Liu et al.", "semi-supervised", "91.3"],
];

/// Левые края столбцов: в пунктах страницы.
const COLUMNS: [f32; 3] = [150.0, 320.0, 430.0];

/// Абзац под таблицей: он идёт после неё, построчно.
const AFTER: [&str; 2] = [
    "The table above lists the results of every parser.",
    "Each row is a paper, each column is a setting.",
];

/// Страница с таблицей: столбцы на местах, строки идут сверху вниз.
fn table_pdf(sandbox: &Sandbox) -> PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let mut content = String::new();
    for (index, row) in ROWS.iter().enumerate() {
        let y = 700.0 - index as f32 * 12.0;
        for (column, x) in COLUMNS.iter().enumerate() {
            content.push_str(&text_at(10.0, *x, y, row[column]));
        }
    }
    for (index, line) in AFTER.iter().enumerate() {
        let y = 600.0 - index as f32 * 12.0;
        content.push_str(&text_at(10.0, 108.0, y, line));
    }
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let path = sandbox.path("table-order.pdf");
    doc.save(&path).expect("сохранить страницу с таблицей");
    path
}

/// Таблица с длинным столбцом читается построчно.
///
/// Длинные ячейки первого столбца — признак, по которому столбец отбрасывался:
/// ячейкой считался только текст не длиннее четырёх слов. Тогда таблица не
/// находилась вовсе, и слой шёл по столбцам: выделение по строке захватывало
/// чужой столбец.
#[test]
fn a_table_with_a_long_column_is_read_row_by_row() {
    let sandbox = Sandbox::new("table-order");
    let pdf = table_pdf(&sandbox);
    let document = pdfium_engine::open(&pdf, None).expect("PDFium открывает страницу");
    let layer = info::page_text_layer_of(&document, 1).expect("слой страницы");
    let texts: Vec<String> = layer.lines.iter().map(|line| line.text.clone()).collect();

    // Порядок чтения: строка, потом её ячейки слева направо.
    let mut expected: Vec<String> = Vec::new();
    for row in ROWS.iter() {
        for cell in row.iter() {
            expected.push((*cell).to_string());
        }
    }
    for line in AFTER.iter() {
        expected.push((*line).to_string());
    }
    assert!(
        texts.len() >= expected.len(),
        "строк в слое {}, а ждём не меньше {}: {:?}",
        texts.len(),
        expected.len(),
        texts
    );
    for (index, want) in expected.iter().enumerate() {
        assert_eq!(
            texts[index].trim(),
            want.trim(),
            "строка {index} слоя: {:?}, а ждём {:?}",
            texts[index],
            want
        );
    }
}

/// Ячейки таблицы не склеиваются в одну строку.
///
/// Слой отдаёт ячейку отдельной строкой: иначе протяжка выделения по строке
/// захватила бы всю строку таблицы, а не её ячейку. Ни одна строка слоя не
/// должна содержать текст двух ячеек.
#[test]
fn the_cells_of_a_table_are_separate_lines() {
    let sandbox = Sandbox::new("table-order-cells");
    let pdf = table_pdf(&sandbox);
    let document = pdfium_engine::open(&pdf, None).expect("PDFium открывает страницю");
    let layer = info::page_text_layer_of(&document, 1).expect("слой страницы");
    let texts: Vec<String> = layer.lines.iter().map(|line| line.text.clone()).collect();
    let table_lines: Vec<&String> = texts
        .iter()
        .filter(|text| !text.contains("The table above") && !text.contains("Each row is"))
        .collect();
    assert_eq!(
        table_lines.len(),
        ROWS.len() * 3,
        "ячеек таблицы в слое {}, а ждём {}: {:?}",
        table_lines.len(),
        ROWS.len() * 3,
        table_lines
    );
    // Текст двух ячеек в одной строке — это склейка: строка таблицы уехала в
    // одну ячейку, и выделение по ней захватило бы чужой столбец.
    for line in table_lines.iter() {
        for cell in ROWS.iter().flatten() {
            for other in ROWS.iter().flatten() {
                if cell == other {
                    continue;
                }
                assert!(
                    !(line.contains(cell) && line.contains(other)),
                    "строка слоя собрала две ячейки: {:?}",
                    line
                );
            }
        }
    }
}
