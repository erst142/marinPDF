//! Запись разметки в документ: подсветка, подчёркивание, заметки, карандаш и
//! цензурирование выделенных областей.
//!
//! ## Почему содержимое страницы, а не аннотации
//!
//! PDFium умеет создавать настоящие аннотации (`/Highlight`, `/Ink`), и это
//! выглядит правильнее: разметку потом можно было бы двигать и удалять в любом
//! просмотрщике. Но у аннотаций есть цена — их **видно не везде**: печать без
//! пометок, конвертеры и часть мобильных читалок их игнорируют, а пользователь
//! получает файл, в котором подсветка исчезла.
//!
//! Здесь разметка рисуется прямо в содержимое страницы теми же средствами, что
//! водяные знаки и текстовый слой распознавания: `lopdf` плюс `/ExtGState` для
//! прозрачности. Результат виден везде и одинаково, а редактируемость мы
//! сохраняем иначе — до нажатия «Применить» разметка живёт в интерфейсе, где её
//! можно двигать и отменять сколько угодно.
//!
//! ## Цензурирование — настоящее
//!
//! Чёрный прямоугольник поверх текста ничего не скрывает: текст остаётся в
//! файле и достаётся выделением, поиском или простым `pdftotext`. Поэтому перед
//! рисованием плашки текстовые объекты под ней **снимаются со страницы**
//! движком PDFium — тем же приёмом, что в переводчике и в шредере данных.
//!
//! Аннотации, задетые плашкой, снимаются тоже, вместе с полями формы: их
//! рисуют поверх содержимого, и заметка над замазанным словом так и висела бы
//! на чёрном прямоугольнике (`privacy::remove_annotations_in_zones`).
//!
//! ## Система координат
//!
//! Интерфейс присылает координаты так, как их видит: начало в левом верхнем
//! углу страницы, ось Y вниз. У PDF начало в левом нижнем углу и ось Y вверх, а
//! у повёрнутых страниц ещё и оси переставлены местами. Пересчёт живёт в одной
//! функции [`display_to_pdf`] — единственное место, где эту путаницу нужно
//! держать в голове.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use lopdf::content::{Content, Operation};
use lopdf::{Object, ObjectId};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::TextFont;
use crate::util;

// ---------------------------------------------------------------------------
// Модель разметки
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarkupKind {
    Highlight,
    Underline,
    Strikeout,
    /// Текстовая заметка на подложке.
    Note,
    /// Карандаш: набор ломаных.
    Ink,
    /// Замазать и убрать текст под плашкой.
    Redact,
    /// Прямоугольник с контуром и заливкой.
    Rect,
    /// Круг (эллипс), вписанный в рамку.
    Ellipse,
}

/// Прямоугольник в координатах интерфейса: начало — левый верхний угол.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkupRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct MarkupPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkupItem {
    pub kind: MarkupKind,
    pub page: u32,
    /// Идентификатор элемента — метка записанного потока.
    ///
    /// По ней разметку можно снять потом: ластик убирает и то, что уже
    /// записано в файл. Без метки поток неотличим от исходного содержимого
    /// страницы, и снять его нечем.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub rects: Vec<MarkupRect>,
    #[serde(default)]
    pub strokes: Vec<Vec<MarkupPoint>>,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default = "default_width")]
    pub width: f32,
    /// Цвет заливки фигуры. Пустое слово и `transparent` — без заливки.
    #[serde(default)]
    pub fill: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub font_size: Option<f32>,
    /// Цвет букв заметки. `color` при этом остаётся цветом подложки.
    #[serde(default)]
    pub text_color: Option<String>,
    /// Начертание заметки: гарнитура плюс жирный и курсив —
    /// `sans`, `serif-bold`, `mono-bold-italic` и так далее.
    #[serde(default)]
    pub font_family: Option<String>,
    /// Выравнивание строк заметки: `left`, `center`, `right`.
    #[serde(default)]
    pub align: Option<String>,
    /// Межстрочный интервал долями кегля: 1.0 — строки вплотную.
    #[serde(default)]
    pub line_height: Option<f32>,
}

/// Выравнивание строк внутри рамки заметки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
}

impl TextAlign {
    fn parse(value: &str) -> TextAlign {
        match value.trim().to_ascii_lowercase().as_str() {
            "center" | "centre" => TextAlign::Center,
            "right" | "end" => TextAlign::Right,
            _ => TextAlign::Left,
        }
    }

