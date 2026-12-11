//! Редактирование страниц: водяные знаки, нумерация, обрезка, наложение
//! текста, фигур и изображений.
//!
//! Всё рисование идёт через содержимое страницы (`content stream`) на `lopdf`.
//! Растеризация не применяется нигде: страница остаётся векторной, текст —
//! выделяемым и доступным для поиска, размер файла почти не растёт.

use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, ObjectId};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::ops::{progress, Anchor, BoxRect, OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::TextFont;
use crate::util;

// ---------------------------------------------------------------------------
// Общие помощники рисования
// ---------------------------------------------------------------------------

fn r(v: f32) -> Object {
    Object::Real(v)
}

fn name(v: &str) -> Object {
    Object::Name(v.as_bytes().to_vec())
}

/// Матрица текста, повёрнутого на `angle` градусов вокруг собственного центра,
/// с центром в точке `(cx, cy)`.
///
/// Оператор `Tm` задаётся как `[a b c d e f]`, где `(e, f)` — точка начала
/// базовой линии. Чтобы центр блока оказался ровно в `(cx, cy)`, начало
/// смещается на половину габаритов, повёрнутую той же матрицей.
fn centered_matrix(cx: f32, cy: f32, width: f32, height: f32, angle_deg: f32) -> Vec<Object> {
    let a = angle_deg.to_radians();
    let (sin, cos) = a.sin_cos();
    let hx = -width / 2.0;
    let hy = -height / 2.0;
    let tx = cx + hx * cos - hy * sin;
    let ty = cy + hx * sin + hy * cos;
    vec![r(cos), r(sin), r(-sin), r(cos), r(tx), r(ty)]
}

fn set_fill(ops: &mut Vec<Operation>, color: Rgb) {
    ops.push(Operation::new(
        "rg",
        vec![r(color.r), r(color.g), r(color.b)],
    ));
}

fn set_stroke(ops: &mut Vec<Operation>, color: Rgb) {
    ops.push(Operation::new(
        "RG",
        vec![r(color.r), r(color.g), r(color.b)],
    ));
}

/// Подготавливает шрифт: собирает все строки, которые предстоит нарисовать,
/// чтобы решить, нужно ли внедрение, и какие глифы включить в таблицу ширин.
///
/// Имя — как пришло из окна: установленный шрифт (`Times New Roman|bold`) или
/// обобщённая гарнитура (`serif-bold`). Под иероглифы шрифт подбирается по
/// самому тексту — у Arial и Times их нет.
fn prepare_font(name: &str, samples: &[&str]) -> TextFont {
    let mut font = TextFont::load_named_for(name, &samples.concat());
    for s in samples {
        font.prepare(s);
    }
    font
}

// ---------------------------------------------------------------------------
// Водяной знак
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkOptions {
    /// Текст знака. Взаимоисключим с `imagePath`.
    #[serde(default)]
    pub text: Option<String>,
    /// Путь к картинке (PNG с прозрачностью поддерживается).
    #[serde(default)]
    pub image_path: Option<String>,
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_gray")]
    pub color: String,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default = "default_rotation")]
    pub rotation: f32,
    #[serde(default)]
    pub anchor: Anchor,
    #[serde(default = "default_margin")]
    pub margin: f32,
    /// Для картинки: доля ширины страницы, которую займёт знак.
    #[serde(default = "default_scale")]
    pub scale: f32,
    /// Замостить всю страницу повторяющимся знаком.
    #[serde(default)]
    pub tile: bool,
    /// Разместить под содержимым страницы, а не поверх.
    #[serde(default)]
    pub behind: bool,
}

fn default_font_size() -> f32 {
    48.0
}
fn default_gray() -> String {
    "#808080".into()
}
fn default_opacity() -> f32 {
    0.25
}
fn default_rotation() -> f32 {
    45.0
}
fn default_margin() -> f32 {
    24.0
}
fn default_scale() -> f32 {
    0.5
}

pub fn watermark(
    source: &SourceRef,
    options: &WatermarkOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    watermark_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`watermark`] с отменой и ходом работы: флаг проверяется на границе страницы.
