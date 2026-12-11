//! Интерактивные формы `/AcroForm`: чтение полей и запись значений.
//!
//! ## Зачем свой обход, если есть PDFium
//!
//! `info::form_fields` отдаёт только имя и значение — этого хватает, чтобы
//! показать список, но не чтобы заполнить форму: нужны рамка поля на странице,
//! его вид и параметры (многострочность, ограничение длины, варианты списка).
//! Движок всё это знает, но наружу не отдаёт, поэтому форма разбирается здесь —
//! по объектному графу, — а движок потом рисует уже готовый результат.
//!
//! ## Внешний вид поля
//!
//! Записанного значения мало: без потока `/AP → /N` просмотрщик показывает
//! поле пустым, пока по нему не щёлкнешь. Поэтому вместе со значением здесь
//! всегда строится внешний вид: текст в нужном кегле, галочка или кружок.
//! Шрифт берётся с поддержкой кириллицы — в базовом Helvetica её нет, и
//! русское значение превратилось бы в ряд пустых прямоугольников.
//!
//! ## Что не поддерживается
//!
//! Поля подписи (`/Sig`) и кнопки без значения (`/Pushbutton`) пропускаются:
//! криптографическую подпись приложение не ставит, а кнопке нечего заполнять.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc;
use crate::textfont::TextFont;

// Флаги поля `/Ff`. Номера бит — по спецификации PDF, с единицы.
const FLAG_READ_ONLY: i64 = 1 << 0; // бит 1
const FLAG_MULTILINE: i64 = 1 << 12; // бит 13
const FLAG_RADIO: i64 = 1 << 15; // бит 16
const FLAG_PUSHBUTTON: i64 = 1 << 16; // бит 17

/// Внутренний отступ текста в поле.
const PADDING: f32 = 2.0;
/// Междустрочный интервал многострочного поля.
const LEADING: f32 = 1.2;
/// Имя ресурса шрифта внутри внешнего вида.
const FONT_RESOURCE: &str = "F1";

/// Вид поля формы.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FormFieldKind {
    /// Текстовое поле `/Tx`.
    Text,
    /// Флажок `/Btn`.
    Checkbox,
    /// Переключатель `/Btn` с флагом Radio.
    Radio,
    /// Список или выпадающий список `/Ch`.
    Choice,
}

/// Поле формы для интерфейса.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFieldDto {
    /// Номер объекта виджета: `"12 0"`. По нему значение приходит обратно.
    pub id: String,
    /// Полное имя поля: `родитель.потомок`.
    pub name: String,
    /// Номер страницы, начиная с нуля.
    pub page_index: usize,
    /// Рамка поля в координатах PDF: `[x0, y0, x1, y1]`.
    pub rect: Vec<f32>,
    pub field_type: FormFieldKind,
    /// Текущее значение.
    pub value: String,
    /// Значение по умолчанию (`/DV`).
    pub default_value: String,
    /// Варианты выбора (`/Opt`) — так, как их видит человек.
    pub options: Vec<String>,
    pub read_only: bool,
    pub multiline: bool,
    pub max_len: Option<usize>,
    /// Кегль из `/DA`; `0` — подбирается по высоте рамки.
    pub font_size: f32,
    /// Имя состояния «включено» у кнопки: `/Yes`, `/On`, `/1`…
    pub export_value: String,
}

/// Значение, пришедшее из интерфейса.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormValue {
    pub id: String,
    pub value: String,
}

/// Виджет поля со всем, что нужно для записи.
#[derive(Debug, Clone)]
struct Widget {
    id: ObjectId,
    /// Поле, которому принадлежит виджет: у группы переключателей — родитель.
    field: ObjectId,
    kind: FormFieldKind,
    name: String,
    page: usize,
    rect: [f32; 4],
    value: String,
    default_value: String,
    /// Варианты списка: `(значение для файла, подпись для человека)`.
    options: Vec<(String, String)>,
    read_only: bool,
    multiline: bool,
    max_len: Option<usize>,
    font_size: f32,
    on_state: String,
}

impl Widget {
    fn to_dto(&self) -> FormFieldDto {
        FormFieldDto {
            id: id_of(self.id),
            name: self.name.clone(),
            page_index: self.page,
            rect: self.rect.to_vec(),
            field_type: self.kind,
            // У списка в файле лежит экспортное значение, а человек видит
            // подпись: «1» вместо «Да» в выпадающем списке сбивало бы с толку.
            value: self.shown_value(&self.value),
            default_value: self.shown_value(&self.default_value),
            options: self.options.iter().map(|(_, shown)| shown.clone()).collect(),
            read_only: self.read_only,
            multiline: self.multiline,
            max_len: self.max_len,
            font_size: self.font_size,
            export_value: self.on_state.clone(),
        }
    }

    /// Значение так, как его видит человек: у списка — подпись варианта.
    fn shown_value(&self, value: &str) -> String {
        if self.kind != FormFieldKind::Choice {
            return value.to_string();
        }
        self.options
            .iter()
            .find(|(export, _)| export == value)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| value.to_string())
    }
}

