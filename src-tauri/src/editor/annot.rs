//! Аннотации поверх страницы: текстовые блоки (`/FreeText`) и прямоугольники
//! (`/Square`).
//!
//! Поток содержимого страницы не трогается вовсе: аннотация — отдельный
//! объект в массиве `/Annots`, и её можно потом сдвинуть, поправить или
//! удалить в любом редакторе PDF. Этим они и отличаются от разметки
//! ([`crate::ops::annotate`]), которая сознательно пишется в содержимое, чтобы
//! быть видной везде одинаково.
//!
//! ## Внешний вид рисуем сами
//!
//! Словарь аннотации описывает намерение, а рисует её поток внешнего вида
//! `/AP /N`. Без него просмотрщик строит вид сам, и у `FreeText` это
//! кончается плохо: PDFium (`CPDF_GenerateAP::GenerateFreeTextAP`) берёт шрифт
//! из `/DA`, ищет его в `/DR` формы документа, а не найдя — подставляет
//! Helvetica в WinAnsi, где кириллицы нет. Другие просмотрщики поступают
//! похоже. Поэтому у каждой аннотации свой `/AP`, свёрстанный тем же
//! движком ([`super::layout`]) и с тем же внедрённым шрифтом Type0, что и
//! текст на странице. `/DA` и `/DS` пишутся тоже — для редакторов, которые
//! перестраивают вид при правке.
//!
//! ## Печать
//!
//! По умолчанию аннотации **не печатаются**: флаг `Print` (бит 3 в `/F`)
//! надо поставить явно. Без него заметка видна на экране и пропадает на
//! бумаге — ровно та претензия к аннотациям, из-за которой разметка ушла в
//! содержимое страницы.
//!
//! ## Повёрнутая страница
//!
//! `/Rect` всегда в пространстве страницы, без учёта `/Rotate`. Внешний вид
//! рисуется в экранном пространстве, а поворот задаёт его `/Matrix`: по
//! алгоритму 12.5.5 рамка `/BBox`, повёрнутая матрицей, вписывается в
//! `/Rect`. Так текст на повёрнутом листе стоит на экране прямо.

use std::collections::HashMap;
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};

use super::flow::{self, default_color, default_font, default_font_size, default_line_spacing};
use super::layout::{layout_text_block, TextAlign};
use super::{check_view_rect, matrix_operands, transform_rect, PageSpace, ViewRect};
use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::{TextFont, Writing};

/// Флаг `Print`: без него аннотация не попадает на бумагу.
const PRINT: i64 = 1 << 2;

/// Текстовый блок.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextBoxAnnotation {
    pub page: u32,
    pub rect: ViewRect,
    pub text: String,
    #[serde(default = "default_font")]
    pub font_family: String,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default = "default_line_spacing")]
    pub line_spacing: f32,
    #[serde(default)]
    pub align: TextAlign,
    /// Цвет букв.
    #[serde(default = "default_color")]
    pub color: String,
    /// Подложка. Нет — прозрачный фон.
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub border_color: Option<String>,
    #[serde(default)]
    pub border_width: f32,
    #[serde(default = "full")]
    pub opacity: f32,
}

/// Прямоугольник.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RectangleAnnotation {
    pub page: u32,
    pub rect: ViewRect,
    /// Цвет рамки. Явный `null` — без рамки.
    #[serde(default = "default_stroke")]
    pub stroke_color: Option<String>,
    /// Заливка. Нет — прозрачная.
    #[serde(default)]
    pub fill_color: Option<String>,
    #[serde(default = "default_line_width")]
    pub line_width: f32,
    #[serde(default = "full")]
    pub opacity: f32,
}

fn full() -> f32 {
    1.0
}
fn default_stroke() -> Option<String> {
    Some("#d32f2f".into())
}
fn default_line_width() -> f32 {
    1.5
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationSet {
    #[serde(default)]
    pub text_boxes: Vec<TextBoxAnnotation>,
    #[serde(default)]
    pub rectangles: Vec<RectangleAnnotation>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationReport {
    pub outcome: OpOutcome,
    pub added: u32,
    /// Уникальные имена (`/NM`) добавленных аннотаций — по порядку: сперва
    /// текстовые блоки, потом прямоугольники.
    pub names: Vec<String>,
    /// Номера текстовых блоков (с нуля), чей текст не уместился в рамку.
    pub clipped: Vec<u32>,
}

/// Что добавлено в документ.
#[derive(Debug, Clone, Default)]
pub struct Added {
    pub ids: Vec<ObjectId>,
    pub names: Vec<String>,
    pub clipped: Vec<u32>,
}

// ---------------------------------------------------------------------------
// Общее
// ---------------------------------------------------------------------------

fn real(value: f32) -> Object {
    Object::Real(value)
}

fn colour(rgb: Rgb) -> Object {
    Object::Array(vec![real(rgb.r), real(rgb.g), real(rgb.b)])
}

fn hex(rgb: Rgb) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b))
}