///
/// Остановленная операция не оставляет выходного файла: документ пишется
/// через временный файл и только после последней проверки.
pub fn watermark_watched(
    source: &SourceRef,
    options: &WatermarkOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    watch.check()?;
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let text = options.text.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let image_path = options
        .image_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if text.is_none() && image_path.is_none() {
        return Err(AppError::msg(
            "Укажите текст или изображение для водяного знака",
        ));
    }

    // Шрифт и картинка добавляются в документ один раз, а на страницы попадают
    // ссылками — сто страниц не превращаются в сто копий ресурса.
    let (font_id, font) = match text {
        Some(t) => {
            let font = prepare_font(options.font_family.as_deref().unwrap_or("sans"), &[t]);
            (Some(font.install(&mut doc)?), Some(font))
        }
        None => (None, None),
    };
    let image = match image_path {
        Some(p) => Some(imaging::embed_file(&mut doc, Path::new(p))?),
        None => None,
    };

    let color = Rgb::parse(&options.color);

    let total_targets = targets.len() as u32;
    for (index, number) in targets.iter().enumerate() {
        watch.check()?;
        let page_id = pages[(*number - 1) as usize];
        let area = pdfdoc::visible_box(&doc, page_id);

        let alpha_name = pdfdoc::add_alpha_state(&mut doc, page_id, options.opacity)?;
        let mut ops: Vec<Operation> = vec![Operation::new("gs", vec![name(&alpha_name)])];

        if let (Some(font), Some(font_id)) = (font.as_ref(), font_id) {
            let label = text.unwrap();
            let font_name = pdfdoc::free_resource_name(&doc, page_id, "Font", "MPWF");
            pdfdoc::add_page_resource(&mut doc, page_id, "Font", &font_name, font_id)?;

            let text_width = font.width(label, options.font_size);
            let text_height = font.cap_height(options.font_size);
            set_fill(&mut ops, color);

            let placements = if options.tile {
                tile_positions(area, text_width, text_height, options.rotation)
            } else {
                let (x, y) = options.anchor.place(area, text_width, text_height, options.margin);
                vec![(x + text_width / 2.0, y + text_height / 2.0)]
            };

            for (cx, cy) in placements {
                ops.push(Operation::new("BT", vec![]));
                ops.push(Operation::new(
                    "Tf",
                    vec![name(&font_name), r(options.font_size)],
                ));
                ops.push(Operation::new(
                    "Tm",
                    centered_matrix(cx, cy, text_width, text_height, options.rotation),
                ));
                ops.extend(font.show(label, options.font_size));
                ops.push(Operation::new("ET", vec![]));
            }
        }

        if let Some(img) = image {
            let img_name = pdfdoc::free_resource_name(&doc, page_id, "XObject", "MPWI");
            pdfdoc::add_page_resource(&mut doc, page_id, "XObject", &img_name, img.id)?;

            let width = area.width() * options.scale.clamp(0.01, 4.0);
            let height = width / img.aspect();

            let placements = if options.tile {
                tile_positions(area, width, height, options.rotation)
            } else {
                let (x, y) = options.anchor.place(area, width, height, options.margin);
                vec![(x + width / 2.0, y + height / 2.0)]
            };

            for (cx, cy) in placements {
                // Изображение-XObject занимает единичный квадрат, поэтому
                // масштаб зашивается прямо в матрицу преобразования.
                let m = centered_matrix(cx, cy, width, height, options.rotation);
                let a = options.rotation.to_radians();
                let (sin, cos) = a.sin_cos();
                ops.push(Operation::new("q", vec![]));
                ops.push(Operation::new(
                    "cm",
                    vec![
                        r(width * cos),
                        r(width * sin),
                        r(-height * sin),
                        r(height * cos),
                        m[4].clone(),
                        m[5].clone(),
                    ],
                ));
                ops.push(Operation::new("Do", vec![name(&img_name)]));
                ops.push(Operation::new("Q", vec![]));
            }
        }

        let bytes = Content { operations: ops }
            .encode()
            .map_err(AppError::Pdf)?;
        if options.behind {
            pdfdoc::underlay(&mut doc, page_id, bytes)?;
        } else {
            pdfdoc::overlay(&mut doc, page_id, bytes)?;
        }
        progress::page(index as u32 + 1, total_targets, *number);
    }

    watch.check()?;
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, total, timer.ms())
        .note(format!("Знак нанесён на {} стр.", targets.len())))
}