/// Атрибуты, которые поле наследует от родителя.
#[derive(Debug, Clone, Default)]
struct Inherited {
    field_type: Option<Vec<u8>>,
    flags: Option<i64>,
    value: Option<Object>,
    default_value: Option<Object>,
    options: Option<Vec<Object>>,
    appearance: Option<String>,
    max_len: Option<i64>,
}

impl Inherited {
    /// Свойства узла поверх родительских: своё важнее.
    fn merge(&self, dict: &Dictionary) -> Inherited {
        Inherited {
            field_type: name_of(dict, b"FT").or_else(|| self.field_type.clone()),
            flags: integer_of(dict, b"Ff").or(self.flags),
            value: dict.get(b"V").ok().cloned().or_else(|| self.value.clone()),
            default_value: dict
                .get(b"DV")
                .ok()
                .cloned()
                .or_else(|| self.default_value.clone()),
            options: dict
                .get(b"Opt")
                .ok()
                .and_then(|object| object.as_array().ok())
                .cloned()
                .or_else(|| self.options.clone()),
            appearance: dict
                .get(b"DA")
                .ok()
                .and_then(appearance_of)
                .or_else(|| self.appearance.clone()),
            max_len: integer_of(dict, b"MaxLen").or(self.max_len),
        }
    }
}

