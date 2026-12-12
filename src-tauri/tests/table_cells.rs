//! Настоящие ячейки таблиц: широкая закрашенная ячейка и сетка с белыми
//! швами между ячейками.
//!
//! Обе таблицы — из клинических рекомендаций ESC/EAS: плашка с пунктами
//! списка «High risk» и сетка «Untreated LDL-C levels». Обе нарисованы
//! цветными прямоугольниками, и слова в них должны читаться по ячейкам, а не
//! зигзагом по странице.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test table_cells'

use std::path::PathBuf;

use marinpdf_lib::ops::info;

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

/// Документ из страниц A4 с одним шрифтом `/F1`.
fn save_pages(sandbox: &Sandbox, name: &str, pages: &[String]) -> PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let mut kids: Vec<Object> = Vec::new();
    for content in pages {
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        kids.push(page_id.into());
    }
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => pages.len() as u32,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let path = sandbox.path(name);
    doc.save(&path).expect("сохранить документ");
    path
}

/// Серая плашка с пунктами списка — случай «High risk».
///
/// В первой строке трижды встречается `>N`, и знаки `>` стоят на одном X:
/// колоночный детектор принимал их за границу колонок и рвал строку. Справа
/// на поле — вертикальный текст, снизу — обычный абзац.
fn wide_cell_page() -> String {
    let mut content = String::new();
    // Плашка: серая заливка во всю ширину полосы набора.
    content.push_str("q 0.85 0.85 0.85 rg 30 600 540 160 re f Q\n");
    let bullets = [
        "Markedly elevated single risk factors, in particular TC >8 mmol/L (>310 mg/dL), LDL-C >4.9 mmol/L (>190 mg/dL), or",
        "Patients with FH without other major risk factors",
        "Diabetes mellitus without target organ damage, DM duration >=10 years",
        "Moderate CKD (eGFR 30-59 mL/min/1.73 m2)",
        "A calculated SCORE2 >=10% and <20% for 10 year risk of fatal or non-fatal CVD",
    ];
    for (index, bullet) in bullets.iter().enumerate() {
        let y = 740.0 - index as f32 * 14.0;
        content.push_str(&text_at(8.0, 36.0, y, bullet));
    }
    // Обычный абзац под плашкой — он не в ячейке.
    content.push_str(&text_at(10.0, 36.0, 560.0, "Ordinary paragraph below the box."));
    // Вертикальный текст на правом поле.
    content.push_str("BT /F1 8 Tf 0 1 -1 0 575 700 Tm (December 2026) Tj ET\n");
    content
}

/// Сетка «Untreated LDL-C levels»: шесть столбцов, три ряда, между ячейками
/// белый шов в полтора пункта.
const GRID_X: f32 = 40.0;
const GRID_COLUMN: f32 = 85.0;
const GRID_SEAM: f32 = 1.5;

/// Левая граница столбца `column`.
fn grid_left(column: usize) -> f32 {
    GRID_X + column as f32 * (GRID_COLUMN + GRID_SEAM)
}

/// Текст шапки: в ячейках по две-три строки.
const HEADER: [&[&str]; 6] = [
    &["<1.4 mmol/L", "(<55 mg/dL)"],
    &["1.4 to", "<1.8 mmol/L (55", "to <70 mg/dL)"],
    &["1.8 to", "<2.6 mmol/L (70", "to <100 mg/dL)"],
    &["2.6 to", "<3.0 mmol/L (100", "to <116 mg/dL)"],
    &["3.0 to", "<4.9 mmol/L (116", "to <190 mg/dL)"],
    &[">=4.9 mmol/L", "(>=190 mg/dL)"],
];

fn grid_page() -> String {
    let mut content = String::new();
    // Ряды сетки: шапка, зелёный ряд и жёлтый.
    // Ряды сетки: шапка, зелёный ряд и жёлтый. Между рядами — белый шов в
    // четыре пункта: он уже почти впритык к `MERGE_GAP`, но ещё шов.
    let rows = [
        (640.0f32, 700.0f32, "0.80 0.80 0.80"),
        (560.0, 636.0, "0.75 0.90 0.75"),
        (480.0, 556.0, "0.98 0.95 0.60"),
    ];
    for (bottom, top, color) in rows {
        for column in 0..6 {
            let left = grid_left(column);
            content.push_str(&format!(
                "q {color} rg {left} {bottom} {GRID_COLUMN} {} re f Q\n",
                top - bottom
            ));
        }
    }
    // Шапка: строки каждой ячейки идут сверху вниз.
    for column in 0..6 {
        let left = grid_left(column) + 4.0;
        for (index, line) in HEADER[column].iter().enumerate() {
            let y = 690.0 - index as f32 * 12.0;
            content.push_str(&text_at(8.0, left, y, line));
        }
    }
    // Нижние ряды: по одной строке.
    for column in 0..6 {
        let left = grid_left(column) + 4.0;
        content.push_str(&text_at(8.0, left, 590.0, "Lifestyle advice"));
        content.push_str(&text_at(8.0, left, 510.0, "Drug if uncontrolled"));
    }
    content
}

/// Текст слов ячейки — в порядке слоя.
fn cell_text(page: &info::PageTextLayer, row: usize, col: usize) -> Option<String> {
    let words: Vec<&str> = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .filter(|word| {
            word.table_cell
                .as_ref()
                .map(|cell| cell.row == row && cell.col == col)
                .unwrap_or(false)
        })
        .map(|word| word.text.as_str())
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(words.join(" "))
}