/// Раскладывает центры плиток так, чтобы повёрнутый знак покрыл страницу
/// целиком. Габарит повёрнутого прямоугольника считается по проекциям сторон.
fn tile_positions(area: Rect, width: f32, height: f32, angle_deg: f32) -> Vec<(f32, f32)> {
    let a = angle_deg.to_radians();
    let (sin, cos) = a.sin_cos();
    let span_x = (width * cos).abs() + (height * sin).abs();
    let span_y = (width * sin).abs() + (height * cos).abs();
    let step_x = (span_x * 1.35).max(24.0);
    let step_y = (span_y * 1.9).max(24.0);

    let cols = (area.width() / step_x).ceil() as i32 + 1;
    let rows = (area.height() / step_y).ceil() as i32 + 1;

    let mut out = Vec::with_capacity((cols * rows) as usize);
    for row in 0..rows {
        for col in 0..cols {
            // Каждый второй ряд сдвинут — «кирпичная» раскладка выглядит
            // плотнее и меньше похожа на сетку.
            let offset = if row % 2 == 1 { step_x / 2.0 } else { 0.0 };
            out.push((
                area.x0 + offset + col as f32 * step_x,
                area.y0 + row as f32 * step_y,
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Нумерация страниц
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageNumberOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Шаблон. `{n}` — номер, `{total}` — всего страниц, `{roman}` — римская
    /// запись номера.
    #[serde(default = "default_number_format")]
    pub format: String,
    /// С какого числа начинать счёт.
    #[serde(default = "default_start")]
    pub start_at: i64,
    #[serde(default = "default_number_size")]
    pub font_size: f32,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub anchor: Anchor,
    #[serde(default = "default_margin")]
    pub margin: f32,
}

fn default_number_format() -> String {
    "{n}".into()
}
fn default_start() -> i64 {
    1
}
fn default_number_size() -> f32 {
    11.0
}

impl Default for PageNumberOptions {
    fn default() -> Self {
        PageNumberOptions {
            pages: None,
            format: default_number_format(),
            start_at: default_start(),
            font_size: default_number_size(),
            font_family: None,
            color: String::new(),
            anchor: Anchor::default(),
            margin: default_margin(),
        }
    }
}

/// Римская запись числа — для предисловий и приложений.
pub fn to_roman(mut value: i64) -> String {
    if value <= 0 {
        return value.to_string();
    }
    const TABLE: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (weight, glyph) in TABLE {
        while value >= weight {
            out.push_str(glyph);
            value -= weight;
        }
    }
    out
}

fn render_number(format: &str, index: i64, total: u32) -> String {
    format
        .replace("{n}", &index.to_string())
        .replace("{total}", &total.to_string())
        .replace("{roman}", &to_roman(index))
        .replace("{ROMAN}", &to_roman(index))
        .replace("{roman_lower}", &to_roman(index).to_lowercase())
}

pub fn add_page_numbers(
    source: &SourceRef,
    options: &PageNumberOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    add_page_numbers_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`add_page_numbers`] с отменой и ходом работы: флаг проверяется на границе
/// страницы.
pub fn add_page_numbers_watched(
    source: &SourceRef,
    options: &PageNumberOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    watch.check()?;
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    // Сначала собираем все подписи — шрифт должен знать полный набор символов
    // до того, как попадёт в документ.
    let labels: Vec<String> = targets
        .iter()
        .enumerate()
        .map(|(i, _)| render_number(&options.format, options.start_at + i as i64, total))
        .collect();

    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let font = prepare_font(options.font_family.as_deref().unwrap_or("sans"), &refs);
    let font_id = font.install(&mut doc)?;

    let color = if options.color.is_empty() {
        Rgb::default()
    } else {
        Rgb::parse(&options.color)
    };

    let total_targets = targets.len() as u32;
    for (i, number) in targets.iter().enumerate() {
        watch.check()?;
        let page_id = pages[(*number - 1) as usize];
        let area = pdfdoc::visible_box(&doc, page_id);
        let label = &labels[i];

        let font_name = pdfdoc::free_resource_name(&doc, page_id, "Font", "MPNF");
        pdfdoc::add_page_resource(&mut doc, page_id, "Font", &font_name, font_id)?;

        let width = font.width(label, options.font_size);
        let height = font.cap_height(options.font_size);
        let (x, y) = options.anchor.place(area, width, height, options.margin);

        let mut ops = Vec::new();
        set_fill(&mut ops, color);
        ops.push(Operation::new("BT", vec![]));
        ops.push(Operation::new(
            "Tf",
            vec![name(&font_name), r(options.font_size)],
        ));
        ops.push(Operation::new("Td", vec![r(x), r(y)]));
        ops.extend(font.show(label, options.font_size));
        ops.push(Operation::new("ET", vec![]));

        let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
        pdfdoc::overlay(&mut doc, page_id, bytes)?;
        progress::page(i as u32 + 1, total_targets, *number);
    }

    watch.check()?;
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, total, timer.ms())
        .note(format!("Пронумеровано страниц: {}", targets.len())))
}

// ---------------------------------------------------------------------------
// Обрезка
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Явная область в пунктах относительно текущего `MediaBox`.
    #[serde(default)]
    pub rect: Option<BoxRect>,
    /// Рамка, нарисованная поверх страницы: пункты от левого верхнего угла
    /// **видимой** страницы, ось Y вниз.
    ///
    /// Пересчёт в систему координат PDF делает ядро. На повёрнутых страницах
    /// он неочевиден (оси меняются местами), и держать его в интерфейсе
    /// значило бы иметь две независимые реализации одного пересчёта — одна из
    /// них рано или поздно разошлась бы со второй.
    #[serde(default)]
    pub view_rect: Option<crate::ops::annotate::MarkupRect>,
    /// Рамки по страницам — их присылает автоматическая обрезка: содержимое у
    /// каждой страницы своё, и общая рамка резала бы по живому.
    #[serde(default)]
    pub page_rects: Vec<PageViewRect>,
    /// Либо поля, срезаемые с каждой стороны (пункты).
    #[serde(default)]
    pub margin_left: f32,
    #[serde(default)]
    pub margin_bottom: f32,
    #[serde(default)]
    pub margin_right: f32,
    #[serde(default)]
    pub margin_top: f32,
    /// Менять и `MediaBox` тоже: физически уменьшает лист, а не только область
    /// показа. Необратимо, зато результат одинаков во всех программах.
    #[serde(default)]
    pub apply_to_media_box: bool,
}

/// Рамка обрезки, привязанная к номеру страницы.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageViewRect {
    pub page: u32,
    #[serde(flatten)]
    pub rect: crate::ops::annotate::MarkupRect,
}