/// Поля документа в порядке чтения: сверху вниз, слева направо.
pub fn fields(source: &SourceRef) -> AppResult<Vec<FormFieldDto>> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let mut out: Vec<FormFieldDto> = collect(&doc).into_iter().map(|widget| widget.to_dto()).collect();
    out.sort_by(|left, right| {
        left.page_index
            .cmp(&right.page_index)
            .then(
                right.rect[3]
                    .partial_cmp(&left.rect[3])
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(
                left.rect[0]
                    .partial_cmp(&right.rect[0])
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    Ok(out)
}

/// Записывает значения и строит внешний вид полей.
pub fn save(source: &SourceRef, values: &[FormValue], output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let applied = apply(&mut doc, values)?;
    let page_count = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, page_count, timer.ms()).note(format!("Заполнено полей: {applied}")))
}

// ---------------------------------------------------------------------------
// Чтение
// ---------------------------------------------------------------------------

fn id_of(id: ObjectId) -> String {
    format!("{} {}", id.0, id.1)
}

fn name_of(dict: &Dictionary, key: &[u8]) -> Option<Vec<u8>> {
    dict.get(key).ok().and_then(|object| object.as_name().ok()).map(|name| name.to_vec())
}

fn integer_of(dict: &Dictionary, key: &[u8]) -> Option<i64> {
    match dict.get(key) {
        Ok(Object::Integer(value)) => Some(*value),
        _ => None,
    }
}

fn number_of(object: &Object) -> Option<f32> {
    match object {
        Object::Integer(value) => Some(*value as f32),
        Object::Real(value) => Some(*value),
        _ => None,
    }
}

/// Текст строкового объекта: имя — как есть, строка — с учётом кодировки.
fn text_of(object: Option<&Object>) -> String {
    match object {
        Some(Object::Name(name)) => String::from_utf8_lossy(name).to_string(),
        Some(other) => lopdf::decode_text_string(other).unwrap_or_default(),
        None => String::new(),
    }
}

/// Строка `/DA` вида `/Helv 10 Tf 0 g`. По спецификации это строка, но
/// некоторые программы пишут её именем — имя тоже годится.
fn appearance_of(object: &Object) -> Option<String> {
    match object {
        Object::Name(name) => Some(String::from_utf8_lossy(name).to_string()),
        other => lopdf::decode_text_string(other).ok(),
    }
}

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Object> {
    match object {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    }
}

fn catalog_of(doc: &Document) -> Option<Dictionary> {
    let root = doc.trailer.get(b"Root").ok()?.as_reference().ok()?;
    doc.get_dictionary(root).ok().cloned()
}

/// Словарь `/AcroForm` вместе с тем, как он записан в каталоге.
fn acroform_of(doc: &Document) -> Option<(Option<ObjectId>, Dictionary)> {
    let catalog = catalog_of(doc)?;
    match catalog.get(b"AcroForm").ok()? {
        Object::Reference(id) => Some((Some(*id), doc.get_dictionary(*id).ok()?.clone())),
        Object::Dictionary(dict) => Some((None, dict.clone())),
        _ => None,
    }
}

/// Рамка поля: `[x0, y0, x1, y1]` с выровненными краями.
fn rect_of(dict: &Dictionary) -> Option<[f32; 4]> {
    let items = dict.get(b"Rect").ok()?.as_array().ok()?;
    if items.len() < 4 {
        return None;
    }
    let mut values = [0f32; 4];
    for (slot, item) in values.iter_mut().zip(items.iter()) {
        *slot = number_of(item)?;
    }
    Some([
        values[0].min(values[2]),
        values[1].min(values[3]),
        values[0].max(values[2]),
        values[1].max(values[3]),
    ])
}

/// Состояния кнопки: имена из `/AP /N` или текущее `/AS`.
fn button_states(doc: &Document, dict: &Dictionary) -> Vec<String> {
    let mut states: Vec<String> = Vec::new();
    if let Some(appearance) = dict.get(b"AP").ok().and_then(|object| resolve(doc, object)) {
        if let Ok(table) = appearance.as_dict() {
            if let Some(Object::Dictionary(normal)) = table.get(b"N").ok().and_then(|object| resolve(doc, object)) {
                states = normal
                    .iter()
                    .map(|(key, _)| String::from_utf8_lossy(key).to_string())
                    .collect();
            }
        }
    }
    if states.is_empty() {
        if let Some(current) = name_of(dict, b"AS") {
            states.push(String::from_utf8_lossy(&current).to_string());
        }
    }
    states
}

fn on_state_of(doc: &Document, id: ObjectId) -> Option<String> {
    let dict = doc.get_dictionary(id).ok()?;
    button_states(doc, dict)
        .into_iter()
        .find(|state| state != "Off")
}

/// Кегль из строки `/DA` вида `/Helv 10 Tf 0 g`. Ноль — подбирать по рамке.
fn font_size_of(appearance: Option<&str>) -> f32 {
    let Some(appearance) = appearance else {
        return 0.0;
    };
    let parts: Vec<&str> = appearance.split_whitespace().collect();
    for (index, part) in parts.iter().enumerate() {
        if *part == "Tf" && index > 0 {
            if let Ok(size) = parts[index - 1].parse::<f32>() {
                return size.max(0.0);
            }
        }
    }
    0.0
}

/// Варианты списка: `(значение, подпись)`. В `/Opt` бывает либо строка, либо
/// пара `[значение, подпись]`.
fn options_of(items: Option<&Vec<Object>>) -> Vec<(String, String)> {
    let Some(items) = items else {
        return Vec::new();
    };
    items
        .iter()
        .map(|item| match item {
            Object::Array(pair) if pair.len() >= 2 => (text_of(Some(&pair[0])), text_of(Some(&pair[1]))),
            other => {
                let text = text_of(Some(other));
                (text.clone(), text)
            }
        })
        .collect()
}

/// Номера страниц: по `/Annots` каждой страницы и по ссылке `/P` на страницу.
fn page_maps(doc: &Document) -> (HashMap<ObjectId, usize>, HashMap<ObjectId, usize>) {
    let mut widget_page = HashMap::new();
    let mut page_index = HashMap::new();
    for (index, page_id) in pdfdoc::page_ids(doc).into_iter().enumerate() {
        page_index.insert(page_id, index);
        for annot in pdfdoc::annotation_ids(doc, page_id) {
            widget_page.insert(annot, index);
        }
    }
    (widget_page, page_index)
}

/// Все виджеты формы.
fn collect(doc: &Document) -> Vec<Widget> {
    let Some((_, acro)) = acroform_of(doc) else {
        return Vec::new();
    };
    let roots: Vec<Object> = acro
        .get(b"Fields")
        .ok()
        .and_then(|object| resolve(doc, object))
        .and_then(|object| object.as_array().ok())
        .cloned()
        .unwrap_or_default();

    let (widget_page, page_index) = page_maps(doc);
    let mut out = Vec::new();
    let mut seen: HashSet<ObjectId> = HashSet::new();
    for root in &roots {
        walk(
            doc,
            root,
            &Inherited::default(),
            "",
            None,
            &widget_page,
            &page_index,
            &mut out,
            &mut seen,
            0,
        );
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn walk(
    doc: &Document,
    item: &Object,
    parent: &Inherited,
    prefix: &str,
    owner: Option<ObjectId>,
    widget_page: &HashMap<ObjectId, usize>,
    page_index: &HashMap<ObjectId, usize>,
    out: &mut Vec<Widget>,
    seen: &mut HashSet<ObjectId>,
    depth: usize,
) {
    // Дерево полей бывает битым и замкнутым: без ограничения глубины обход
    // такого дерева не закончится никогда.
    if depth > 32 {
        return;
    }
    let Object::Reference(id) = item else {
        return;
    };
    let Ok(dict) = doc.get_dictionary(*id) else {
        return;
    };
    let inherited = parent.merge(dict);

    let own_name = dict
        .get(b"T")
        .ok()
        .and_then(|object| lopdf::decode_text_string(object).ok())
        .unwrap_or_default();
    let name = if own_name.is_empty() {
        prefix.to_string()
    } else if prefix.is_empty() {
        own_name
    } else {
        format!("{prefix}.{own_name}")
    };

    // Владелец значения — ближайший узел с `/FT`: у группы переключателей
    // это родитель, у обычного поля — сам виджет.
    let owner = if dict.has(b"FT") { Some(*id) } else { owner.or(Some(*id)) };

    let flags = inherited.flags.unwrap_or(0);
    let kind = match inherited.field_type.as_deref() {
        Some(b"Tx") => Some(FormFieldKind::Text),
        Some(b"Ch") => Some(FormFieldKind::Choice),
        Some(b"Btn") if flags & FLAG_PUSHBUTTON != 0 => None,
        Some(b"Btn") if flags & FLAG_RADIO != 0 => Some(FormFieldKind::Radio),
        Some(b"Btn") => Some(FormFieldKind::Checkbox),
        _ => None,
    };

    if let Some(kids) = dict.get(b"Kids").ok().and_then(|object| resolve(doc, object)) {
        if let Ok(items) = kids.as_array() {
            for kid in items {
                walk(
                    doc,
                    kid,
                    &inherited,
                    &name,
                    owner,
                    widget_page,
                    page_index,
                    out,
                    seen,
                    depth + 1,
                );
            }
        }
    }

    // Виджет — узел с рамкой. Поле может быть и виджетом одновременно.
    let Some(rect) = rect_of(dict) else {
        return;
    };
    let Some(kind) = kind else {
        return;
    };
    if !seen.insert(*id) {
        return;
    }
    let page = widget_page.get(id).copied().or_else(|| {
        dict.get(b"P")
            .ok()
            .and_then(|object| object.as_reference().ok())
            .and_then(|page| page_index.get(&page).copied())
    });
    let Some(page) = page else {
        return;
    };

    let states = button_states(doc, dict);
    // У кнопки значение поля нередко отсутствует, а состояние виджета лежит
    // в `/AS` — без него флажок выглядел бы снятым, хотя на листе он отмечен.
    let mut value = text_of(inherited.value.as_ref());
    if value.is_empty() && matches!(kind, FormFieldKind::Checkbox | FormFieldKind::Radio) {
        if let Some(state) = name_of(dict, b"AS") {
            value = String::from_utf8_lossy(&state).to_string();
        }
    }
    out.push(Widget {
        id: *id,
        field: owner.unwrap_or(*id),
        kind,
        name,
        page,
        rect,
        value,
        default_value: text_of(inherited.default_value.as_ref()),
        options: options_of(inherited.options.as_ref()),
        read_only: flags & FLAG_READ_ONLY != 0,
        multiline: flags & FLAG_MULTILINE != 0,
        max_len: inherited.max_len.map(|value| value.max(0) as usize),
        font_size: font_size_of(inherited.appearance.as_deref()),
        on_state: states
            .into_iter()
            .find(|state| state != "Off")
            .unwrap_or_else(|| "Yes".to_string()),
    });
}

// ---------------------------------------------------------------------------
// Запись
// ---------------------------------------------------------------------------

fn real(value: f32) -> Object {
    Object::Real(value)
}

/// Поток внешнего вида: форма с рамкой `/BBox` и шрифтом в ресурсах.
fn appearance(
    doc: &mut Document,
    bbox: [f32; 4],
    font: Option<ObjectId>,
    operations: Vec<Operation>,
) -> AppResult<ObjectId> {
    let bytes = Content { operations }.encode().map_err(AppError::Pdf)?;
    let mut resources = Dictionary::new();
    if let Some(font_id) = font {
        let mut fonts = Dictionary::new();
        fonts.set(FONT_RESOURCE, Object::Reference(font_id));
        resources.set("Font", Object::Dictionary(fonts));
    }
    Ok(doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![real(bbox[0]), real(bbox[1]), real(bbox[2]), real(bbox[3])],
            "Resources" => Object::Dictionary(resources),
        },
        bytes,
    )))
}