    /// Отступ строки от левого края рамки.
    ///
    /// Считается по фактической ширине строки в её шрифте — иначе выравнивание
    /// по центру и по правому краю разъедется на первом же кириллическом
    /// тексте, где ширины символов не равны латинским.
    fn offset(self, available: f32, line: f32) -> f32 {
        match self {
            TextAlign::Left => 0.0,
            TextAlign::Center => ((available - line) / 2.0).max(0.0),
            TextAlign::Right => (available - line).max(0.0),
        }
    }
}

impl MarkupItem {
    /// Шрифт заметки по имени: установленный (`Times New Roman|bold`) или
    /// обобщённый (`serif-bold`). Незнакомое имя молча даёт рубленый — это
    /// решает [`TextFont::load_named`].
    ///
    /// Ключом служит само имя, а не [`crate::textfont::FontFamily`]: две заметки, набранные
    /// Arial и Verdana, — это два разных шрифта в файле, хотя обобщённая
    /// гарнитура у них одна.
    fn note_font(&self) -> String {
        self.font_family
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("sans")
            .to_string()
    }

    /// Просят ли заметку без подложки.
    ///
    /// Пишут поверх свободного места или поверх картинки — цветной
    /// прямоугольник там только мешает. Слово приходит из интерфейса как есть.
    fn transparent_background(&self) -> bool {
        is_no_fill(&self.color)
    }

    fn note_align(&self) -> TextAlign {
        self.align.as_deref().map(TextAlign::parse).unwrap_or_default()
    }

    /// Межстрочный интервал. По умолчанию — как в текстовых редакторах.
    fn note_line_height(&self) -> f32 {
        self.line_height.unwrap_or(1.25).clamp(0.8, 3.0)
    }

    /// Цвет букв. По умолчанию тёмно-серый: цвет подложки выбирает
    /// пользователь, и угадывать читаемость за него мы не будем.
    fn note_text_color(&self) -> Rgb {
        self.text_color
            .as_deref()
            .map(Rgb::parse)
            .unwrap_or(Rgb {
                r: 0.1,
                g: 0.1,
                b: 0.1,
            })
    }
}

fn default_color() -> String {
    "#ffd400".into()
}
fn default_width() -> f32 {
    2.0
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkupReport {
    pub outcome: OpOutcome,
    pub applied: u32,
    /// Сколько текстовых объектов убрано цензурированием.
    pub text_removed: u32,
    /// Аннотации под плашками цензуры: поверх плашки они остались бы видны.
    pub annotations_removed: u32,
    /// Поля формы под плашками — вместе со значением.
    pub fields_removed: u32,
}

// ---------------------------------------------------------------------------
// Координаты
// ---------------------------------------------------------------------------

/// Переводит точку из системы интерфейса в пользовательское пространство PDF.
///
/// `dx`, `dy` отсчитываются от левого верхнего угла **видимой** страницы —
/// той, что показана на экране с учётом `/Rotate`. Именно в этих координатах
/// работают и растровый просмотр, и текстовый слой выделения.
pub fn display_to_pdf(area: Rect, rotation: i64, dx: f32, dy: f32) -> (f32, f32) {
    match pdfdoc::normalize_rotation(rotation) {
        90 => (area.x0 + dy, area.y0 + dx),
        180 => (area.x1 - dx, area.y0 + dy),
        270 => (area.x1 - dy, area.y1 - dx),
        _ => (area.x0 + dx, area.y1 - dy),
    }
}

/// Прямоугольник интерфейса → прямоугольник страницы.
///
/// Считаем по двум противоположным углам и берём охватывающую рамку: на
/// повёрнутых страницах ширина и высота меняются местами, и складывать
/// `left + width` в исходной системе нельзя.
pub(crate) fn rect_to_pdf(area: Rect, rotation: i64, rect: MarkupRect) -> Rect {
    let (ax, ay) = display_to_pdf(area, rotation, rect.left, rect.top);
    let (bx, by) = display_to_pdf(area, rotation, rect.left + rect.width, rect.top + rect.height);
    Rect::new(ax.min(bx), ay.min(by), ax.max(bx), ay.max(by))
}

// ---------------------------------------------------------------------------
// Снятие разметки
// ---------------------------------------------------------------------------

/// Метка потока содержимого для элемента разметки.
///
/// Метка — это имя объекта PDF, поэтому в ней не может быть пробелов и
/// разделителей: приводим идентификатор к безопасному виду. Один и тот же
/// идентификатор даёт одну и ту же метку и при записи, и при снятии — иначе
/// снять записанное было бы нечем.
fn mark_of(item: &MarkupItem) -> String {
    match item.id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => sanitize_mark(id),
        // Без идентификатора элемент всё равно пишется, но снять его потом
        // нельзя: метка неизвестна. Такое бывает только в вызовах из ядра.
        //
        // Счётчик — общий на процесс, а не на вызов: две записи подряд
        // начали бы с одного и того же номера, и метка второго элемента
        // совпала бы с меткой первого из предыдущей записи. Снятие по такой
        // метке убрало бы чужой элемент.
        None => format!("MPX{}", MARK_COUNTER.fetch_add(1, Ordering::Relaxed)),
    }
}