/// Дата в формате PDF: `D:ГГГГММДДччммсс+чч'мм'`.
fn pdf_date() -> Object {
    let now = chrono::Local::now();
    let offset = now.offset().local_minus_utc();
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.abs() / 60;
    let text = format!(
        "D:{}{sign}{:02}'{:02}'",
        now.format("%Y%m%d%H%M%S"),
        minutes / 60,
        minutes % 60
    );
    Object::String(text.into_bytes(), lopdf::StringFormat::Literal)
}

/// Дописывает аннотацию в `/Annots` страницы.
///
/// Массив копируется в словарь страницы, а не правится на месте: по ссылке он
/// бывает общим у нескольких страниц (так выходит у дубликата из
/// «Организации», где словарь страницы копируется вместе со ссылками), и
/// новая заметка появилась бы на всех.
fn append_annotation(doc: &mut Document, page_id: ObjectId, annotation: ObjectId) -> AppResult<()> {
    let existing = doc.get_dictionary(page_id)?.get(b"Annots").ok().cloned();
    let mut items = match existing {
        Some(Object::Reference(id)) => doc
            .get_object(id)
            .and_then(Object::as_array)
            .cloned()
            .unwrap_or_default(),
        Some(Object::Array(items)) => items,
        _ => Vec::new(),
    };
    items.push(Object::Reference(annotation));
    doc.get_dictionary_mut(page_id)?.set("Annots", Object::Array(items));
    Ok(())
}

/// Поток внешнего вида: форма размером с рамку в экранном пространстве.
///
/// Прозрачность **внутри** вида, состоянием `/R0 gs`. `/CA` в словаре
/// аннотации поверх готового `/AP` просмотрщики не применяют: PDFium рисует
/// вид как есть (проверено тестом — заливка вышла непрозрачной), pdf.js
/// берёт `/CA` только когда строит вид сам. Так же пишут и они: собственные
/// редакторы pdf.js кладут `/R0 gs` в вид и `/CA` в словарь — второе для
/// программ, которые вид перестраивают.
fn appearance(
    doc: &mut Document,
    space: &PageSpace,
    width: f32,
    height: f32,
    mut resources: Dictionary,
    mut ops: Vec<Operation>,
    opacity: f32,
) -> AppResult<ObjectId> {
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity < 0.999 {
        resources.set(
            "ExtGState",
            dictionary! {
                "R0" => dictionary! { "Type" => "ExtGState", "CA" => real(opacity), "ca" => real(opacity) },
            },
        );
        ops.insert(0, Operation::new("gs", vec![Object::Name(b"R0".to_vec())]));
    }
    let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
    let mut stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => Rect::new(0.0, 0.0, width, height).to_object(),
            "Matrix" => Object::Array(matrix_operands(space.rotation_only())),
            "Resources" => resources,
        },
        bytes,
    );
    // Сжатие — не ради размера, а ради одинакового вида всех потоков файла.
    let _ = stream.compress();
    Ok(doc.add_object(stream))
}

/// Общая часть словаря аннотации.
fn base(subtype: &str, page_id: ObjectId, rect: Rect, form: ObjectId, opacity: f32) -> (Dictionary, String) {
    let name = uuid::Uuid::new_v4().to_string();
    let mut dict = dictionary! {
        "Type" => "Annot",
        "Subtype" => Object::Name(subtype.as_bytes().to_vec()),
        "Rect" => rect.to_object(),
        "P" => Object::Reference(page_id),
        "NM" => Object::String(name.clone().into_bytes(), lopdf::StringFormat::Literal),
        "M" => pdf_date(),
        "F" => Object::Integer(PRINT),
        "AP" => dictionary! { "N" => Object::Reference(form) },
    };
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity < 0.999 {
        dict.set("CA", real(opacity));
    }
    (dict, name)
}