/// Текст в поле: `/V` — на поле, `/AP /N` — на виджет.
fn write_text(
    doc: &mut Document,
    widget: &Widget,
    lines: &[String],
    size: f32,
    font: &TextFont,
    font_id: Option<ObjectId>,
) -> AppResult<()> {
    let shown = lines.join(if widget.multiline { "\n" } else { "" });
    let stored = match widget.kind {
        FormFieldKind::Choice => widget
            .options
            .iter()
            .find(|(_, label)| *label == shown)
            .map(|(value, _)| value.clone())
            .unwrap_or(shown),
        _ => shown,
    };
    doc.get_object_mut(widget.field)?
        .as_dict_mut()?
        .set("V", pdfdoc::text_string(&stored));

    let [x0, y0, x1, y1] = widget.rect;
    let width = (x1 - x0).max(1.0);
    let height = (y1 - y0).max(1.0);

    let mut operations = vec![
        Operation::new("q", vec![]),
        Operation::new("BMC", vec![Object::Name(b"Tx".to_vec())]),
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec![Object::Name(FONT_RESOURCE.as_bytes().to_vec()), real(size)]),
        Operation::new("rg", vec![real(0.0), real(0.0), real(0.0)]),
    ];
    // Одна строка — по центру рамки; многострочный текст — сверху вниз.
    let first = if widget.multiline {
        height - PADDING - size
    } else {
        (height - size) / 2.0 + size * 0.15
    };
    for (index, line) in lines.iter().enumerate() {
        let y = first - index as f32 * size * LEADING;
        if y < -size {
            break;
        }
        operations.push(Operation::new(
            "Tm",
            vec![real(1.0), real(0.0), real(0.0), real(1.0), real(PADDING), real(y)],
        ));
        operations.extend(font.show(line, size));
    }
    operations.push(Operation::new("ET", vec![]));
    operations.push(Operation::new("EMC", vec![]));
    operations.push(Operation::new("Q", vec![]));

    let stream = appearance(doc, [0.0, 0.0, width, height], font_id, operations)?;
    let mut ap = Dictionary::new();
    ap.set("N", Object::Reference(stream));
    doc.get_object_mut(widget.id)?
        .as_dict_mut()?
        .set("AP", Object::Dictionary(ap));
    Ok(())
}