/// Широкая закрашенная ячейка — одна целая, а не виртуальные столбцы.
///
/// Совпадение X у знаков «>» в соседних строках не должно было разрезать
/// ячейку на части: слова читались зигзагом, а середина строки терялась.
#[test]
fn a_wide_filled_cell_stays_one_cell() {
    if !marinpdf_lib::pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("table-cells-wide");
    let pdf = save_pages(&sandbox, "wide.pdf", &[wide_cell_page()]);

    let page = info::page_text_layer(&pdf, None, 1).expect("текстовый слой страницы");

    // Вся плашка — одна ячейка: и первая строка, и остальные пункты.
    let in_cell: Vec<&str> = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .filter(|word| word.table_cell.is_some())
        .map(|word| word.text.as_str())
        .collect();
    assert!(
        in_cell.len() >= 20,
        "в ячейке должно быть всё содержимое плашки, а в ней {} слов",
        in_cell.len()
    );
    assert!(
        in_cell.iter().any(|text| text.contains("(>310")),
        "середина строки потерялась: {:?}",
        in_cell
    );
    assert!(
        in_cell.iter().any(|text| text.contains("(>190")),
        "конец строки потерялся: {:?}",
        in_cell
    );

    // Знаки «>» стоят на одном X — но ячейка от этого не рассыпалась.
    let mut unique: Vec<(u32, usize, usize)> = Vec::new();
    for word in page.lines.iter().flat_map(|line| line.words.iter()) {
        if let Some(cell) = word.table_cell.as_ref() {
            let key = (cell.table_id, cell.row, cell.col);
            if !unique.contains(&key) {
                unique.push(key);
            }
        }
    }
    assert_eq!(
        unique,
        vec![(1, 0, 0)],
        "плашка должна быть одной ячейкой, а не набором виртуальных столбцов"
    );

    // Абзац под плашкой в ячейку не попал.
    let below = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .find(|word| word.text.contains("Ordinary"))
        .expect("абзац под плашкой");
    assert!(
        below.table_cell.is_none(),
        "обычный текст под плашкой не должен попасть в её ячейку"
    );

    // Вертикальный текст на поле тоже не в ячейке — и раскладку не сломал.
    let margin = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .find(|word| word.text.contains("December"))
        .expect("вертикальный текст на поле");
    assert!(
        margin.table_cell.is_none(),
        "текст на поле не должен попасть в ячейку плашки"
    );

    // Слова ячейки идут подряд и в порядке чтения: сначала верхняя строка.
    let joined = in_cell.join(" ");
    assert!(
        joined.starts_with("Markedly elevated single risk factors"),
        "первой строкой ячейки идёт её верхняя строка: {joined}"
    );
    let position_310 = joined.find("(>310").expect("(>310 на месте");
    let position_190 = joined.find("(>190").expect("(>190 на месте");
    assert!(
        position_310 < position_190,
        "строка читается слева направо: {joined}"
    );
}

/// Многострочные ячейки сетки: строки одной ячейки идут подряд.
///
/// Раньше слой сортировался по горизонтальным срезам: сначала первая строка
/// всех шести столбцов, потом вторая — и выделение обрывалось.
#[test]
fn a_grid_of_filled_cells_is_read_cell_by_cell() {
    if !marinpdf_lib::pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("table-cells-grid");
    let pdf = save_pages(&sandbox, "grid.pdf", &[grid_page()]);

    let page = info::page_text_layer(&pdf, None, 1).expect("текстовый слой страницы");

    // Строки ячейки идут подряд, и до них — строки соседней ячейки.
    assert_eq!(
        cell_text(&page, 0, 1).as_deref(),
        Some("1.4 to <1.8 mmol/L (55 to <70 mg/dL)"),
        "текст ячейки: {:?}",
        page.lines
            .iter()
            .flat_map(|line| line.words.iter())
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
    );

    // Порядок ячеек в слое: слева направо по ряду, потом следующий ряд.
    let order: Vec<(usize, usize)> = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .filter_map(|word| word.table_cell.as_ref().map(|cell| (cell.row, cell.col)))
        .fold(Vec::new(), |mut out: Vec<(usize, usize)>, cell| {
            if out.last() != Some(&cell) {
                out.push(cell);
            }
            out
        });
    let mut expected: Vec<(usize, usize)> = Vec::new();
    for row in 0..3 {
        for col in 0..6 {
            expected.push((row, col));
        }
    }
    assert_eq!(order, expected, "порядок ячеек в слое: {order:?}");

    // Рамка ячейки доходит до середины белого шва: между ячейками не
    // остаётся «ничейной» полосы, и курсор в пустом поле ячейки не
    // проваливается в строку под ней.
    let cell = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .find_map(|word| {
            word.table_cell
                .as_ref()
                .filter(|cell| cell.row == 0 && cell.col == 1)
                .map(|cell| cell.bbox.clone())
        })
        .expect("ячейка (0, 1)");
    let left_edge = grid_left(1) - GRID_SEAM / 2.0;
    let right_edge = grid_left(2) - GRID_SEAM / 2.0;
    assert!(
        (cell.left - left_edge).abs() < 0.6,
        "левая граница ячейки — {} вместо {}",
        cell.left,
        left_edge
    );
    assert!(
        (cell.left + cell.width - right_edge).abs() < 0.6,
        "правая граница ячейки — {} вместо {}",
        cell.left + cell.width,
        right_edge
    );

    // И по вертикали: ячейка шапки доходит до середины шва над следующим рядом.
    let head = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .find_map(|word| {
            word.table_cell
                .as_ref()
                .filter(|cell| cell.row == 0 && cell.col == 0)
                .map(|cell| cell.bbox.clone())
        })
        .expect("ячейка (0, 0)");
    assert!(
        (head.top + head.height - (842.0 - 638.0)).abs() < 0.6,
        "нижняя граница ячейки — {} вместо {}",
        head.top + head.height,
        842.0 - 638.0
    );
}