pub fn crop(source: &SourceRef, options: &CropOptions, output: &Path) -> AppResult<OpOutcome> {
    crop_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`crop`] с отменой и ходом работы: флаг проверяется на границе страницы.
pub fn crop_watched(
    source: &SourceRef,
    options: &CropOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    watch.check()?;
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let total_targets = targets.len() as u32;
    for (index, number) in targets.iter().enumerate() {
        watch.check()?;
        let page_id = pages[(*number - 1) as usize];
        pdfdoc::materialize_inherited(&mut doc, page_id)?;
        let media = pdfdoc::media_box(&doc, page_id);
        // Поля срезаются от **видимой** области, а не от листа: если документ
        // уже обрезали, вторая обрезка должна отсчитываться от того, что
        // пользователь видит на экране, иначе цифры в панели врут.
        let visible = pdfdoc::visible_box(&doc, page_id);
        let rotation = pdfdoc::page_rotation(&doc, page_id);

        // Рамка страницы важнее общей: её присылает автоматическая обрезка.
        let view = options
            .page_rects
            .iter()
            .find(|item| item.page == *number)
            .map(|item| item.rect)
            .or(options.view_rect);

        let wanted = match (view, &options.rect) {
            (Some(view), _) => crate::ops::annotate::rect_to_pdf(visible, rotation, view),
            (None, Some(rect)) => rect.to_rect(),
            (None, None) => Rect::new(
                visible.x0 + options.margin_left,
                visible.y0 + options.margin_bottom,
                visible.x1 - options.margin_right,
                visible.y1 - options.margin_top,
            ),
        };

        // Область показа обязана лежать внутри листа — иначе часть
        // просмотрщиков просто игнорирует CropBox.
        let clipped = Rect::new(
            wanted.x0.max(media.x0),
            wanted.y0.max(media.y0),
            wanted.x1.min(media.x1),
            wanted.y1.min(media.y1),
        );
        if clipped.width() < 1.0 || clipped.height() < 1.0 {
            return Err(AppError::msg(format!(
                "Страница {number}: после обрезки не остаётся видимой области"
            )));
        }

        let page = doc.get_dictionary_mut(page_id)?;
        page.set("CropBox", clipped.to_object());
        if options.apply_to_media_box {
            page.set("MediaBox", clipped.to_object());
        }
        progress::page(index as u32 + 1, total_targets, *number);
    }

    watch.check()?;
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, total, timer.ms())
        .note(format!("Обрезано страниц: {}", targets.len())))
}

// ---------------------------------------------------------------------------
// Автоматический поиск полей
// ---------------------------------------------------------------------------