/// Галочка флажка или кружок переключателя.
fn mark(width: f32, height: f32, radio: bool) -> Vec<Operation> {
    let thickness = width.min(height) * 0.12;
    let mut operations = vec![
        Operation::new("q", vec![]),
        Operation::new("w", vec![real(thickness)]),
        Operation::new("RG", vec![real(0.0), real(0.0), real(0.0)]),
    ];
    if radio {
        let (cx, cy) = (width / 2.0, height / 2.0);
        let radius = width.min(height) * 0.3;
        let handle = radius * 0.5523;
        operations.push(Operation::new("m", vec![real(cx + radius), real(cy)]));
        for (first, second, end) in [
            ((cx + radius, cy + handle), (cx + handle, cy + radius), (cx, cy + radius)),
            ((cx - handle, cy + radius), (cx - radius, cy + handle), (cx - radius, cy)),
            ((cx - radius, cy - handle), (cx - handle, cy - radius), (cx, cy - radius)),
            ((cx + handle, cy - radius), (cx + radius, cy - handle), (cx + radius, cy)),
        ] {
            operations.push(Operation::new(
                "c",
                vec![
                    real(first.0),
                    real(first.1),
                    real(second.0),
                    real(second.1),
                    real(end.0),
                    real(end.1),
                ],
            ));
        }
        operations.push(Operation::new("S", vec![]));
    } else {
        operations.push(Operation::new("m", vec![real(width * 0.2), real(height * 0.5)]));
        operations.push(Operation::new("l", vec![real(width * 0.42), real(height * 0.22)]));
        operations.push(Operation::new("l", vec![real(width * 0.8), real(height * 0.78)]));
        operations.push(Operation::new("S", vec![]));
    }
    operations.push(Operation::new("Q", vec![]));
    operations
}

/// Оба состояния кнопки: включённое с меткой и пустое.
fn button_appearance(doc: &mut Document, widget_id: ObjectId, rect: [f32; 4], on_state: &str, radio: bool) -> AppResult<()> {
    let width = (rect[2] - rect[0]).max(1.0);
    let height = (rect[3] - rect[1]).max(1.0);
    let on = appearance(doc, [0.0, 0.0, width, height], None, mark(width, height, radio))?;
    let off = appearance(
        doc,
        [0.0, 0.0, width, height],
        None,
        vec![Operation::new("q", vec![]), Operation::new("Q", vec![])],
    )?;
    let mut table = Dictionary::new();
    table.set(on_state.as_bytes().to_vec(), Object::Reference(on));
    table.set("Off", Object::Reference(off));
    let mut ap = Dictionary::new();
    ap.set("N", Object::Dictionary(table));
    doc.get_object_mut(widget_id)?.as_dict_mut()?.set("AP", Object::Dictionary(ap));
    Ok(())
}

fn is_off(value: &str) -> bool {
    let value = value.trim();
    value.is_empty() || value.eq_ignore_ascii_case("off") || value.eq_ignore_ascii_case("false")
}

fn write_checkbox(doc: &mut Document, widget: &Widget, value: &str) -> AppResult<()> {
    let state = if is_off(value) { "Off" } else { widget.on_state.as_str() };
    doc.get_object_mut(widget.field)?
        .as_dict_mut()?
        .set("V", Object::Name(state.as_bytes().to_vec()));
    button_appearance(doc, widget.id, widget.rect, &widget.on_state, false)?;
    doc.get_object_mut(widget.id)?
        .as_dict_mut()?
        .set("AS", Object::Name(state.as_bytes().to_vec()));
    Ok(())
}

fn write_radio(
    doc: &mut Document,
    widget: &Widget,
    value: &str,
    groups: &HashMap<ObjectId, Vec<ObjectId>>,
) -> AppResult<()> {
    let siblings = groups
        .get(&widget.field)
        .cloned()
        .unwrap_or_else(|| vec![widget.id]);

    // Присланное значение — имя состояния; включаем тот виджет, которому оно
    // принадлежит. Не нашлось такого — берём состояние выбранного виджета.
    let (target, state) = if is_off(value) {
        (widget.id, "Off".to_string())
    } else {
        let wanted = value.trim().to_string();
        match siblings
            .iter()
            .copied()
            .find(|id| on_state_of(doc, *id).as_deref() == Some(wanted.as_str()))
        {
            Some(id) => (id, wanted),
            None => (widget.id, widget.on_state.clone()),
        }
    };

    doc.get_object_mut(widget.field)?
        .as_dict_mut()?
        .set("V", Object::Name(state.as_bytes().to_vec()));

    let rects: Vec<(ObjectId, [f32; 4], String)> = siblings
        .iter()
        .filter_map(|id| {
            let dict = doc.get_dictionary(*id).ok()?;
            Some((*id, rect_of(dict)?, on_state_of(doc, *id).unwrap_or_else(|| widget.on_state.clone())))
        })
        .collect();

    for (id, rect, own) in rects {
        let current = if id == target { state.as_str() } else { "Off" };
        if id == target {
            button_appearance(doc, id, rect, &own, true)?;
        }
        doc.get_object_mut(id)?
            .as_dict_mut()?
            .set("AS", Object::Name(current.as_bytes().to_vec()));
    }
    Ok(())
}