/// Счётчик меток для элементов без идентификатора.
static MARK_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Имя объекта PDF из произвольного идентификатора.
fn sanitize_mark(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "MP".to_string()
    } else {
        out
    }
}

/// Метка записанного элемента разметки: страница и идентификатор.
///
/// Идентификатор — тот же, что прислал интерфейс: по нему поток содержимого
/// ищется в странице и убирается оттуда.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkupMark {
    pub page: u32,
    pub id: String,
}

/// Снимает записанную разметку.
///
/// Разметка лежит в содержимом страницы отдельными помеченными потоками, и
/// снятие — это удаление этих потоков из массива `/Contents`. Исходное
/// содержимое страницы остаётся на месте.
///
/// Возвращает, сколько потоков убрано. Цензурирование снять нельзя: текст
/// под плашкой уже удалён из документа, и вернуть его нечем.
pub fn remove(
    source: &SourceRef,
    marks: &[MarkupMark],
    output: &Path,
) -> AppResult<usize> {
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    let mut removed = 0;
    for mark in marks {
        let Some(page_id) = page_ids.get((mark.page.max(1) - 1) as usize).copied() else {
            continue;
        };
        let wanted = vec![sanitize_mark(&mark.id)];
        removed += pdfdoc::remove_marked(&mut doc, page_id, &wanted)?;
    }
    pdfdoc::save(&mut doc, output)?;
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Отрисовка
// ---------------------------------------------------------------------------

fn name(value: &str) -> Object {
    Object::Name(value.as_bytes().to_vec())
}

fn fill_color(ops: &mut Vec<Operation>, color: Rgb) {
    ops.push(Operation::new(
        "rg",
        vec![
            Object::Real(color.r),
            Object::Real(color.g),
            Object::Real(color.b),
        ],
    ));
}

/// Цвет, которым ничего не заливают.
///
/// Интерфейс шлёт это слово для «нет заливки». Разбирать его как цвет нельзя:
/// `Rgb::parse` на неизвестном слове даёт чёрный, и прозрачная подсветка
/// превратилась бы в чёрную плашку поверх текста.
pub fn is_no_fill(color: &str) -> bool {
    matches!(
        color.trim().to_ascii_lowercase().as_str(),
        "" | "none" | "transparent"
    )
}

fn stroke_color(ops: &mut Vec<Operation>, color: Rgb) {
    ops.push(Operation::new(
        "RG",
        vec![
            Object::Real(color.r),
            Object::Real(color.g),
            Object::Real(color.b),
        ],
    ));
}

/// Контур прямоугольника без закраски: оператор краски выбирает вызывающий.
fn rectangle_path(ops: &mut Vec<Operation>, rect: Rect) {
    ops.push(Operation::new(
        "re",
        vec![
            Object::Real(rect.x0),
            Object::Real(rect.y0),
            Object::Real(rect.width()),
            Object::Real(rect.height()),
        ],
    ));
}

fn rectangle(ops: &mut Vec<Operation>, rect: Rect) {
    rectangle_path(ops, rect);
    ops.push(Operation::new("f", vec![]));
}

/// Эллипс, вписанный в прямоугольник: четыре кривые Безье.
///
/// Управляющая точка отстоит от конца дуги на `4/3·(√2−1)` — этого хватает,
/// чтобы отклонение от настоящего круга было меньше сотой доли процента.
fn ellipse_path(ops: &mut Vec<Operation>, rect: Rect) {
    const KAPPA: f32 = 0.552_284_8;
    let cx = (rect.x0 + rect.x1) / 2.0;
    let cy = (rect.y0 + rect.y1) / 2.0;
    let rx = rect.width() / 2.0;
    let ry = rect.height() / 2.0;
    let curve = |ops: &mut Vec<Operation>, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32| {
        ops.push(Operation::new(
            "c",
            vec![
                Object::Real(x1),
                Object::Real(y1),
                Object::Real(x2),
                Object::Real(y2),
                Object::Real(x),
                Object::Real(y),
            ],
        ));
    };
    ops.push(Operation::new(
        "m",
        vec![Object::Real(cx + rx), Object::Real(cy)],
    ));
    curve(ops, cx + rx, cy + ry * KAPPA, cx + rx * KAPPA, cy + ry, cx, cy + ry);
    curve(ops, cx - rx * KAPPA, cy + ry, cx - rx, cy + ry * KAPPA, cx - rx, cy);
    curve(ops, cx - rx, cy - ry * KAPPA, cx - rx * KAPPA, cy - ry, cx, cy - ry);
    curve(ops, cx + rx * KAPPA, cy - ry, cx + rx, cy - ry * KAPPA, cx + rx, cy);
    ops.push(Operation::new("h", vec![]));
}

/// Насколько прозрачна разметка этого рода.
///
/// Маркер обязан просвечивать — иначе он закрасит текст вместо того, чтобы его
/// выделить. Плашка цензуры, наоборот, обязана быть непрозрачной.
fn alpha_for(kind: MarkupKind) -> f32 {
    match kind {
        MarkupKind::Highlight => 0.38,
        MarkupKind::Note => 0.92,
        _ => 1.0,
    }
}

// ---------------------------------------------------------------------------
// Применение
// ---------------------------------------------------------------------------

/// Записывает разметку в документ.
pub fn apply(source: &SourceRef, items: &[MarkupItem], output: &Path) -> AppResult<MarkupReport> {
    let timer = Timer::start();
    if items.is_empty() {
        return Err(AppError::msg("Разметки нет — записывать нечего"));
    }

    let input = source.as_path();
    let staging = util::scratch_dir("markup")?;

    let result = (|| -> AppResult<MarkupReport> {
        // --- Шаг 1: цензурирование действительно убирает текст ---
        let redactions: Vec<&MarkupItem> = items
            .iter()
            .filter(|item| item.kind == MarkupKind::Redact)
            .collect();

        let mut erased = crate::ops::privacy::EraseStats::default();
        let mut annotations = crate::ops::privacy::AnnotationStats::default();
        // Защиту документа на этом шаге держит движок: она попадает в
        // отчёт операции отдельной заметкой.
        let mut protected_by_engine = false;
        let working = if redactions.is_empty() {
            input.to_path_buf()
        } else {
            let stripped = staging.join("stripped.pdf");
            (erased, annotations, protected_by_engine) =
                strip_under_redactions(&input, source.password(), &redactions, &stripped)?;
            stripped
        };

        // --- Шаг 2: рисуем разметку ---
        // Пароль передаётся только на первом чтении: после снятия текста файл
        // сохраняется уже расшифрованным.
        let password = if redactions.is_empty() {
            source.password()
        } else {
            None
        };
        let mut doc = pdfdoc::load(working.as_path(), password)?;
        let page_ids = pdfdoc::page_ids(&doc);
        let total = page_ids.len() as u32;

        // Шрифты заметок: своё начертание на каждое, которое встретилось.
        // Каждый узнаёт свой набор символов до внедрения — подмножество
        // собирается по факту использования, а не «вся кириллица на всякий
        // случай».
        // Шрифт выбирается по всем заметкам начертания сразу: под иероглифы
        // нужен свой, у Arial и Times их нет.
        let notes: Vec<(String, &str)> = items
            .iter()
            .filter(|item| item.kind == MarkupKind::Note)
            .filter_map(|item| {
                let text = item.text.as_deref().filter(|t| !t.trim().is_empty())?;
                Some((item.note_font(), text))
            })
            .collect();
        let mut texts: HashMap<&str, String> = HashMap::new();
        for (family, text) in &notes {
            texts.entry(family.as_str()).or_default().push_str(text);
        }
        let mut fonts: HashMap<String, TextFont> = texts
            .iter()
            .map(|(family, text)| (family.to_string(), TextFont::load_named_for(family, text)))
            .collect();
        for (family, text) in &notes {
            fonts.get_mut(family).expect("шрифт подобран выше").prepare(text);
        }
        let mut installed: HashMap<String, ObjectId> = HashMap::new();
        for (family, font) in &fonts {
            installed.insert(family.clone(), font.install(&mut doc)?);
        }

        let mut by_page: HashMap<u32, Vec<&MarkupItem>> = HashMap::new();
        for item in items {
            if item.page == 0 || item.page > total {
                continue;
            }
            by_page.entry(item.page).or_default().push(item);
        }
        if by_page.is_empty() {
            return Err(AppError::msg(
                "Вся разметка указывает на страницы, которых в документе нет",
            ));
        }

        let mut applied = 0u32;
        for (number, page_items) in by_page {
            let page_id = page_ids[(number - 1) as usize];
            let area = pdfdoc::visible_box(&doc, page_id);
            let rotation = pdfdoc::page_rotation(&doc, page_id);

            // Имя ресурса раздаётся по странице: свободное имя на одной
            // странице может быть занято на другой. Добавляем сразу после
            // выдачи — следующий вызов уже видит занятое.
            let mut font_names: HashMap<String, String> = HashMap::new();
            for (family, id) in &installed {
                let generated = pdfdoc::free_resource_name(&doc, page_id, "Font", "MPMK");
                pdfdoc::add_page_resource(&mut doc, page_id, "Font", &generated, *id)?;
                font_names.insert(family.clone(), generated);
            }

            // Первый элемент ложится через `overlay`: исходное содержимое
            // страницы при этом оборачивается в `q`/`Q`, и наша графика не
            // наследует её незакрытые трансформации. Остальные идут следом, каждый
            // своим потоком — по метке любой из них потом можно снять отдельно.
            let mut first = true;
            for item in page_items {
                // Каждый элемент — отдельный поток содержимого с меткой: по
                // метке его потом можно снять (ластик убирает и записанное).
                let mut ops: Vec<Operation> = Vec::new();
                let color = Rgb::parse(&item.color);
                // Заметка без подложки не должна быть ещё и полупрозрачной:
                // гасить нечего, а текст обязан остаться плотным.
                let alpha = if item.kind == MarkupKind::Note && item.transparent_background() {
                    1.0
                } else {
                    alpha_for(item.kind)
                };

                // Состояние прозрачности регистрируется на страницу, а не на
                // каждый элемент: одинаковых значений в разметке много.
                ops.push(Operation::new("q", vec![]));
                if alpha < 0.999 {
                    let gs = pdfdoc::add_alpha_state(&mut doc, page_id, alpha)?;
                    ops.push(Operation::new("gs", vec![name(&gs)]));
                }

                match item.kind {
                    MarkupKind::Highlight | MarkupKind::Redact => {
                        // Прозрачная заливка — это её отсутствие, а не чёрный
                        // прямоугольник: иначе «снять выделение» превратилось бы
                        // в замазывание текста.
                        if is_no_fill(&item.color) {
                            ops.push(Operation::new("Q", vec![]));
                            continue;
                        }
                        fill_color(&mut ops, color);
                        for rect in &item.rects {
                            rectangle(&mut ops, rect_to_pdf(area, rotation, *rect));
                        }
                    }
                    MarkupKind::Underline | MarkupKind::Strikeout => {
                        if is_no_fill(&item.color) {
                            ops.push(Operation::new("Q", vec![]));
                            continue;
                        }
                        fill_color(&mut ops, color);
                        for rect in &item.rects {
                            let box_rect = rect_to_pdf(area, rotation, *rect);
                            let thickness = (box_rect.height() * 0.08).clamp(0.5, 2.0);
                            // Подчёркивание идёт под строкой, зачёркивание —
                            // по её середине.
                            let y = if item.kind == MarkupKind::Underline {
                                box_rect.y0
                            } else {
                                box_rect.y0 + box_rect.height() * 0.45
                            };
                            rectangle(
                                &mut ops,
                                Rect::new(box_rect.x0, y, box_rect.x1, y + thickness),
                            );
                        }
                    }
                    MarkupKind::Ink => {
                        if is_no_fill(&item.color) {
                            ops.push(Operation::new("Q", vec![]));
                            continue;
                        }
                        stroke_color(&mut ops, color);
                        ops.push(Operation::new("w", vec![Object::Real(item.width.max(0.2))]));
                        // Скруглённые концы и стыки: иначе быстрый росчерк
                        // выглядит рубленой ломаной.
                        ops.push(Operation::new("J", vec![Object::Integer(1)]));
                        ops.push(Operation::new("j", vec![Object::Integer(1)]));
                        for stroke in &item.strokes {
                            for (index, point) in stroke.iter().enumerate() {
                                let (x, y) = display_to_pdf(area, rotation, point.x, point.y);
                                ops.push(Operation::new(
                                    if index == 0 { "m" } else { "l" },
                                    vec![Object::Real(x), Object::Real(y)],
                                ));
                            }
                            if stroke.len() > 1 {
                                ops.push(Operation::new("S", vec![]));
                            }
                        }
                    }
                    MarkupKind::Rect | MarkupKind::Ellipse => {
                        let Some(rect) = item.rects.first() else {
                            ops.push(Operation::new("Q", vec![]));
                            continue;
                        };
                        let box_rect = rect_to_pdf(area, rotation, *rect);
                        let round = item.kind == MarkupKind::Ellipse;
                        // Заливка ложится под контур: сначала красим, потом
                        // обводим, иначе заливка закрыла бы половину линии.
                        if let Some(fill) = item.fill.as_deref().filter(|value| !is_no_fill(value)) {
                            fill_color(&mut ops, Rgb::parse(fill));
                            if round {
                                ellipse_path(&mut ops, box_rect);
                            } else {
                                rectangle_path(&mut ops, box_rect);
                            }
                            ops.push(Operation::new("f", vec![]));
                        }
                        if !is_no_fill(&item.color) {
                            stroke_color(&mut ops, color);
                            ops.push(Operation::new("w", vec![Object::Real(item.width.max(0.2))]));
                            // У прямоугольника углы острые, как на экране; у
                            // круга стык не виден вовсе.
                            ops.push(Operation::new("J", vec![Object::Integer(1)]));
                            ops.push(Operation::new(
                                "j",
                                vec![Object::Integer(if round { 1 } else { 0 })],
                            ));
                            if round {
                                ellipse_path(&mut ops, box_rect);
                            } else {
                                rectangle_path(&mut ops, box_rect);
                            }
                            ops.push(Operation::new("S", vec![]));
                        }
                    }
                    MarkupKind::Note => {
                        let Some(text) = item.text.as_deref().filter(|t| !t.trim().is_empty())
                        else {
                            ops.push(Operation::new("Q", vec![]));
                            continue;
                        };
                        let Some(rect) = item.rects.first() else {
                            ops.push(Operation::new("Q", vec![]));
                            continue;
                        };
                        let box_rect = rect_to_pdf(area, rotation, *rect);
                        let size = item.font_size.unwrap_or(11.0).max(4.0);
                        let family = item.note_font();

                        // Подложка: без неё светлая заметка теряется на белой
                        // странице, а тёмная — на чёрной картинке. Но выбор
                        // «без подложки» — осознанный, и тогда её нет.
                        if !item.transparent_background() {
                            fill_color(&mut ops, color);
                            rectangle(&mut ops, box_rect);
                        }

                        if let (Some(font_name), Some(font)) =
                            (font_names.get(&family), fonts.get(&family))
                        {
                            ops.push(Operation::new("BT", vec![]));
                            fill_color(&mut ops, item.note_text_color());
                            ops.push(Operation::new(
                                "Tf",
                                vec![name(font_name), Object::Real(size)],
                            ));
                            let padding = size * 0.35;
                            let available = box_rect.width() - padding * 2.0;
                            let align = item.note_align();
                            let step = size * item.note_line_height();
                            let mut baseline = box_rect.y1 - padding - font.ascent(size);
                            for line in wrap_note(text, font, size, available) {
                                if baseline < box_rect.y0 {
                                    break;
                                }
                                let offset = align.offset(available, font.width(&line, size));
                                ops.push(Operation::new(
                                    "Tm",
                                    vec![
                                        Object::Real(1.0),
                                        Object::Real(0.0),
                                        Object::Real(0.0),
                                        Object::Real(1.0),
                                        Object::Real(box_rect.x0 + padding + offset),
                                        Object::Real(baseline),
                                    ],
                                ));
                                ops.extend(font.show(&line, size));
                                baseline -= step;
                            }
                            ops.push(Operation::new("ET", vec![]));
                        }
                    }
                }

                ops.push(Operation::new("Q", vec![]));

                // Элемент пишется отдельным потоком с меткой: по метке его
                // потом можно снять ластиком, не трогая остальные.
                let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
                let mark = mark_of(item);
                if first {
                    pdfdoc::overlay_marked(&mut doc, page_id, bytes, &mark)?;
                    first = false;
                } else {
                    pdfdoc::append_marked(&mut doc, page_id, bytes, &mark)?;
                }
                applied += 1;
            }
        }
        pdfdoc::save(&mut doc, output)?;

        let mut outcome = OpOutcome::single(output, total, timer.ms())
            .note(format!("Записано элементов разметки: {applied}"));
        if protected_by_engine {
            outcome = outcome.note(crate::ops::NOTE_PROTECTION_BY_ENGINE);
        }
        let text_removed = erased.removed;
        if erased.removed + erased.rewritten + erased.patched > 0 {
            outcome = outcome.note(format!(
                "Под плашками цензуры: снято объектов {}, пересобрано {}, заменено картинкой {}",
                erased.removed, erased.rewritten, erased.patched
            ));
        }
        for note in annotations.notes() {
            outcome = outcome.note(note);
        }

        Ok(MarkupReport {
            outcome,
            applied,
            text_removed,
            annotations_removed: annotations.removed,
            fields_removed: annotations.fields,
        })
    })();

    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Перенос текста заметки по словам.
///
/// Явные переводы строки сохраняются: человек набирал текст в рамке на
/// странице и разбил его на абзацы сам — склеивать их обратно значит выбросить
/// его работу. Внутри абзаца строки переносятся по ширине рамки.
fn wrap_note(text: &str, font: &TextFont, size: f32, width: f32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        if paragraph.trim().is_empty() {
            // Пустая строка — это осознанный отступ между абзацами.
            lines.push(String::new());
            continue;
        }
        // Перенос — общий для всего, что набирает текст: у иероглифов
        // пробелов нет, и словный перенос держал бы абзац одной строкой.
        lines.extend(font.wrap(paragraph, size, width));
    }
    lines
}

/// Снимает текст, попавший под плашки цензуры.
///
/// ## Почему это не «удалить объекты, задевшие рамку»
///
/// Раньше здесь удалялся **весь** текстовый объект, чья рамка пересекла зону.
/// Один объект в PDF — это обычно целая строка, а то и абзац: пользователь
/// закрашивал одно слово, а вместе с ним со страницы пропадала строка
/// целиком. Теперь работа идёт посимвольно и общим с анонимизацией кодом:
/// уцелевшие фрагменты возвращаются на свои места тем же шрифтом, а там, где
/// шрифт-подмножество не справляется, ложится растровая заплатка. Разбор — в
/// [`crate::ops::privacy::erase_text_in_zones`].
///
/// Аннотации, задетые плашками, снимаются тоже: иначе заметка поверх
/// замазанного слова так и висела бы на чёрном прямоугольнике.
fn strip_under_redactions(
    input: &Path,
    password: Option<&str>,
    items: &[&MarkupItem],
    output: &Path,
) -> AppResult<(
    crate::ops::privacy::EraseStats,
    crate::ops::privacy::AnnotationStats,
    bool,
)> {
    use pdfium_render::prelude::*;

    // Границы страницы для пересчёта координат берём из lopdf: PDFium отдаёт
    // уже развёрнутый размер, а нам нужен исходный прямоугольник.
    let mut doc = pdfdoc::load(input, password)?;
    let geometry = pdfdoc::page_ids(&doc)
        .into_iter()
        .map(|id| (pdfdoc::visible_box(&doc, id), pdfdoc::page_rotation(&doc, id)))
        .collect::<Vec<_>>();

    let mut zones: HashMap<u32, Vec<Rect>> = HashMap::new();
    for item in items {
        let Some((area, rotation)) = geometry.get((item.page.max(1) - 1) as usize).copied() else {
            continue;
        };
        for rect in &item.rects {
            zones
                .entry(item.page)
                .or_default()
                .push(rect_to_pdf(area, rotation, *rect));
        }
    }

    // Аннотации поверх плашки видны и хранят свой текст отдельно от страницы.
    // Снимаем их до PDFium — почему, сказано у `remove_annotations_in_zones`.
    // Документ уже в памяти ради геометрии, так что копия пишется, только
    // если было что снимать.
    let annotations = crate::ops::privacy::remove_annotations_in_zones(&mut doc, &zones);
    let (engine_input, engine_password) = if annotations.is_empty() {
        (input.to_path_buf(), password)
    } else {
        let unannotated = output.with_file_name("unannotated.pdf");
        pdfdoc::save(&mut doc, &unannotated)?;
        (unannotated, None)
    };
    drop(doc);

    let document = crate::pdfium_engine::open(&engine_input, engine_password)?;
    let page_count = document.pages().len() as u32;
    let mut totals = crate::ops::privacy::EraseStats::default();

    for (number, rects) in &zones {
        if *number == 0 || *number > page_count {
            continue;
        }
        let mut page = document.pages().get((*number - 1) as i32)?;
        // По умолчанию движок перестраивает содержимое после каждой правки;
        // на странице с сотнями объектов это сотни лишних перестроений.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);

        // Разрешение заплатки — то же, в котором мы растеризуем страницы в
        // анонимизации: этого хватает, чтобы текст остался читаемым.
        let stats = crate::ops::privacy::erase_text_in_zones(&document, &mut page, rects, 200)?;
        totals.removed += stats.removed;
        totals.rewritten += stats.rewritten;
        totals.patched += stats.patched;

        page.regenerate_content()?;
    }

    let protected = crate::ops::save_pdfium(&document, output)?;
    Ok((totals, annotations, protected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::textfont::FontFamily;

    const AREA: Rect = Rect {
        x0: 0.0,
        y0: 0.0,
        x1: 200.0,
        y1: 400.0,
    };

    #[test]
    fn unrotated_page_flips_only_y() {
        // Левый верхний угол экрана — левый верхний угол страницы.
        assert_eq!(display_to_pdf(AREA, 0, 0.0, 0.0), (0.0, 400.0));
        // Правый нижний.
        assert_eq!(display_to_pdf(AREA, 0, 200.0, 400.0), (200.0, 0.0));
    }

    #[test]
    fn rotation_moves_the_origin_to_the_right_corner() {
        // При повороте на 90° по часовой стрелке левый нижний угол страницы
        // оказывается в левом верхнем углу экрана.
        assert_eq!(display_to_pdf(AREA, 90, 0.0, 0.0), (0.0, 0.0));
        // При 180° — правый верхний.
        assert_eq!(display_to_pdf(AREA, 180, 0.0, 0.0), (200.0, 0.0));
        // При 270° — правый верхний угол страницы.
        assert_eq!(display_to_pdf(AREA, 270, 0.0, 0.0), (200.0, 400.0));
    }

    #[test]
    fn rectangles_survive_rotation() {
        let rect = MarkupRect {
            left: 10.0,
            top: 20.0,
            width: 50.0,
            height: 30.0,
        };
        // На повёрнутой странице ширина и высота меняются местами — площадь
        // при этом обязана сохраниться.
        let straight = rect_to_pdf(AREA, 0, rect);
        let turned = rect_to_pdf(AREA, 90, rect);
        assert!((straight.width() * straight.height() - turned.width() * turned.height()).abs() < 0.01);
        assert!((turned.width() - rect.height).abs() < 0.01);
        assert!((turned.height() - rect.width).abs() < 0.01);
    }

    #[test]
    fn note_keeps_paragraphs_and_wraps_inside_them() {
        let font = TextFont::load(FontFamily::Sans);
        // Явные переводы строки — работа человека, их нельзя склеивать.
        let lines = wrap_note("первый абзац\n\nвторой абзац", &font, 10.0, 400.0);
        assert_eq!(lines.len(), 3, "получили: {lines:?}");
        assert!(lines[1].is_empty(), "пустая строка между абзацами обязана уцелеть");
    }

    #[test]
    fn alignment_shifts_the_line_inside_the_box() {
        // Слева — вплотную к краю, по центру — половина остатка, справа — весь.
        assert_eq!(TextAlign::Left.offset(100.0, 40.0), 0.0);
        assert_eq!(TextAlign::Center.offset(100.0, 40.0), 30.0);
        assert_eq!(TextAlign::Right.offset(100.0, 40.0), 60.0);
        // Строка шире рамки не должна уезжать за левый край.
        assert_eq!(TextAlign::Right.offset(50.0, 80.0), 0.0);
    }

    #[test]
    fn note_wraps_by_words() {
        let font = TextFont::load(FontFamily::Sans);
        let lines = wrap_note("одно два три четыре пять шесть", &font, 10.0, 60.0);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| !line.is_empty()));
    }

    #[test]
    fn highlight_is_translucent_but_redaction_is_not() {
        // Маркер обязан просвечивать, плашка цензуры — нет. Если перепутать,
        // цензура перестанет скрывать, а маркер закрасит текст.
        assert!(alpha_for(MarkupKind::Highlight) < 0.5);
        assert_eq!(alpha_for(MarkupKind::Redact), 1.0);
    }

    #[test]
    fn defaults_match_serde() {
        let item: MarkupItem =
            serde_json::from_str(r#"{"kind":"highlight","page":1}"#).unwrap();
        assert_eq!(item.color, default_color());
        assert_eq!(item.width, default_width());
        assert!(item.rects.is_empty());
    }
}