/// Параметры автоматической обрезки.
///
/// Метод — тот же, которым пользуется `pdfCropMargins`: страница рисуется в
/// картинку и в ней ищется рамка непустого содержимого. Разбирать объекты
/// страницы вместо этого нельзя — у скана объект ровно один, картинка во весь
/// лист, и никаких полей в нём не видно.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoCropOptions {
    /// Порог «это уже не фон» по яркости, 0…255. Всё темнее — содержимое.
    #[serde(default = "default_ink_threshold")]
    pub threshold: u8,
    /// Поле, которое остаётся вокруг содержимого, пункты.
    #[serde(default = "default_auto_margin")]
    pub margin: f32,
    /// Одинаковые поля на всех страницах.
    ///
    /// Без этого каждая страница обрезается по своему содержимому, и при
    /// листании текст едва заметно «дышит»: то шире, то уже. Выравнивание
    /// берёт по каждой стороне **наименьшее** поле из всех страниц — так
    /// ничего не срезается ни на одной.
    #[serde(default)]
    pub uniform: bool,
    /// Разрешение разбора. Больше сотни нет смысла: рамка ищется с точностью
    /// до пункта, а время растёт квадратично.
    #[serde(default = "default_detect_dpi")]
    pub dpi: u32,
}

/// Значения по умолчанию задаются вручную: производный `Default` не читает
/// атрибуты `#[serde(default = "…")]` и заполнил бы поля нулями — с нулевым
/// разрешением и нулевым порогом обрезка нашла бы пустоту на любой странице.
impl Default for AutoCropOptions {
    fn default() -> Self {
        AutoCropOptions {
            threshold: default_ink_threshold(),
            margin: default_auto_margin(),
            uniform: false,
            dpi: default_detect_dpi(),
        }
    }
}

fn default_ink_threshold() -> u8 {
    // 75% яркости — значение по умолчанию в pdfCropMargins. Светлее считаем
    // фоном: у сканов «белое» поле редко бывает белее 230.
    191
}
fn default_auto_margin() -> f32 {
    6.0
}
fn default_detect_dpi() -> u32 {
    110
}

/// Найденная рамка содержимого — в координатах интерфейса: пункты от левого
/// верхнего угла видимой страницы.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentBox {
    pub page: u32,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Размер страницы: интерфейсу нужен, чтобы показать поля, ничего не
    /// пересчитывая.
    pub page_width: f32,
    pub page_height: f32,
    /// Нашлось ли содержимое. У пустой страницы рамка равна листу.
    pub found: bool,
}

/// Ищет рамку содержимого на каждой странице диапазона.
pub fn detect_content(
    source: &SourceRef,
    pages: Option<&str>,
    options: &AutoCropOptions,
) -> AppResult<Vec<ContentBox>> {
    let doc = crate::pdfium_engine::open(&source.as_path(), source.password())?;
    let total = doc.pages().len() as u32;
    let spec = pages.unwrap_or("").to_string();
    let targets = util::parse_page_ranges(&spec, total)?;
    let dpi = options.dpi.clamp(48, 300);
    let margin = options.margin.max(0.0);

    let mut found = Vec::with_capacity(targets.len());
    for number in targets {
        let page = doc.pages().get((number - 1) as i32)?;
        let page_width = page.width().value;
        let page_height = page.height().value;
        // Страница рисуется уже развёрнутой (`/Rotate` применён), поэтому
        // рамка получается прямо в экранных координатах — тех самых, в
        // которых работают и рамка обрезки, и текстовый слой.
        let image = crate::ops::info::render_page_image(&page, dpi)?.to_luma8();
        let (width_px, height_px) = image.dimensions();

        let bounds = ink_bounds(&image, options.threshold);
        let box_pt = match bounds {
            Some((x0, y0, x1, y1)) => {
                let sx = page_width / width_px.max(1) as f32;
                let sy = page_height / height_px.max(1) as f32;
                let left = (x0 as f32 * sx - margin).max(0.0);
                let top = (y0 as f32 * sy - margin).max(0.0);
                let right = (x1 as f32 * sx + margin).min(page_width);
                let bottom = (y1 as f32 * sy + margin).min(page_height);
                ContentBox {
                    page: number,
                    left,
                    top,
                    width: (right - left).max(1.0),
                    height: (bottom - top).max(1.0),
                    page_width,
                    page_height,
                    found: true,
                }
            }
            // Пустая страница: рамка равна листу — резать нечего.
            None => ContentBox {
                page: number,
                left: 0.0,
                top: 0.0,
                width: page_width,
                height: page_height,
                page_width,
                page_height,
                found: false,
            },
        };
        found.push(box_pt);
    }

    if options.uniform {
        equalize(&mut found);
    }
    Ok(found)
}