/// Обновляет `/AcroForm`: шрифт по умолчанию и снятый `/NeedAppearances`.
fn update_acroform(doc: &mut Document, font: Option<ObjectId>) -> AppResult<()> {
    let Some((holder, mut acro)) = acroform_of(doc) else {
        return Ok(());
    };
    acro.remove(b"NeedAppearances");
    if let Some(font_id) = font {
        let mut resources = acro
            .get(b"DR")
            .ok()
            .and_then(|object| object.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        let mut fonts = resources
            .get(b"Font")
            .ok()
            .and_then(|object| object.as_dict().ok())
            .cloned()
            .unwrap_or_default();
        fonts.set(FONT_RESOURCE, Object::Reference(font_id));
        resources.set("Font", Object::Dictionary(fonts));
        acro.set("DR", Object::Dictionary(resources));
        acro.set("DA", pdfdoc::text_string(&format!("/{FONT_RESOURCE} 0 Tf 0 g")));
    }
    match holder {
        Some(id) => *doc.get_object_mut(id)? = Object::Dictionary(acro),
        None => doc.catalog_mut()?.set("AcroForm", Object::Dictionary(acro)),
    }
    Ok(())
}

fn limit(value: &str, max_len: Option<usize>) -> String {
    match max_len {
        Some(max) if value.chars().count() > max => value.chars().take(max).collect(),
        _ => value.to_string(),
    }
}

/// Записывает значения в документ. Возвращает, сколько полей обновлено.
fn apply(doc: &mut Document, values: &[FormValue]) -> AppResult<u32> {
    let widgets = collect(doc);
    let by_id: HashMap<String, &Widget> = widgets.iter().map(|widget| (id_of(widget.id), widget)).collect();

    let mut groups: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
    for widget in &widgets {
        if widget.kind == FormFieldKind::Radio {
            groups.entry(widget.field).or_default().push(widget.id);
        }
    }

    let mut wanted: Vec<(&Widget, &str)> = Vec::new();
    for item in values {
        let Some(widget) = by_id.get(&item.id) else {
            continue;
        };
        if widget.read_only {
            continue;
        }
        wanted.push((widget, item.value.as_str()));
    }

    // Шрифт один на все поля: сначала считаем строки и регистрируем глифы,
    // потом ставим шрифт в документ — подмножество собирается при установке.
    let all_text: String = wanted
        .iter()
        .filter(|(widget, _)| matches!(widget.kind, FormFieldKind::Text | FormFieldKind::Choice))
        .map(|(_, value)| *value)
        .collect::<Vec<_>>()
        .join(" ");
    let mut font = TextFont::load_named_for("sans", &all_text);

    let mut plans: Vec<(&Widget, Vec<String>, f32)> = Vec::new();
    for (widget, value) in &wanted {
        if !matches!(widget.kind, FormFieldKind::Text | FormFieldKind::Choice) {
            continue;
        }
        let text = limit(value, widget.max_len);
        let [x0, y0, x1, y1] = widget.rect;
        let width = (x1 - x0).max(1.0);
        let height = (y1 - y0).max(1.0);
        let available = (width - 2.0 * PADDING).max(1.0);
        let mut size = if widget.font_size > 0.0 {
            widget.font_size
        } else {
            (height * 0.65).clamp(6.0, 14.0)
        };
        let lines = if widget.multiline {
            font.wrap(&text, size, available)
        } else {
            // Строка шире рамки уменьшается целиком: обрезать значение нельзя,
            // а вылезать за поле — значит нарисовать поверх соседнего.
            let natural = font.width(&text, size);
            if natural > available {
                size = (size * available / natural).max(4.0);
            }
            vec![text]
        };
        for line in &lines {
            font.prepare(line);
        }
        plans.push((widget, lines, size));
    }

    let font_id = if plans.is_empty() {
        None
    } else {
        Some(font.install(doc)?)
    };

    let mut applied = 0u32;
    for (widget, lines, size) in &plans {
        write_text(doc, widget, lines, *size, &font, font_id)?;
        applied += 1;
    }
    for (widget, value) in &wanted {
        match widget.kind {
            FormFieldKind::Text | FormFieldKind::Choice => {}
            FormFieldKind::Checkbox => {
                write_checkbox(doc, widget, value)?;
                applied += 1;
            }
            FormFieldKind::Radio => {
                write_radio(doc, widget, value, &groups)?;
                applied += 1;
            }
        }
    }

    update_acroform(doc, font_id)?;
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Документ с текстовым полем и флажком на одной странице.
    fn form_doc() -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let text_id = doc.new_object_id();
        let check_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Annots" => vec![Object::Reference(text_id), Object::Reference(check_id)],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        doc.objects.insert(
            text_id,
            Object::Dictionary(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => pdfdoc::text_string("имя"),
                "Rect" => vec![10.into(), 100.into(), 110.into(), 120.into()],
                "DA" => "/Helv 10 Tf 0 g",
            }),
        );
        doc.objects.insert(
            check_id,
            Object::Dictionary(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Btn",
                "T" => pdfdoc::text_string("согласие"),
                "Rect" => vec![10.into(), 60.into(), 25.into(), 75.into()],
                "AS" => "Off",
                "AP" => dictionary! {
                    "N" => dictionary! { "Yes" => Object::Null, "Off" => Object::Null },
                },
            }),
        );
        let acro = doc.add_object(dictionary! {
            "Fields" => vec![Object::Reference(text_id), Object::Reference(check_id)],
            "NeedAppearances" => true,
        });
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "AcroForm" => acro,
        });
        doc.trailer.set("Root", catalog_id);
        doc
    }

    /// Документ с группой переключателей: у каждого своё состояние.
    fn radio_doc() -> (Document, ObjectId, ObjectId, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let group_id = doc.new_object_id();
        let first_id = doc.new_object_id();
        let second_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Annots" => vec![Object::Reference(first_id), Object::Reference(second_id)],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        doc.objects.insert(
            group_id,
            Object::Dictionary(dictionary! {
                "FT" => "Btn",
                "Ff" => FLAG_RADIO,
                "T" => pdfdoc::text_string("выбор"),
                "V" => "Off",
                "Kids" => vec![Object::Reference(first_id), Object::Reference(second_id)],
            }),
        );
        for (id, state, y) in [(first_id, "1", 60), (second_id, "2", 80)] {
            doc.objects.insert(
                id,
                Object::Dictionary(dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Widget",
                    "Parent" => group_id,
                    "Rect" => vec![10.into(), y.into(), 25.into(), (y + 15).into()],
                    "AS" => "Off",
                    "AP" => dictionary! {
                        "N" => dictionary! { state => Object::Null, "Off" => Object::Null },
                    },
                }),
            );
        }
        let acro = doc.add_object(dictionary! { "Fields" => vec![Object::Reference(group_id)] });
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "AcroForm" => acro,
        });
        doc.trailer.set("Root", catalog_id);
        (doc, group_id, first_id, second_id)
    }

    fn widget_of(doc: &Document, kind: FormFieldKind) -> Widget {
        collect(doc)
            .into_iter()
            .find(|widget| widget.kind == kind)
            .expect("поле нужного вида")
    }

    #[test]
    fn fields_come_with_geometry_and_kind() {
        let doc = form_doc();
        let widgets = collect(&doc);
        assert_eq!(widgets.len(), 2);

        let text = widgets
            .iter()
            .find(|widget| widget.kind == FormFieldKind::Text)
            .expect("текстовое поле");
        assert_eq!(text.name, "имя");
        assert_eq!(text.page, 0);
        assert_eq!(text.rect, [10.0, 100.0, 110.0, 120.0]);
        assert_eq!(text.font_size, 10.0);
        assert!(!text.multiline);

        let check = widgets
            .iter()
            .find(|widget| widget.kind == FormFieldKind::Checkbox)
            .expect("флажок");
        assert_eq!(check.on_state, "Yes");
        assert_eq!(check.value, "Off");
    }

    /// Документ с выпадающим списком: у вариантов экспортное значение и подпись.
    fn choice_doc() -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let field_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Annots" => vec![Object::Reference(field_id)],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        doc.objects.insert(
            field_id,
            Object::Dictionary(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Ch",
                "T" => pdfdoc::text_string("решение"),
                "Rect" => vec![10.into(), 100.into(), 110.into(), 120.into()],
                "V" => pdfdoc::text_string("2"),
                "Opt" => vec![
                    Object::Array(vec![pdfdoc::text_string("1"), pdfdoc::text_string("Да")]),
                    Object::Array(vec![pdfdoc::text_string("2"), pdfdoc::text_string("Нет")]),
                ],
            }),
        );
        let acro = doc.add_object(dictionary! { "Fields" => vec![Object::Reference(field_id)] });
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "AcroForm" => acro,
        });
        doc.trailer.set("Root", catalog_id);
        (doc, field_id)
    }

    #[test]
    fn a_choice_shows_its_label_and_stores_its_export_value() {
        let (mut doc, field_id) = choice_doc();
        let widget = widget_of(&doc, FormFieldKind::Choice);
        assert_eq!(widget.value, "2", "в файле лежит экспортное значение");

        let dto = widget.to_dto();
        assert_eq!(dto.value, "Нет", "человеку показываем подпись");
        assert_eq!(dto.options, ["Да", "Нет"]);

        apply(
            &mut doc,
            &[FormValue {
                id: id_of(widget.id),
                value: "Да".into(),
            }],
        )
        .expect("запись");

        let dict = doc.get_dictionary(field_id).expect("поле");
        let stored = lopdf::decode_text_string(dict.get(b"V").expect("значение")).expect("декодировать");
        assert_eq!(stored, "1", "в файл уходит экспортное значение");
    }
    #[test]
    fn a_written_value_gets_its_appearance() {
        let mut doc = form_doc();
        let text = widget_of(&doc, FormFieldKind::Text);
        let applied = apply(
            &mut doc,
            &[FormValue {
                id: id_of(text.id),
                value: "Иван Петров".into(),
            }],
        )
        .expect("записать значение");
        assert_eq!(applied, 1);

        let dict = doc.get_dictionary(text.id).expect("виджет");
        assert_eq!(
            lopdf::decode_text_string(dict.get(b"V").expect("значение")).expect("декодировать"),
            "Иван Петров"
        );

        let normal = dict
            .get(b"AP")
            .expect("внешний вид")
            .as_dict()
            .expect("словарь")
            .get(b"N")
            .expect("обычный вид")
            .as_reference()
            .expect("ссылка на поток");
        let stream = doc.get_object(normal).expect("поток").as_stream().expect("поток");
        assert_eq!(
            stream.dict.get(b"BBox").expect("рамка").as_array().expect("массив").len(),
            4
        );
        let fonts = stream
            .dict
            .get(b"Resources")
            .expect("ресурсы")
            .as_dict()
            .expect("словарь")
            .get(b"Font")
            .expect("шрифты")
            .as_dict()
            .expect("словарь");
        assert!(fonts.get(b"F1").is_ok(), "шрифт не подключён");
        let content = &stream.content;
        assert!(content.windows(2).any(|pair| pair == b"BT"), "нет начала текстового блока");
        assert!(content.windows(2).any(|pair| pair == b"ET"), "нет конца текстового блока");
        assert!(content.windows(2).any(|pair| pair == b"Tf"), "кегль не задан");
        assert!(
            content.windows(2).any(|pair| pair == b"Tj" || pair == b"TJ"),
            "строка не нарисована"
        );
    }

    #[test]
    fn a_checkbox_gets_a_tick_and_an_on_state() {
        let mut doc = form_doc();
        let check = widget_of(&doc, FormFieldKind::Checkbox);
        apply(
            &mut doc,
            &[FormValue {
                id: id_of(check.id),
                value: "Yes".into(),
            }],
        )
        .expect("включить флажок");

        let dict = doc.get_dictionary(check.id).expect("виджет");
        assert_eq!(dict.get(b"AS").expect("состояние").as_name().expect("имя"), b"Yes");
        assert_eq!(dict.get(b"V").expect("значение").as_name().expect("имя"), b"Yes");
        let states = dict
            .get(b"AP")
            .expect("внешний вид")
            .as_dict()
            .expect("словарь")
            .get(b"N")
            .expect("обычный вид")
            .as_dict()
            .expect("состояния");
        assert!(states.get(b"Yes").is_ok(), "нет состояния «включено»");
        assert!(states.get(b"Off").is_ok(), "нет состояния «выключено»");
    }

    #[test]
    fn a_radio_group_switches_its_children() {
        let (mut doc, group_id, first_id, second_id) = radio_doc();
        let second = collect(&doc)
            .into_iter()
            .find(|widget| widget.id == second_id)
            .expect("второй переключатель");
        assert_eq!(second.kind, FormFieldKind::Radio);
        assert_eq!(second.on_state, "2");

        apply(
            &mut doc,
            &[FormValue {
                id: id_of(second_id),
                value: "2".into(),
            }],
        )
        .expect("выбрать переключатель");

        assert_eq!(
            doc.get_dictionary(group_id)
                .expect("группа")
                .get(b"V")
                .expect("значение")
                .as_name()
                .expect("имя"),
            b"2"
        );
        assert_eq!(
            doc.get_dictionary(first_id)
                .expect("первый")
                .get(b"AS")
                .expect("состояние")
                .as_name()
                .expect("имя"),
            b"Off"
        );
        assert_eq!(
            doc.get_dictionary(second_id)
                .expect("второй")
                .get(b"AS")
                .expect("состояние")
                .as_name()
                .expect("имя"),
            b"2"
        );
    }

    #[test]
    fn a_read_only_field_is_left_alone() {
        let mut doc = form_doc();
        let text = widget_of(&doc, FormFieldKind::Text);
        doc.get_dictionary_mut(text.id)
            .expect("виджет")
            .set("Ff", FLAG_READ_ONLY);
        let applied = apply(
            &mut doc,
            &[FormValue {
                id: id_of(text.id),
                value: "Иван".into(),
            }],
        )
        .expect("записать значение");
        assert_eq!(applied, 0);
        assert!(doc.get_dictionary(text.id).expect("виджет").get(b"V").is_err());
    }

    #[test]
    fn a_long_value_is_shrunk_to_fit() {
        let mut doc = form_doc();
        let text = widget_of(&doc, FormFieldKind::Text);
        let long = "Слишком длинное значение, которое не поместится в узкое поле";
        apply(
            &mut doc,
            &[FormValue {
                id: id_of(text.id),
                value: long.into(),
            }],
        )
        .expect("записать значение");
        let dict = doc.get_dictionary(text.id).expect("виджет");
        assert_eq!(
            lopdf::decode_text_string(dict.get(b"V").expect("значение")).expect("декодировать"),
            long,
            "значение обрезано"
        );
    }

    #[test]
    fn need_appearances_is_dropped_after_writing() {
        let mut doc = form_doc();
        let text = widget_of(&doc, FormFieldKind::Text);
        apply(
            &mut doc,
            &[FormValue {
                id: id_of(text.id),
                value: "Иван".into(),
            }],
        )
        .expect("записать значение");
        let (_, acro) = acroform_of(&doc).expect("форма");
        assert!(acro.get(b"NeedAppearances").is_err());
        assert!(acro.get(b"DR").is_ok(), "шрифт по умолчанию не прописан");
    }
}