/// Рамка из интерфейса → экранное пространство и `/Rect` в пространстве
/// страницы.
fn geometry(doc: &Document, page: u32, rect: ViewRect, what: &str) -> AppResult<(ObjectId, PageSpace, Rect)> {
    check_view_rect(rect, what)?;
    let page_id = super::page_id(doc, page)?;
    let space = PageSpace::of(doc, page_id);
    let pdf_rect = transform_rect(space.to_pdf, space.from_view(rect));
    Ok((page_id, space, pdf_rect))
}

// ---------------------------------------------------------------------------
// FreeText
// ---------------------------------------------------------------------------

/// Внутренний отступ текста от края рамки: как у Acrobat, два пункта плюс
/// толщина рамки.
fn padding(border: f32) -> f32 {
    2.0 + border.max(0.0)
}

fn add_text_box(
    doc: &mut Document,
    item: &TextBoxAnnotation,
    font: &TextFont,
    font_id: ObjectId,
) -> AppResult<(ObjectId, String, bool)> {
    let (page_id, space, pdf_rect) = geometry(doc, item.page, item.rect, "Текстовый блок")?;
    let (width, height) = (item.rect.width, item.rect.height);
    let border = item.border_width.max(0.0);
    let text_colour = Rgb::parse(&item.color);

    let mut ops = Vec::new();
    if let Some(background) = item.background.as_deref() {
        ops.push(Operation::new("rg", colour_operands(Rgb::parse(background))));
        ops.push(Operation::new("re", vec![real(0.0), real(0.0), real(width), real(height)]));
        ops.push(Operation::new("f", vec![]));
    }
    if let (Some(stroke), true) = (item.border_color.as_deref(), border > 0.0) {
        ops.push(Operation::new("w", vec![real(border)]));
        ops.push(Operation::new("RG", colour_operands(Rgb::parse(stroke))));
        ops.push(Operation::new(
            "re",
            vec![real(border / 2.0), real(border / 2.0), real(width - border), real(height - border)],
        ));
        ops.push(Operation::new("S", vec![]));
    }

    let inner = flow::inset(width, height, padding(border));
    let mut clipped = false;
    if !item.text.trim().is_empty() {
        if inner.width() <= 0.0 || inner.height() <= 0.0 {
            return Err(AppError::msg("Рамка текстового блока меньше собственных полей"));
        }
        let layout = layout_text_block(
            &item.text,
            font,
            item.font_size,
            inner,
            item.font_size * item.line_spacing,
            item.align,
        )?;
        clipped = layout.remainder.is_some();
        // Строка может выступить за поле выносными элементами — обрезаем по
        // рамке, а не по полю: иначе у «у» и «р» в последней строке пропадут
        // хвосты.
        ops.push(Operation::new("q", vec![]));
        ops.push(Operation::new("re", vec![real(0.0), real(0.0), real(width), real(height)]));
        ops.push(Operation::new("W", vec![]));
        ops.push(Operation::new("n", vec![]));
        ops.extend(flow::lines_to_content(&layout.lines, "F1", font, item.font_size, text_colour));
        ops.push(Operation::new("Q", vec![]));
    }

    let resources = dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } };
    let form = appearance(doc, &space, width, height, resources, ops, item.opacity)?;
    let (mut dict, name) = base("FreeText", page_id, pdf_rect, form, item.opacity);

    dict.set("Contents", pdfdoc::text_string(&item.text));
    // Для редакторов, которые перестраивают вид сами: имя шрифта из их
    // стандартного набора, настоящая гарнитура — в `/DS`.
    dict.set(
        "DA",
        Object::string_literal(format!(
            "/Helv {} Tf {} {} {} rg",
            item.font_size, text_colour.r, text_colour.g, text_colour.b
        )),
    );
    let family = item.font_family.split('|').next().unwrap_or("sans").trim();
    dict.set(
        "DS",
        pdfdoc::text_string(&format!(
            "font: {}pt '{family}'; color: {}",
            item.font_size,
            hex(text_colour)
        )),
    );
    dict.set(
        "Q",
        Object::Integer(match item.align {
            TextAlign::Center => 1,
            TextAlign::Right => 2,
            TextAlign::Left | TextAlign::Justify => 0,
        }),
    );
    dict.set("BS", dictionary! { "W" => real(border), "S" => "S" });
    if let Some(background) = item.background.as_deref() {
        dict.set("C", colour(Rgb::parse(background)));
    }

    let id = doc.add_object(dict);
    append_annotation(doc, page_id, id)?;
    Ok((id, name, clipped))
}