/// Приводит поля всех страниц к общему наименьшему.
///
/// Считаем именно в полях, а не в рамках: страницы бывают разного размера, и
/// общая рамка на листе поменьше вылезла бы за край.
fn equalize(boxes: &mut [ContentBox]) {
    let useful: Vec<&ContentBox> = boxes.iter().filter(|b| b.found).collect();
    if useful.is_empty() {
        return;
    }
    let fold = |pick: fn(&ContentBox) -> f32| -> f32 {
        useful
            .iter()
            .map(|b| pick(b))
            .fold(f32::MAX, |a, b| a.min(b))
            .max(0.0)
    };
    let left = fold(|b| b.left);
    let top = fold(|b| b.top);
    let right = fold(|b| b.page_width - (b.left + b.width));
    let bottom = fold(|b| b.page_height - (b.top + b.height));

    for item in boxes.iter_mut() {
        if !item.found {
            continue;
        }
        item.left = left.min(item.page_width * 0.45);
        item.top = top.min(item.page_height * 0.45);
        item.width = (item.page_width - item.left - right).max(1.0);
        item.height = (item.page_height - item.top - bottom).max(1.0);
    }
}

/// Рамка непустых пикселей.
///
/// Считаем по строкам и столбцам, а не по отдельным точкам. Скан почти всегда
/// засыпан одиночными тёмными пикселями — пылью на стекле, следом от степлера,
/// шумом матрицы. По ним рамка мгновенно растянулась бы на весь лист, и
/// обрезка не срезала бы ничего. Строка считается содержательной, только если
/// тёмных пикселей в ней набралось заметное число.
fn ink_bounds(image: &image::GrayImage, threshold: u8) -> Option<(u32, u32, u32, u32)> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let min_in_row = ((width as f32) * 0.002).ceil().max(2.0) as u32;
    let min_in_col = ((height as f32) * 0.002).ceil().max(2.0) as u32;

    let mut rows = vec![0u32; height as usize];
    let mut cols = vec![0u32; width as usize];
    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[0] < threshold {
            rows[y as usize] += 1;
            cols[x as usize] += 1;
        }
    }

    let top = rows.iter().position(|count| *count >= min_in_row)? as u32;
    let bottom = rows.iter().rposition(|count| *count >= min_in_row)? as u32;
    let left = cols.iter().position(|count| *count >= min_in_col)? as u32;
    let right = cols.iter().rposition(|count| *count >= min_in_col)? as u32;
    Some((left, top, right + 1, bottom + 1))
}

// ---------------------------------------------------------------------------
// Наложение объектов (базовый редактор)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextStamp {
    pub page: u32,
    pub x: f32,
    pub y: f32,
    pub text: String,
    #[serde(default = "default_number_size")]
    pub font_size: f32,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub rotation: f32,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Line,
    Highlight,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShapeStamp {
    pub page: u32,
    pub kind: ShapeKind,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub stroke_color: Option<String>,
    #[serde(default)]
    pub fill_color: Option<String>,
    #[serde(default = "default_line_width")]
    pub line_width: f32,
    #[serde(default = "default_full_opacity")]
    pub opacity: f32,
}