fn colour_operands(rgb: Rgb) -> Vec<Object> {
    vec![real(rgb.r), real(rgb.g), real(rgb.b)]
}

// ---------------------------------------------------------------------------
// Square
// ---------------------------------------------------------------------------

fn add_rectangle(doc: &mut Document, item: &RectangleAnnotation) -> AppResult<(ObjectId, String)> {
    let (page_id, space, pdf_rect) = geometry(doc, item.page, item.rect, "Прямоугольник")?;
    let (width, height) = (item.rect.width, item.rect.height);
    let stroke = item.stroke_color.as_deref().map(Rgb::parse);
    let fill = item.fill_color.as_deref().map(Rgb::parse);
    let line = if stroke.is_some() { item.line_width.max(0.0) } else { 0.0 };

    // Рамка вписана в `/Rect` вместе с толщиной линии: середина штриха —
    // на полтолщины внутри края.
    let mut ops = Vec::new();
    if let Some(stroke) = stroke {
        ops.push(Operation::new("w", vec![real(line)]));
        ops.push(Operation::new("RG", colour_operands(stroke)));
    }
    if let Some(fill) = fill {
        ops.push(Operation::new("rg", colour_operands(fill)));
    }
    ops.push(Operation::new(
        "re",
        vec![real(line / 2.0), real(line / 2.0), real(width - line), real(height - line)],
    ));
    ops.push(Operation::new(
        match (fill.is_some(), stroke.is_some()) {
            (true, true) => "B",
            (true, false) => "f",
            _ => "S",
        },
        vec![],
    ));

    let form = appearance(doc, &space, width, height, Dictionary::new(), ops, item.opacity)?;
    let (mut dict, name) = base("Square", page_id, pdf_rect, form, item.opacity);
    dict.set("BS", dictionary! { "W" => real(line), "S" => "S" });
    if let Some(stroke) = stroke {
        dict.set("C", colour(stroke));
    }
    if let Some(fill) = fill {
        dict.set("IC", colour(fill));
    }

    let id = doc.add_object(dict);
    append_annotation(doc, page_id, id)?;
    Ok((id, name))
}

// ---------------------------------------------------------------------------
// Пакет
// ---------------------------------------------------------------------------

/// Добавляет набор аннотаций.
///
/// Шрифт внедряется один раз на гарнитуру и узнаёт свой набор символов по
/// всем блокам сразу — как у разметки и штампов.
pub fn add_annotations(doc: &mut Document, set: &AnnotationSet) -> AppResult<Added> {
    if set.text_boxes.is_empty() && set.rectangles.is_empty() {
        return Err(AppError::msg("Аннотаций нет — добавлять нечего"));
    }
    for item in &set.text_boxes {
        if !(item.font_size.is_finite() && item.font_size > 0.0) {
            return Err(AppError::msg("Кегль текстового блока должен быть положительным"));
        }
    }

    // Ключ — гарнитура и письменность: китайской заметке рядом с русской
    // нужен другой файл шрифта, хотя гарнитура у них одна.
    let key = |item: &TextBoxAnnotation| (item.font_family.clone(), Writing::of_text(&item.text));
    let mut fonts: HashMap<(String, Writing), TextFont> = HashMap::new();
    for item in &set.text_boxes {
        fonts
            .entry(key(item))
            .or_insert_with(|| flow::font_for(&item.font_family, &item.text))
            .prepare(&item.text);
    }
    let mut installed: HashMap<(String, Writing), ObjectId> = HashMap::new();
    for (family, font) in &fonts {
        installed.insert(family.clone(), font.install(doc)?);
    }

    let mut added = Added::default();
    for (index, item) in set.text_boxes.iter().enumerate() {
        let (font, font_id) = (&fonts[&key(item)], installed[&key(item)]);
        let (id, name, clipped) = add_text_box(doc, item, font, font_id)?;
        added.ids.push(id);
        added.names.push(name);
        if clipped {
            added.clipped.push(index as u32);
        }
    }
    for item in &set.rectangles {
        let (id, name) = add_rectangle(doc, item)?;
        added.ids.push(id);
        added.names.push(name);
    }
    Ok(added)
}