fn default_line_width() -> f32 {
    1.5
}
fn default_full_opacity() -> f32 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageStamp {
    pub page: u32,
    pub path: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    #[serde(default)]
    pub height: Option<f32>,
    #[serde(default)]
    pub rotation: f32,
    #[serde(default = "default_full_opacity")]
    pub opacity: f32,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StampSet {
    #[serde(default)]
    pub texts: Vec<TextStamp>,
    #[serde(default)]
    pub shapes: Vec<ShapeStamp>,
    #[serde(default)]
    pub images: Vec<ImageStamp>,
}

/// Наносит на документ произвольный набор текстов, фигур и картинок.
/// Это рабочая лошадка визуального редактора: интерфейс копит правки, а сюда
/// они приезжают одним пакетом и применяются за один проход по документу.
pub fn apply_stamps(source: &SourceRef, stamps: &StampSet, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;

    if stamps.texts.is_empty() && stamps.shapes.is_empty() && stamps.images.is_empty() {
        return Err(AppError::msg("Нет ни одной правки для применения"));
    }

    // Шрифты группируются по гарнитуре: один объект на документ, а не на правку.
    // Шрифт выбирается по всем текстам гарнитуры сразу — под иероглифы нужен
    // свой, и узнать это можно только по тексту.
    let mut texts: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for stamp in &stamps.texts {
        let family = stamp.font_family.as_deref().unwrap_or("sans").to_string();
        texts.entry(family).or_default().push_str(&stamp.text);
    }
    let mut fonts: std::collections::HashMap<String, (TextFont, Option<ObjectId>)> = texts
        .iter()
        .map(|(family, text)| (family.clone(), (TextFont::load_named_for(family, text), None)))
        .collect();
    for stamp in &stamps.texts {
        let family = stamp.font_family.as_deref().unwrap_or("sans");
        fonts.get_mut(family).expect("шрифт подобран выше").0.prepare(&stamp.text);
    }
    for (_, entry) in fonts.iter_mut() {
        entry.1 = Some(entry.0.install(&mut doc)?);
    }

    // Одинаковые файлы картинок встраиваются один раз.
    let mut images: std::collections::HashMap<String, imaging::EmbeddedImage> =
        std::collections::HashMap::new();
    for stamp in &stamps.images {
        if !images.contains_key(&stamp.path) {
            let embedded = imaging::embed_file(&mut doc, Path::new(&stamp.path))?;
            images.insert(stamp.path.clone(), embedded);
        }
    }

    for (index, page_id) in pages.iter().enumerate() {
        let page_number = index as u32 + 1;
        let mut ops: Vec<Operation> = Vec::new();

        for shape in stamps.shapes.iter().filter(|s| s.page == page_number) {
            draw_shape(&mut doc, *page_id, &mut ops, shape)?;
        }

        for stamp in stamps.texts.iter().filter(|s| s.page == page_number) {
            let family = stamp.font_family.as_deref().unwrap_or("sans");
            let (font, font_id) = fonts.get(family).ok_or_else(|| {
                AppError::msg("Внутренняя ошибка: шрифт не подготовлен")
            })?;
            let font_id = font_id.ok_or_else(|| AppError::msg("Шрифт не установлен"))?;
            let font_name = pdfdoc::free_resource_name(&doc, *page_id, "Font", "MPEF");
            pdfdoc::add_page_resource(&mut doc, *page_id, "Font", &font_name, font_id)?;

            let color = if stamp.color.is_empty() {
                Rgb::default()
            } else {
                Rgb::parse(&stamp.color)
            };
            set_fill(&mut ops, color);
            ops.push(Operation::new("BT", vec![]));
            ops.push(Operation::new(
                "Tf",
                vec![name(&font_name), r(stamp.font_size)],
            ));
            if stamp.rotation.abs() > f32::EPSILON {
                let a = stamp.rotation.to_radians();
                let (sin, cos) = a.sin_cos();
                ops.push(Operation::new(
                    "Tm",
                    vec![r(cos), r(sin), r(-sin), r(cos), r(stamp.x), r(stamp.y)],
                ));
            } else {
                ops.push(Operation::new("Td", vec![r(stamp.x), r(stamp.y)]));
            }
            ops.extend(font.show(&stamp.text, stamp.font_size));
            ops.push(Operation::new("ET", vec![]));
        }

        for stamp in stamps.images.iter().filter(|s| s.page == page_number) {
            let embedded = images
                .get(&stamp.path)
                .copied()
                .ok_or_else(|| AppError::msg("Изображение не встроено"))?;
            let img_name = pdfdoc::free_resource_name(&doc, *page_id, "XObject", "MPEI");
            pdfdoc::add_page_resource(&mut doc, *page_id, "XObject", &img_name, embedded.id)?;

            let width = stamp.width;
            let height = stamp.height.unwrap_or(width / embedded.aspect());

            ops.push(Operation::new("q", vec![]));
            if stamp.opacity < 0.999 {
                let gs = pdfdoc::add_alpha_state(&mut doc, *page_id, stamp.opacity)?;
                ops.push(Operation::new("gs", vec![name(&gs)]));
            }
            let a = stamp.rotation.to_radians();
            let (sin, cos) = a.sin_cos();
            ops.push(Operation::new(
                "cm",
                vec![
                    r(width * cos),
                    r(width * sin),
                    r(-height * sin),
                    r(height * cos),
                    r(stamp.x),
                    r(stamp.y),
                ],
            ));
            ops.push(Operation::new("Do", vec![name(&img_name)]));
            ops.push(Operation::new("Q", vec![]));
        }

        if !ops.is_empty() {
            let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
            pdfdoc::overlay(&mut doc, *page_id, bytes)?;
        }
    }

    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, total, timer.ms()))
}

fn draw_shape(
    doc: &mut Document,
    page_id: ObjectId,
    ops: &mut Vec<Operation>,
    shape: &ShapeStamp,
) -> AppResult<()> {
    ops.push(Operation::new("q", vec![]));
    if shape.opacity < 0.999 {
        let gs = pdfdoc::add_alpha_state(doc, page_id, shape.opacity)?;
        ops.push(Operation::new("gs", vec![name(&gs)]));
    }
    ops.push(Operation::new("w", vec![r(shape.line_width)]));

    let fill = shape.fill_color.as_deref().map(Rgb::parse);
    let stroke = shape.stroke_color.as_deref().map(Rgb::parse);
    if let Some(c) = fill {
        set_fill(ops, c);
    }
    if let Some(c) = stroke {
        set_stroke(ops, c);
    }

    match shape.kind {
        ShapeKind::Line => {
            ops.push(Operation::new("m", vec![r(shape.x), r(shape.y)]));
            ops.push(Operation::new(
                "l",
                vec![r(shape.x + shape.width), r(shape.y + shape.height)],
            ));
            ops.push(Operation::new("S", vec![]));
        }
        ShapeKind::Rect | ShapeKind::Highlight => {
            ops.push(Operation::new(
                "re",
                vec![r(shape.x), r(shape.y), r(shape.width), r(shape.height)],
            ));
            ops.push(paint_op(fill.is_some(), stroke.is_some()));
        }
        ShapeKind::Ellipse => {
            // Эллипс в PDF рисуется четырьмя кубическими кривыми Безье.
            // Константа 0.5523 — классическое приближение четверти окружности:
            // максимальное отклонение от идеальной дуги меньше 0.02 %.
            const K: f32 = 0.552_284_75;
            let (x, y, w, h) = (shape.x, shape.y, shape.width, shape.height);
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            let (rx, ry) = (w / 2.0, h / 2.0);
            let (ox, oy) = (rx * K, ry * K);

            ops.push(Operation::new("m", vec![r(cx - rx), r(cy)]));
            ops.push(Operation::new(
                "c",
                vec![r(cx - rx), r(cy + oy), r(cx - ox), r(cy + ry), r(cx), r(cy + ry)],
            ));
            ops.push(Operation::new(
                "c",
                vec![r(cx + ox), r(cy + ry), r(cx + rx), r(cy + oy), r(cx + rx), r(cy)],
            ));
            ops.push(Operation::new(
                "c",
                vec![r(cx + rx), r(cy - oy), r(cx + ox), r(cy - ry), r(cx), r(cy - ry)],
            ));
            ops.push(Operation::new(
                "c",
                vec![r(cx - ox), r(cy - ry), r(cx - rx), r(cy - oy), r(cx - rx), r(cy)],
            ));
            ops.push(Operation::new("h", vec![]));
            ops.push(paint_op(fill.is_some(), stroke.is_some()));
        }
    }

    ops.push(Operation::new("Q", vec![]));
    Ok(())
}

/// Оператор закраски в зависимости от того, заданы ли заливка и обводка.
fn paint_op(has_fill: bool, has_stroke: bool) -> Operation {
    match (has_fill, has_stroke) {
        (true, true) => Operation::new("B", vec![]),
        (true, false) => Operation::new("f", vec![]),
        (false, true) => Operation::new("S", vec![]),
        // Ничего не задано — рисуем контур, иначе фигура была бы невидимой.
        (false, false) => Operation::new("S", vec![]),
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicBool;

    fn source_of(path: &Path) -> SourceRef {
        SourceRef {
            path: util::path_str(path),
            pages: None,
            password: None,
        }
    }

    fn options<T: serde::de::DeserializeOwned>() -> T {
        serde_json::from_str("{}").expect("параметры по умолчанию")
    }

    /// Остановленный водяной знак: ошибка отмены и ни одного выходного файла.
    #[test]
    fn остановленный_знак_не_оставляет_файла() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-watermark");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output: PathBuf = dir.join("знак.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = watermark_watched(&source_of(&source), &options(), &output, &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!output.exists(), "остановленная операция оставила файл");
    }

    /// Остановленная нумерация: ошибка отмены и ни одного выходного файла.
    #[test]
    fn остановленная_нумерация_не_оставляет_файла() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-numbers");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output: PathBuf = dir.join("нумерация.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = add_page_numbers_watched(&source_of(&source), &options(), &output, &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!output.exists(), "остановленная операция оставила файл");
    }

    /// Остановленная обрезка: ошибка отмены и ни одного выходного файла.
    #[test]
    fn остановленная_обрезка_не_оставляет_файла() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-crop");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output: PathBuf = dir.join("обрезано.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = crop_watched(&source_of(&source), &options(), &output, &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!output.exists(), "остановленная операция оставила файл");
    }
}