/// Добавляет аннотации и пишет результат в новый файл.
pub fn add(source: &SourceRef, set: &AnnotationSet, output: &Path) -> AppResult<AnnotationReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let added = add_annotations(&mut doc, set)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    if !added.clipped.is_empty() {
        outcome = outcome.note(format!(
            "Текст не уместился в рамку у блоков: {}",
            added.clipped.len()
        ));
    }
    Ok(AnnotationReport {
        outcome,
        added: added.ids.len() as u32,
        names: added.names,
        clipped: added.clipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Страница 200 × 400 с `CropBox`, сдвинутым от начала координат: `/Rect`
    /// обязан считаться от видимой области, а не от нуля.
    fn document(rotation: i64, annots: Option<Object>) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 500.into()],
            "CropBox" => vec![10.into(), 20.into(), 210.into(), 420.into()],
            "Rotate" => rotation,
        };
        if let Some(annots) = annots {
            page.set("Annots", annots);
        }
        let page = doc.add_object(page);
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page)], "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page)
    }

    fn rect_of(doc: &Document, id: ObjectId) -> Vec<f32> {
        doc.get_dictionary(id)
            .unwrap()
            .get(b"Rect")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_float().unwrap())
            .collect()
    }

    fn square(page: u32, left: f32, top: f32) -> RectangleAnnotation {
        serde_json::from_value(serde_json::json!({
            "page": page,
            "rect": { "left": left, "top": top, "width": 50.0, "height": 30.0 },
        }))
        .unwrap()
    }

    fn text_box(text: &str) -> TextBoxAnnotation {
        serde_json::from_value(serde_json::json!({
            "page": 1,
            "rect": { "left": 20.0, "top": 30.0, "width": 120.0, "height": 60.0 },
            "text": text,
            "background": "#fff3a0",
            "borderColor": "#333333",
            "borderWidth": 1.0,
        }))
        .unwrap()
    }

    #[test]
    fn a_rectangle_lands_on_the_visible_page() {
        let (mut doc, _) = document(0, None);
        let set = AnnotationSet {
            rectangles: vec![square(1, 10.0, 20.0)],
            ..Default::default()
        };
        let added = add_annotations(&mut doc, &set).unwrap();
        // Видимая область начинается в (10, 20) и кончается сверху на 420:
        // левый край 10 + 10, верх 420 − 20, низ 400 − 30.
        assert_eq!(rect_of(&doc, added.ids[0]), [20.0, 370.0, 70.0, 400.0]);

        let dict = doc.get_dictionary(added.ids[0]).unwrap();
        assert_eq!(dict.get(b"Subtype").unwrap().as_name().unwrap(), b"Square");
        assert_eq!(dict.get(b"F").unwrap().as_i64().unwrap() & PRINT, PRINT, "без флага Print не напечатается");
        assert!(dict.get(b"AP").unwrap().as_dict().unwrap().has(b"N"));
        assert!(dict.has(b"C") && !dict.has(b"IC"), "по умолчанию рамка без заливки");
    }

    #[test]
    fn on_a_turned_page_the_rect_turns_and_the_appearance_turns_back() {
        let (mut doc, _) = document(90, None);
        let set = AnnotationSet {
            rectangles: vec![square(1, 0.0, 0.0)],
            ..Default::default()
        };
        let added = add_annotations(&mut doc, &set).unwrap();
        // При /Rotate 90 левый верхний угол экрана — левый нижний угол
        // страницы (10, 20), ширина экрана идёт вдоль оси Y.
        assert_eq!(rect_of(&doc, added.ids[0]), [10.0, 20.0, 40.0, 70.0]);

        let dict = doc.get_dictionary(added.ids[0]).unwrap();
        let form_id = dict.get(b"AP").unwrap().as_dict().unwrap().get(b"N").unwrap().as_reference().unwrap();
        let form = doc.get_object(form_id).unwrap().as_stream().unwrap();
        let matrix: Vec<f32> = form.dict.get(b"Matrix").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
        assert_eq!(matrix, [0.0, 1.0, -1.0, 0.0, 0.0, 0.0]);
        // Рамка вида — в экранных размерах: 50 × 30.
        let bbox: Vec<f32> = form.dict.get(b"BBox").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
        assert_eq!(bbox, [0.0, 0.0, 50.0, 30.0]);
    }

    #[test]
    fn a_text_box_carries_its_text_font_and_appearance() {
        let (mut doc, page) = document(0, None);
        let set = AnnotationSet {
            text_boxes: vec![text_box("Проверка связи")],
            ..Default::default()
        };
        let added = add_annotations(&mut doc, &set).unwrap();
        assert!(added.clipped.is_empty());
        let dict = doc.get_dictionary(added.ids[0]).unwrap().clone();
        assert_eq!(dict.get(b"Subtype").unwrap().as_name().unwrap(), b"FreeText");
        let contents = lopdf::decode_text_string(dict.get(b"Contents").unwrap()).unwrap();
        assert_eq!(contents, "Проверка связи");
        assert!(dict.has(b"DA"), "у FreeText /DA обязателен");

        let form_id = dict.get(b"AP").unwrap().as_dict().unwrap().get(b"N").unwrap().as_reference().unwrap();
        let form = doc.get_object(form_id).unwrap().as_stream().unwrap();
        let fonts = form.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"Font").unwrap().as_dict().unwrap();
        let font = doc.get_dictionary(fonts.get(b"F1").unwrap().as_reference().unwrap()).unwrap();
        assert_eq!(font.get(b"Subtype").unwrap().as_name().unwrap(), b"Type0", "кириллица — только Type0");

        let ops = Content::decode(&form.decompressed_content().unwrap()).unwrap().operations;
        let names: Vec<&str> = ops.iter().map(|op| op.operator.as_str()).collect();
        assert!(names.contains(&"BT") && (names.contains(&"Tj") || names.contains(&"TJ")), "{names:?}");

        let annots = doc.get_dictionary(page).unwrap().get(b"Annots").unwrap().as_array().unwrap();
        assert_eq!(annots.len(), 1);
    }

    #[test]
    fn text_that_does_not_fit_is_reported() {
        let (mut doc, _) = document(0, None);
        let long = "слово ".repeat(200);
        let added = add_annotations(&mut doc, &AnnotationSet {
            text_boxes: vec![text_box(&long)],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(added.clipped, [0]);
    }

    /// Общий по ссылке массив `/Annots` не правится на месте.
    #[test]
    fn a_shared_annots_array_is_copied_not_extended() {
        let (mut doc, page) = document(0, None);
        let old = doc.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Text" });
        let shared = doc.add_object(Object::Array(vec![Object::Reference(old)]));
        doc.get_dictionary_mut(page).unwrap().set("Annots", Object::Reference(shared));

        add_annotations(&mut doc, &AnnotationSet {
            rectangles: vec![square(1, 0.0, 0.0)],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(doc.get_object(shared).unwrap().as_array().unwrap().len(), 1, "общий массив изменился");
        let own = doc.get_dictionary(page).unwrap().get(b"Annots").unwrap().as_array().unwrap();
        assert_eq!(own.len(), 2, "прежняя аннотация обязана остаться");
    }

    #[test]
    fn nonsense_is_refused() {
        let (mut doc, _) = document(0, None);
        assert!(add_annotations(&mut doc, &AnnotationSet::default()).is_err());
        let mut flat = square(1, 0.0, 0.0);
        flat.rect.height = 0.0;
        assert!(add_annotations(&mut doc, &AnnotationSet { rectangles: vec![flat], ..Default::default() }).is_err());
        assert!(add_annotations(&mut doc, &AnnotationSet { rectangles: vec![square(5, 0.0, 0.0)], ..Default::default() }).is_err());
    }

    #[test]
    fn serde_defaults_are_the_documented_ones() {
        let item = square(1, 0.0, 0.0);
        assert_eq!(item.stroke_color.as_deref(), Some("#d32f2f"));
        assert_eq!(item.line_width, 1.5);
        assert_eq!(item.opacity, 1.0);
        let none: RectangleAnnotation = serde_json::from_value(serde_json::json!({
            "page": 1, "rect": { "left": 0, "top": 0, "width": 1, "height": 1 }, "strokeColor": null,
        }))
        .unwrap();
        assert_eq!(none.stroke_color, None, "явный null — без рамки");
    }
}
