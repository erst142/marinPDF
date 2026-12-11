//! Замена картинки на странице.
//!
//! Картинка в PDF — поток `/XObject` с `/Subtype /Image`, а на странице её
//! рисует оператор `Do /Im1` внутри матрицы `cm`, которая растягивает
//! единичный квадрат картинки до её места на листе. Заменить картинку —
//! значит подставить под имя `Im1` другой поток, **не трогая** содержимое
//! страницы: матрица остаётся той же, и новая картинка встаёт ровно туда, где
//! была старая.
//!
//! ## Новый объект, а не правка старого
//!
//! Словарь старой картинки нельзя «поправить» пятью ключами — в нём живут и
//! другие, и все они описывают **старые** байты:
//!
//! * `/DecodeParms` с предиктором от PNG — новый поток с ним не распакуется;
//! * `/Decode [1 0 …]` у инвертированного CMYK — новая картинка выйдет
//!   негативом;
//! * `/SMask` и `/Mask` — прозрачность от другой картинки, другого размера;
//! * `/ImageMask true` — новая картинка нарисуется как трафарет цветом заливки.
//!
//! Поэтому новая картинка собирается с нуля ([`crate::imaging::embed_bytes`]),
//! а со старой переносится только то, что описывает **место**, а не пиксели:
//! слой видимости `/OC` и привязка к дереву структуры `/StructParent`.
//!
//! ## Страница, а не документ
//!
//! Один и тот же объект часто рисуется на многих листах: логотип в шапке,
//! фон. По умолчанию замена касается одной страницы — имя переназначается в её
//! ресурсах, соседи продолжают видеть старую картинку. Замена во всём
//! документе — отдельный режим: тогда новый объект встаёт на место старого, и
//! меняется каждое его появление.
//!
//! ## Пропорции
//!
//! Матрица страницы задаёт рамку под **старые** пропорции. Новая картинка
//! других пропорций, подставленная как есть, растянется. Чтобы этого не было,
//! не трогая поток страницы, под имя ставится форма (`/Subtype /Form`) с
//! `/BBox [0 0 1 1]` — тем же единичным квадратом. Внутри формы картинка
//! вписывается в квадрат со своими пропорциями, а `/BBox` обрезает лишнее при
//! заполнении. Для страницы это по-прежнему `Do` в ту же рамку.
//!
//! ## Вставить, извлечь, удалить
//!
//! * **Вставка** — новая картинка в рамку, протянутую на листе: свой ресурс и
//!   свои операторы отдельным потоком поверх страницы (`pdfdoc::overlay`), как
//!   у блока текста. Пропорции картинки сохраняются, рамка — предел.
//! * **Извлечение** — JPEG уходит в файл байт в байт, как лежит в документе:
//!   пересжимать его значило бы терять качество ради ничего. Остальное
//!   раскодирует PDFium (`FPDFImageObj_GetBitmap`): своих декодеров для
//!   предикторов PNG, палитр, CMYK, JBIG2 и CCITT здесь нет и не нужно.
//! * **Удаление** — из потока вырезается сам `Do` (байтами, по правилу
//!   [`super`]), а когда на странице картинку больше не рисует никто — и имя
//!   из её ресурсов. Иначе байты картинки остались бы в файле: человек,
//!   удаливший фотографию из документа, вправе ждать, что её там нет.
//! * **Трансформация** — положение, стороны, поворот и отражение одного места
//!   картинки. Матрица страницы не переписывается: нужный `Do` заворачивается
//!   в `q A cm … Q`, где `A` переводит прежнюю матрицу в новую. Соседние места
//!   той же картинки и всё, что нарисовано после неё, остаются как были.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::content::Content;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};

use pdfium_render::prelude::*;

use super::{check_view_rect, content, invert, matrix_operands, tokens, transform_rect, PageSpace, ViewRect};
use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::pdfium_engine;
use crate::ops::optimize::{multiply, operands_to_matrix, Matrix, IDENTITY};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};

/// Картинка из ресурсов страницы — для выбора в интерфейсе.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageImage {
    /// Имя ресурса: `Im1`, `X12`, `Image3` — как назвал генератор.
    pub name: String,
    pub width: i64,
    pub height: i64,
    pub color_space: Option<String>,
    pub bits_per_component: Option<i64>,
    pub filters: Vec<String>,
    pub encoded_bytes: usize,
    /// Есть ли своя прозрачность (`/SMask` или `/Mask`).
    pub has_mask: bool,
    /// На скольких страницах документа рисуется этот же объект.
    pub pages_using: u32,
    /// Где картинка нарисована на этой странице — в координатах интерфейса.
    /// Пусто, если рисуется внутри формы или поток не разобрался.
    pub placements: Vec<ViewRect>,
    /// Как она стоит в каждом из этих мест: середина, стороны, поворот —
    /// для рамки с ручками. Порядок тот же, что у `placements`.
    pub shapes: Vec<ImageShape>,
}

/// Как картинка стоит на листе: всё, что трансформация может поменять.
///
/// Стороны — вдоль строк и столбцов самой картинки, а не охватывающей
/// рамки: у повёрнутой на 30° картинки рамка шире, а картинка та же.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageShape {
    /// Середина — в координатах интерфейса.
    pub center_x: f32,
    pub center_y: f32,
    /// Стороны на листе, пункты.
    pub width: f32,
    pub height: f32,
    /// Поворот на экране по часовой стрелке, градусы, от −180 до 180.
    pub rotation: f32,
    /// Отражена слева направо (до поворота).
    pub flipped: bool,
}

/// Угол в пределах (−180; 180].
fn normal_degrees(value: f32) -> f32 {
    let wrapped = value.rem_euclid(360.0);
    if wrapped > 180.0 {
        wrapped - 360.0
    } else {
        wrapped
    }
}

/// Матрица места (единичный квадрат → страница) → то, как картинка стоит.
///
/// Матрица переводится в экранное пространство страницы (ось Y вверх, без
/// `/Rotate`): там поворот на экране — это поворот векторов сторон. Скос
/// (столбцы не под прямым углом) рамка с ручками не показывает: стороны
/// берутся длинами векторов, угол — у стороны вдоль строк.
pub(crate) fn shape_of(space: &PageSpace, ctm: Matrix) -> ImageShape {
    let back = invert(space.to_pdf).unwrap_or(IDENTITY);
    let m = multiply(ctm, back);
    let (a, b, c, d, e, f) = (m[0], m[1], m[2], m[3], m[4], m[5]);
    let flipped = a * d - b * c < 0.0;
    let counter = if flipped { (-b).atan2(-a) } else { b.atan2(a) };
    ImageShape {
        center_x: 0.5 * a + 0.5 * c + e,
        center_y: space.height - (0.5 * b + 0.5 * d + f),
        width: a.hypot(b),
        height: c.hypot(d),
        rotation: normal_degrees(-counter.to_degrees()),
        flipped,
    }
}

/// То, как картинка должна стоять, → матрица места на странице.
pub(crate) fn matrix_of(space: &PageSpace, shape: ImageShape) -> Matrix {
    // Против часовой в экранном пространстве с осью Y вверх.
    let (sin, cos) = (-shape.rotation).to_radians().sin_cos();
    let mirror = if shape.flipped { -1.0 } else { 1.0 };
    let centred = multiply([1.0, 0.0, 0.0, 1.0, -0.5, -0.5], [mirror * shape.width, 0.0, 0.0, shape.height, 0.0, 0.0]);
    let turned = multiply(centred, [cos, sin, -sin, cos, 0.0, 0.0]);
    let placed = multiply(turned, [1.0, 0.0, 0.0, 1.0, shape.center_x, space.height - shape.center_y]);
    multiply(placed, space.to_pdf)
}

/// Как вписать картинку других пропорций в старую рамку.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ImageFit {
    /// Целиком, с полями по краям.
    #[default]
    Contain,
    /// Заполнить рамку, лишнее обрезать.
    Cover,
    /// Растянуть по рамке, как есть.
    Stretch,
}

/// Где заменить.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReplaceScope {
    /// Только на этой странице.
    #[default]
    Page,
    /// Везде, где рисуется этот же объект.
    Document,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageReplacement {
    pub page: u32,
    pub name: String,
    pub image_path: String,
    #[serde(default)]
    pub fit: ImageFit,
    #[serde(default)]
    pub scope: ReplaceScope,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceReport {
    pub outcome: OpOutcome,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub color_space: Option<String>,
    pub filter: Option<String>,
    /// Картинка вписана через форму: пропорции разошлись.
    pub framed: bool,
    /// На скольких других страницах осталась прежняя картинка.
    pub untouched_pages: u32,
}

/// Что получилось после замены — для отчёта.
#[derive(Debug, Clone)]
pub struct Replaced {
    pub target: ObjectId,
    pub image: imaging::EmbeddedImage,
    pub framed: bool,
    pub untouched_pages: u32,
}

// ---------------------------------------------------------------------------
// Ресурсы
// ---------------------------------------------------------------------------

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(&Object::Null),
        other => other,
    }
}

/// Имена `/XObject` страницы (с учётом наследования) → объекты.
fn xobjects(doc: &Document, page_id: ObjectId) -> Vec<(String, Option<ObjectId>)> {
    let resources = pdfdoc::effective_resources(doc, page_id);
    let Ok(bucket) = resources.get(b"XObject") else {
        return Vec::new();
    };
    let Object::Dictionary(bucket) = resolve(doc, bucket) else {
        return Vec::new();
    };
    bucket
        .iter()
        .map(|(name, value)| {
            (
                String::from_utf8_lossy(name).to_string(),
                value.as_reference().ok(),
            )
        })
        .collect()
}

fn image_stream(doc: &Document, id: ObjectId) -> Option<&Stream> {
    let stream = doc.get_object(id).ok()?.as_stream().ok()?;
    let subtype = stream.dict.get(b"Subtype").ok()?.as_name().ok()?;
    (subtype == b"Image").then_some(stream)
}

fn name_of(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<String> {
    match resolve(doc, dict.get(key).ok()?) {
        Object::Name(name) => Some(String::from_utf8_lossy(name).to_string()),
        Object::Array(items) => items
            .first()
            .and_then(|o| o.as_name().ok())
            .map(|n| String::from_utf8_lossy(n).to_string()),
        _ => None,
    }
}

fn integer(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<i64> {
    resolve(doc, dict.get(key).ok()?).as_i64().ok()
}

/// Сколько страниц рисуют каждый объект — одним обходом ресурсов.
///
/// Считается по ресурсам, а не по потокам: этого достаточно, чтобы
/// предупредить «на других листах останется прежняя». Раньше счётчик
/// пересчитывался на каждую картинку отдельно и заново обходил все страницы:
/// на документе в сотни листов список картинок одной страницы превращался в
/// тысячи разборов ресурсов.
fn usage_counts(doc: &Document) -> HashMap<ObjectId, u32> {
    let mut counts: HashMap<ObjectId, u32> = HashMap::new();
    for page in pdfdoc::page_ids(doc) {
        // Одна страница считается один раз, даже если объект записан в её
        // ресурсах под двумя именами.
        let mut seen: HashSet<ObjectId> = HashSet::new();
        for (_, id) in xobjects(doc, page) {
            if let Some(id) = id {
                seen.insert(id);
            }
        }
        for id in seen {
            *counts.entry(id).or_insert(0) += 1;
        }
    }
    counts
}

/// Сколько страниц рисуют объект — по ресурсам, а не по потокам: этого
/// достаточно, чтобы предупредить «на других листах останется прежняя».
fn pages_using(doc: &Document, target: ObjectId) -> u32 {
    pdfdoc::page_ids(doc)
        .into_iter()
        .filter(|page| xobjects(doc, *page).iter().any(|(_, id)| *id == Some(target)))
        .count() as u32
}

/// Где на странице рисуются объекты по именам: матрица единичного квадрата.
///
/// Разбор только для чтения, и он снисходителен: страница, на которой
/// разборщик `lopdf` спотыкается или паникует (см. [`super`]), просто
/// остаётся без мест — заменить картинку по имени всё равно можно.
fn draws(doc: &Document, page_id: ObjectId) -> Vec<(String, Matrix)> {
    let Ok(raw) = content::read_raw(doc, page_id) else {
        return Vec::new();
    };
    let Ok(Ok(parsed)) = std::panic::catch_unwind(|| Content::decode(&raw.bytes)) else {
        return Vec::new();
    };
    let mut ctm = IDENTITY;
    let mut stack: Vec<Matrix> = Vec::new();
    let mut out = Vec::new();
    for op in parsed.operations {
        match op.operator.as_str() {
            "q" => stack.push(ctm),
            "Q" => ctm = stack.pop().unwrap_or(IDENTITY),
            "cm" => {
                if let Some(m) = operands_to_matrix(&op.operands) {
                    ctm = multiply(m, ctm);
                }
            }
            "Do" => {
                if let Some(name) = op.operands.first().and_then(|o| o.as_name().ok()) {
                    out.push((String::from_utf8_lossy(name).to_string(), ctm));
                }
            }
            _ => {}
        }
    }
    out
}

const UNIT: Rect = Rect {
    x0: 0.0,
    y0: 0.0,
    x1: 1.0,
    y1: 1.0,
};

/// Картинки страницы.
pub fn list_images(doc: &Document, page_id: ObjectId) -> Vec<PageImage> {
    let space = PageSpace::of(doc, page_id);
    let drawn = draws(doc, page_id);
    let usage = usage_counts(doc);
    let mut images: Vec<PageImage> = xobjects(doc, page_id)
        .into_iter()
        .filter_map(|(name, id)| {
            let id = id?;
            let stream = image_stream(doc, id)?;
            let dict = &stream.dict;
            let filters = stream
                .filters()
                .map(|f| f.iter().map(|n| String::from_utf8_lossy(n).to_string()).collect())
                .unwrap_or_default();
            let mine: Vec<Matrix> = drawn.iter().filter(|(drawn_name, _)| *drawn_name == name).map(|(_, ctm)| *ctm).collect();
            let placements = mine.iter().map(|ctm| space.view_of_pdf(transform_rect(*ctm, UNIT))).collect();
            let shapes = mine.iter().map(|ctm| shape_of(&space, *ctm)).collect();
            Some(PageImage {
                width: integer(doc, dict, b"Width").unwrap_or(0),
                height: integer(doc, dict, b"Height").unwrap_or(0),
                color_space: name_of(doc, dict, b"ColorSpace"),
                bits_per_component: integer(doc, dict, b"BitsPerComponent"),
                filters,
                encoded_bytes: stream.content.len(),
                has_mask: dict.has(b"SMask") || dict.has(b"Mask"),
                pages_using: usage.get(&id).copied().unwrap_or(0),
                placements,
                shapes,
                name,
            })
        })
        .collect();
    images.sort_by(|a, b| a.name.cmp(&b.name));
    images
}

// ---------------------------------------------------------------------------
// Замена
// ---------------------------------------------------------------------------

/// Пропорции рамки, в которой картинка нарисована: длины сторон единичного
/// квадрата после матрицы. От поворота страницы они не зависят.
fn frame_aspect(ctm: Matrix) -> Option<f32> {
    let width = (ctm[0] * ctm[0] + ctm[1] * ctm[1]).sqrt();
    let height = (ctm[2] * ctm[2] + ctm[3] * ctm[3]).sqrt();
    (width > 1e-6 && height > 1e-6).then(|| width / height)
}

/// Куда внутри единичного квадрата лечь картинке: `(sx, sy, tx, ty)`.
///
/// Квадрат растянут страницей до рамки с пропорциями `frame`; прямоугольник
/// `sx × sy` внутри него выходит на бумаге с пропорциями `sx / sy · frame`, и
/// это обязано совпасть с пропорциями картинки.
fn placement(fit: ImageFit, frame: f32, image: f32) -> (f32, f32, f32, f32) {
    let wider = image > frame;
    let (sx, sy) = match fit {
        ImageFit::Stretch => (1.0, 1.0),
        ImageFit::Contain if wider => (1.0, frame / image),
        ImageFit::Contain => (image / frame, 1.0),
        ImageFit::Cover if wider => (image / frame, 1.0),
        ImageFit::Cover => (1.0, frame / image),
    };
    (sx, sy, (1.0 - sx) / 2.0, (1.0 - sy) / 2.0)
}

/// Форма-рамка: единичный квадрат, в который картинка вписана со своими
/// пропорциями. `/BBox` обрезает то, что при заполнении вышло за край.
fn framed(doc: &mut Document, image: ObjectId, fit: ImageFit, frame: f32, aspect: f32) -> AppResult<ObjectId> {
    let (sx, sy, tx, ty) = placement(fit, frame, aspect);
    let ops = Content {
        operations: vec![
            lopdf::content::Operation::new("q", vec![]),
            lopdf::content::Operation::new("cm", super::matrix_operands([sx, 0.0, 0.0, sy, tx, ty])),
            lopdf::content::Operation::new("Do", vec![Object::Name(b"Im0".to_vec())]),
            lopdf::content::Operation::new("Q", vec![]),
        ],
    };
    let bytes = ops.encode().map_err(AppError::Pdf)?;
    Ok(doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => UNIT.to_object(),
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => Object::Reference(image) },
            },
        },
        bytes,
    )))
}

/// Меняет картинку `name` на странице на картинку из `bytes`.
pub fn replace_image(
    doc: &mut Document,
    page_id: ObjectId,
    name: &str,
    bytes: &[u8],
    fit: ImageFit,
    scope: ReplaceScope,
) -> AppResult<Replaced> {
    let names = xobjects(doc, page_id);
    let Some(old) = names.iter().find(|(n, _)| n == name).map(|(_, id)| *id) else {
        let images: Vec<String> = names
            .iter()
            .filter(|(_, id)| id.is_some_and(|id| image_stream(doc, id).is_some()))
            .map(|(n, _)| n.clone())
            .collect();
        return Err(AppError::msg(if images.is_empty() {
            format!("На странице нет картинки «{name}» — картинок в её ресурсах нет вовсе")
        } else {
            format!("На странице нет картинки «{name}». Есть: {}", images.join(", "))
        }));
    };
    let old = old.ok_or_else(|| AppError::msg(format!("«{name}» записан прямо в ресурсах, а не отдельным объектом")))?;
    let Some(old_stream) = image_stream(doc, old) else {
        let kind = doc
            .get_object(old)
            .ok()
            .and_then(|o| o.as_stream().ok())
            .and_then(|s| name_of(doc, &s.dict, b"Subtype"));
        return Err(AppError::msg(match kind.as_deref() {
            Some("Form") => format!("«{name}» — не картинка, а форма: внутри неё свой набор объектов"),
            _ => format!("«{name}» — не картинка"),
        }));
    };

    // Что описывает место картинки, а не её пиксели, — переносится.
    let carried: Vec<(Vec<u8>, Object)> = [b"OC".as_slice(), b"StructParent"]
        .iter()
        .filter_map(|key| old_stream.dict.get(key).ok().map(|v| (key.to_vec(), v.clone())))
        .collect();
    let old_aspect = {
        let w = integer(doc, &old_stream.dict, b"Width").unwrap_or(1).max(1) as f32;
        let h = integer(doc, &old_stream.dict, b"Height").unwrap_or(1).max(1) as f32;
        w / h
    };
    // Пропорции рамки берём с места, где картинка нарисована: генератор мог
    // и сам растянуть её при вставке.
    let frame = draws(doc, page_id)
        .into_iter()
        .find(|(drawn, _)| drawn == name)
        .and_then(|(_, ctm)| frame_aspect(ctm))
        .unwrap_or(old_aspect);
    let using = pages_using(doc, old);

    let image = imaging::embed_bytes(doc, bytes)?;
    let aspect = image.aspect();
    let needs_frame = fit != ImageFit::Stretch && (aspect / frame - 1.0).abs() > 0.01;
    let target = if needs_frame {
        framed(doc, image.id, fit, frame, aspect)?
    } else {
        image.id
    };
    if let Ok(dict) = doc.get_object_mut(target).and_then(Object::as_stream_mut).map(|s| &mut s.dict) {
        for (key, value) in carried {
            dict.set(key, value);
        }
    }

    let (target, untouched_pages) = match scope {
        ReplaceScope::Page => {
            // Ресурсы копируются в страницу: общий словарь соседей не меняется.
            pdfdoc::add_page_resource(doc, page_id, "XObject", name, target)?;
            (target, using.saturating_sub(1))
        }
        ReplaceScope::Document => {
            // Новый объект встаёт под номер старого: все ссылки на него, где
            // бы они ни были, теперь ведут к новой картинке.
            let object = doc
                .objects
                .remove(&target)
                .ok_or_else(|| AppError::msg("Внутренняя ошибка: новая картинка потерялась"))?;
            doc.objects.insert(old, object);
            (old, 0)
        }
    };

    Ok(Replaced {
        target,
        image,
        framed: needs_frame,
        untouched_pages,
    })
}

// ---------------------------------------------------------------------------
// Вставка
// ---------------------------------------------------------------------------

fn keep_aspect() -> bool {
    true
}

/// Новая картинка на странице.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageInsertion {
    pub page: u32,
    /// Рамка в координатах интерфейса. С сохранением пропорций — предел:
    /// картинка вписывается в неё по центру.
    pub rect: ViewRect,
    pub image_path: String,
    #[serde(default = "keep_aspect")]
    pub keep_aspect: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertReport {
    pub outcome: OpOutcome,
    /// Имя нового ресурса.
    pub name: String,
    /// Где картинка встала — в координатах интерфейса.
    pub rect: ViewRect,
    pub width: u32,
    pub height: u32,
}

/// Рамка картинки внутри предела: с пропорциями — по центру, во всю
/// большую из возможных сторон.
fn fit_inside(limit: ViewRect, aspect: f32, keep: bool) -> ViewRect {
    if !keep || aspect <= 0.0 {
        return limit;
    }
    let (width, height) = if limit.width / limit.height.max(1e-6) > aspect {
        (limit.height * aspect, limit.height)
    } else {
        (limit.width, limit.width / aspect)
    };
    ViewRect {
        left: limit.left + (limit.width - width) / 2.0,
        top: limit.top + (limit.height - height) / 2.0,
        width,
        height,
    }
}

/// Кладёт картинку из `bytes` на страницу в рамку `rect`.
///
/// Рисуется в экранном пространстве страницы (`PageSpace::to_pdf`), как блок
/// текста: на повёрнутом листе картинка стоит на экране прямо.
pub fn insert_image(
    doc: &mut Document,
    page_id: ObjectId,
    rect: ViewRect,
    bytes: &[u8],
    keep: bool,
) -> AppResult<(String, ViewRect, imaging::EmbeddedImage)> {
    check_view_rect(rect, "Рамка картинки")?;
    let space = PageSpace::of(doc, page_id);
    let image = imaging::embed_bytes(doc, bytes)?;
    let placed = fit_inside(rect, image.aspect(), keep);
    let name = pdfdoc::free_resource_name(doc, page_id, "XObject", "MPIm");
    pdfdoc::add_page_resource(doc, page_id, "XObject", &name, image.id)?;
    let bottom = space.height - placed.top - placed.height;
    let ops = Content {
        operations: vec![
            lopdf::content::Operation::new("q", vec![]),
            lopdf::content::Operation::new("cm", matrix_operands(space.to_pdf)),
            lopdf::content::Operation::new(
                "cm",
                matrix_operands([placed.width, 0.0, 0.0, placed.height, placed.left, bottom]),
            ),
            lopdf::content::Operation::new("Do", vec![Object::Name(name.as_bytes().to_vec())]),
            lopdf::content::Operation::new("Q", vec![]),
        ],
    };
    pdfdoc::overlay(doc, page_id, ops.encode().map_err(AppError::Pdf)?)?;
    Ok((name, placed, image))
}

// ---------------------------------------------------------------------------
// Удаление
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRemoval {
    pub page: u32,
    pub name: String,
    /// Какое из мест картинки на странице снять — номер в
    /// [`PageImage::placements`]. Пусто — все.
    #[serde(default)]
    pub placement: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveReport {
    pub outcome: OpOutcome,
    /// Сколько раз картинка была снята со страницы.
    pub removed: u32,
    /// Картинку на странице больше не рисует никто — имя снято из ресурсов.
    pub dropped: bool,
}

/// Снимает картинку `name` со страницы: одно место или все.
///
/// Номера мест — те же, что у [`list_images`]: по порядку `Do` этого имени в
/// потоке страницы. Внутрь форм правка не идёт: форма бывает общей у многих
/// страниц, и картинка пропала бы со всех.
pub fn remove_image(doc: &mut Document, page_id: ObjectId, name: &str, placement: Option<u32>) -> AppResult<(u32, bool)> {
    let raw = content::read_raw(doc, page_id)?.bytes;
    let ops = tokens::parse_ops(&raw)?;
    let drawn: Vec<std::ops::Range<usize>> = ops
        .iter()
        .filter(|op| op.operator == "Do")
        .filter(|op| matches!(op.operands.first(), Some(tokens::Operand::Name(n)) if n.as_slice() == name.as_bytes()))
        .map(|op| op.span.clone())
        .collect();
    if drawn.is_empty() {
        return Err(AppError::msg(format!(
            "Картинку «{name}» страница сама не рисует — она внутри формы или её нет вовсе"
        )));
    }
    let chosen: Vec<std::ops::Range<usize>> = match placement {
        Some(at) => vec![drawn
            .get(at as usize)
            .cloned()
            .ok_or_else(|| AppError::msg(format!("У картинки «{name}» на странице мест: {}, а не {}", drawn.len(), at + 1)))?],
        None => drawn.clone(),
    };
    let mut updated = raw;
    for span in chosen.iter().rev() {
        updated.splice(span.clone(), Vec::new()).for_each(drop);
    }
    tokens::parse_ops(&updated)?;
    content::replace_page_content(doc, page_id, updated)?;

    let dropped = chosen.len() == drawn.len();
    if dropped {
        // Ресурсы копируются в страницу: общий словарь соседей не меняется.
        let mut resources = pdfdoc::effective_resources(doc, page_id);
        let bucket = resources
            .get(b"XObject")
            .ok()
            .map(|o| resolve(doc, o))
            .and_then(|o| o.as_dict().ok())
            .cloned();
        if let Some(mut bucket) = bucket {
            bucket.remove(name.as_bytes());
            resources.set("XObject", Object::Dictionary(bucket));
            doc.get_dictionary_mut(page_id)?.set("Resources", Object::Dictionary(resources));
        }
    }
    Ok((chosen.len() as u32, dropped))
}

// ---------------------------------------------------------------------------
// Трансформация
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageTransform {
    pub page: u32,
    pub name: String,
    /// Какое место картинки — номер в [`PageImage::placements`].
    pub placement: u32,
    /// Как картинка должна стоять.
    pub shape: ImageShape,
}

/// Ставит одно место картинки так, как задано: положение, стороны, поворот,
/// отражение.
///
/// Прежняя матрица места `C` известна из разбора потока, новая `N` — из
/// `shape`. Перед `Do` дописывается `q A cm`, где `A = N · C⁻¹`: тогда
/// `A · C = N`, и картинка встаёт ровно как задано, где бы её ни поставил
/// генератор и сколько бы `cm` ни было вокруг.
pub fn transform_image(doc: &mut Document, page_id: ObjectId, name: &str, placement: u32, shape: ImageShape) -> AppResult<()> {
    let values = [shape.center_x, shape.center_y, shape.width, shape.height, shape.rotation];
    if values.iter().any(|v| !v.is_finite()) || shape.width < 0.5 || shape.height < 0.5 {
        return Err(AppError::msg("У картинки должны остаться ширина и высота — хотя бы полпункта"));
    }
    let space = PageSpace::of(doc, page_id);
    let raw = content::read_raw(doc, page_id)?.bytes;
    let ops = tokens::parse_ops(&raw)?;
    let mut ctm = IDENTITY;
    let mut stack: Vec<Matrix> = Vec::new();
    let mut seen = 0u32;
    let mut found = None;
    for op in &ops {
        match op.operator.as_str() {
            "q" => stack.push(ctm),
            "Q" => ctm = stack.pop().unwrap_or(IDENTITY),
            "cm" => {
                let v: Vec<f32> = op.operands.iter().filter_map(tokens::Operand::number).collect();
                if v.len() == 6 {
                    ctm = multiply([v[0], v[1], v[2], v[3], v[4], v[5]], ctm);
                }
            }
            "Do" if matches!(op.operands.first(), Some(tokens::Operand::Name(n)) if n.as_slice() == name.as_bytes()) => {
                if seen == placement {
                    found = Some((op.span.clone(), ctm));
                    break;
                }
                seen += 1;
            }
            _ => {}
        }
    }
    let (span, current) = found.ok_or_else(|| {
        AppError::msg(format!("Места №{} у картинки «{name}» на странице нет — список устарел", placement + 1))
    })?;
    let back = invert(current).ok_or_else(|| AppError::msg("Картинка нарисована вырожденной матрицей — её не повернуть"))?;
    let step = multiply(matrix_of(&space, shape), back);

    let mut bytes = b"q ".to_vec();
    for value in step {
        bytes.extend(super::text::number_bytes(value));
        bytes.push(b' ');
    }
    bytes.extend_from_slice(b"cm ");
    bytes.extend_from_slice(&raw[span.clone()]);
    bytes.extend_from_slice(b" Q");
    let mut updated = raw;
    updated.splice(span, bytes).for_each(drop);
    tokens::parse_ops(&updated)?;
    content::replace_page_content(doc, page_id, updated)?;
    Ok(())
}

/// Трансформирует картинку и пишет результат в новый файл.
pub fn transform(source: &SourceRef, request: &ImageTransform, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, request.page)?;
    transform_image(&mut doc, page_id, &request.name, request.placement, request.shape)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save_cached(doc, output, source.password())?;
    Ok(OpOutcome::single(output, total, timer.ms()))
}

// ---------------------------------------------------------------------------
// Извлечение
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageExtraction {
    pub page: u32,
    pub name: String,
    /// Куда сохранить. Формат — по расширению: `.jpg`, `.png` или `.jp2`.
    pub output: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractReport {
    pub outcome: OpOutcome,
    pub width: u32,
    pub height: u32,
    /// Байты сжатой картинки ушли в файл как есть, без раскодирования.
    pub verbatim: bool,
}

/// Сжатие, при котором картинку можно отдать файлом как есть.
fn verbatim_format(stream: &Stream) -> Option<&'static str> {
    let filters = stream.filters().ok()?;
    match filters.as_slice() {
        [only] if *only == b"DCTDecode" => Some("jpg"),
        [only] if *only == b"JPXDecode" => Some("jp2"),
        _ => None,
    }
}

fn extension_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Раскодирует картинку средствами PDFium.
///
/// Ресурсных имён PDFium не знает, поэтому картинка находится по своим
/// пикселям и месту: среди объектов-картинок страницы с той же шириной и
/// высотой берётся ближайший к месту, где страница рисует `name`.
fn decode_with_pdfium(
    path: &Path,
    password: Option<&str>,
    page: u32,
    pixels: (i64, i64),
    place: Option<Rect>,
) -> AppResult<image::DynamicImage> {
    let document = pdfium_engine::open(path, password)?;
    let sheet = document
        .pages()
        .get((page - 1) as i32)
        .map_err(|e| AppError::msg(format!("PDFium не открыл страницу {page}: {e}")))?;
    let mut best: Option<(f32, image::DynamicImage)> = None;
    for object in sheet.objects().iter() {
        let Some(picture) = object.as_image_object() else { continue };
        let size = (
            picture.width().map(i64::from).unwrap_or(-1),
            picture.height().map(i64::from).unwrap_or(-1),
        );
        if size != pixels {
            continue;
        }
        let distance = match (place, object.bounds()) {
            (Some(want), Ok(bounds)) => {
                (bounds.left().value - want.x0).abs()
                    + (bounds.bottom().value - want.y0).abs()
                    + (bounds.right().value - want.x1).abs()
                    + (bounds.top().value - want.y1).abs()
            }
            _ => 0.0,
        };
        if best.as_ref().is_some_and(|(d, _)| *d <= distance) {
            continue;
        }
        if let Ok(decoded) = picture.get_raw_image() {
            best = Some((distance, decoded));
        }
    }
    best.map(|(_, decoded)| decoded).ok_or_else(|| {
        AppError::msg("PDFium не нашёл эту картинку среди объектов страницы — возможно, она внутри формы")
    })
}

/// Сохраняет картинку `name` страницы в файл.
pub fn extract(source: &SourceRef, request: &ImageExtraction) -> AppResult<ExtractReport> {
    let timer = Timer::start();
    let input = source.as_path();
    let output = Path::new(&request.output);
    let doc = pdfdoc::load(&input, source.password())?;
    let page_id = super::page_id(&doc, request.page)?;
    let id = xobjects(&doc, page_id)
        .into_iter()
        .find(|(n, _)| *n == request.name)
        .and_then(|(_, id)| id)
        .ok_or_else(|| AppError::msg(format!("На странице нет картинки «{}»", request.name)))?;
    let stream = image_stream(&doc, id).ok_or_else(|| AppError::msg(format!("«{}» — не картинка", request.name)))?;
    let width = integer(&doc, &stream.dict, b"Width").unwrap_or(0);
    let height = integer(&doc, &stream.dict, b"Height").unwrap_or(0);
    let wanted = extension_of(output);
    let wanted = match wanted.as_str() {
        "jpeg" => "jpg".to_string(),
        other => other.to_string(),
    };
    if !["jpg", "png", "jp2"].contains(&wanted.as_str()) {
        return Err(AppError::msg("Картинку можно сохранить в .jpg, .png или .jp2"));
    }

    let verbatim = verbatim_format(stream) == Some(wanted.as_str());
    if verbatim {
        std::fs::write(output, &stream.content)
            .map_err(|e| AppError::msg(format!("Не удалось записать {}: {e}", output.display())))?;
    } else if wanted == "jp2" {
        return Err(AppError::msg("В JPEG 2000 сохраняется только картинка, которая так и записана в документе"));
    } else {
        // Место — в пространстве страницы PDF: в нём же отдаёт рамки PDFium.
        let place = draws(&doc, page_id)
            .into_iter()
            .find(|(drawn, _)| *drawn == request.name)
            .map(|(_, ctm)| transform_rect(ctm, UNIT));
        drop(doc);
        let decoded = decode_with_pdfium(&input, source.password(), request.page, (width, height), place)?;
        let format = if wanted == "jpg" { image::ImageFormat::Jpeg } else { image::ImageFormat::Png };
        // В JPEG прозрачности нет: альфа-канал без этого вызвал бы отказ.
        let decoded = if wanted == "jpg" { image::DynamicImage::ImageRgb8(decoded.to_rgb8()) } else { decoded };
        decoded
            .save_with_format(output, format)
            .map_err(|e| AppError::msg(format!("Не удалось записать {}: {e}", output.display())))?;
    }

    let mut outcome = OpOutcome::single(output, 1, timer.ms());
    if verbatim {
        outcome = outcome.note("Картинка сохранена как лежит в документе — без пересжатия");
    }
    Ok(ExtractReport {
        outcome,
        width: width.max(0) as u32,
        height: height.max(0) as u32,
        verbatim,
    })
}

// ---------------------------------------------------------------------------
// Файловые обёртки для команд
// ---------------------------------------------------------------------------

/// Вставляет картинку и пишет результат в новый файл.
pub fn insert(source: &SourceRef, request: &ImageInsertion, output: &Path) -> AppResult<InsertReport> {
    let timer = Timer::start();
    let bytes = std::fs::read(&request.image_path)
        .map_err(|e| AppError::msg(format!("Не удалось прочитать картинку {}: {e}", request.image_path)))?;
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, request.page)?;
    let (name, rect, image) = insert_image(&mut doc, page_id, request.rect, &bytes, request.keep_aspect)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save_cached(doc, output, source.password())?;
    Ok(InsertReport {
        outcome: OpOutcome::single(output, total, timer.ms()),
        name,
        rect,
        width: image.width,
        height: image.height,
    })
}

/// Снимает картинку со страницы и пишет результат в новый файл.
pub fn remove(source: &SourceRef, request: &ImageRemoval, output: &Path) -> AppResult<RemoveReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, request.page)?;
    let (removed, dropped) = remove_image(&mut doc, page_id, &request.name, request.placement)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save_cached(doc, output, source.password())?;
    Ok(RemoveReport {
        outcome: OpOutcome::single(output, total, timer.ms()),
        removed,
        dropped,
    })
}

/// Картинки страницы документа.
pub fn list(source: &SourceRef, page: u32) -> AppResult<Vec<PageImage>> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    Ok(list_images(&doc, page_id))
}

/// Заменяет картинку и пишет результат в новый файл.
pub fn replace(source: &SourceRef, request: &ImageReplacement, output: &Path) -> AppResult<ReplaceReport> {
    let timer = Timer::start();
    let bytes = std::fs::read(&request.image_path).map_err(|e| {
        AppError::msg(format!("Не удалось прочитать картинку {}: {e}", request.image_path))
    })?;
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, request.page)?;
    let done = replace_image(&mut doc, page_id, &request.name, &bytes, request.fit, request.scope)?;

    // Сведения о самой картинке, а не о форме-рамке вокруг неё.
    let image_dict = doc
        .get_object(done.image.id)
        .ok()
        .and_then(|o| o.as_stream().ok())
        .map(|s| s.dict.clone())
        .unwrap_or_default();
    let color_space = name_of(&doc, &image_dict, b"ColorSpace");
    let filter = name_of(&doc, &image_dict, b"Filter");

    let total = pdfdoc::page_count(&doc);
    pdfdoc::save_cached(doc, output, source.password())?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    if done.untouched_pages > 0 {
        outcome = outcome.note(format!(
            "Эта же картинка есть ещё на страницах: {} — там осталась прежняя",
            done.untouched_pages
        ));
    }
    Ok(ReplaceReport {
        outcome,
        name: request.name.clone(),
        width: done.image.width,
        height: done.image.height,
        color_space,
        filter,
        framed: done.framed,
        untouched_pages: done.untouched_pages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Все картинки документа по объектам: проверить, что осиротевшие ушли
    /// при сохранении, а нужные соседу остались.
    fn image_objects(doc: &Document) -> HashMap<ObjectId, (i64, i64)> {
        doc.objects
            .keys()
            .filter_map(|id| {
                let s = image_stream(doc, *id)?;
                Some((*id, (integer(doc, &s.dict, b"Width")?, integer(doc, &s.dict, b"Height")?)))
            })
            .collect()
    }

    fn jpeg(width: u32, height: u32, colour: [u8; 3]) -> Vec<u8> {
        let image = image::RgbImage::from_pixel(width, height, image::Rgb(colour));
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
            .encode_image(&image)
            .unwrap();
        out
    }

    /// Старая картинка со всем, что в новом словаре оказаться не должно:
    /// предиктор, инверсия, маска.
    fn old_image(doc: &mut Document, width: i64, height: i64) -> ObjectId {
        let mask = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => width, "Height" => height,
                          "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
            vec![255; (width * height) as usize],
        ));
        doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => width, "Height" => height,
                "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8,
                "DecodeParms" => dictionary! { "Predictor" => 15, "Columns" => width, "Colors" => 3 },
                "Decode" => vec![1.into(), 0.into(), 1.into(), 0.into(), 1.into(), 0.into()],
                "SMask" => Object::Reference(mask),
                "OC" => dictionary! { "Type" => "OCG", "Name" => Object::string_literal("Layer") },
            },
            vec![0; (width * height * 3) as usize],
        ))
    }

    /// Две страницы с **общим** словарём ресурсов, унаследованным от
    /// `/Pages`, — самый коварный случай для правки на месте.
    fn document(width: i64, height: i64) -> (Document, Vec<ObjectId>, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let image = old_image(&mut doc, width, height);
        let pages_id = doc.new_object_id();
        let content = doc.add_object(Stream::new(
            dictionary! {},
            format!("q {} 0 0 {} 50 100 cm /Im1 Do Q", width * 2, height * 2).into_bytes(),
        ));
        let resources = doc.add_object(dictionary! { "XObject" => dictionary! { "Im1" => Object::Reference(image) } });
        let mut kids = Vec::new();
        for _ in 0..2 {
            kids.push(doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
            }));
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
                "Count" => 2,
                "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
                "Resources" => Object::Reference(resources),
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, kids, image)
    }

    fn bound(doc: &Document, page: ObjectId) -> ObjectId {
        xobjects(doc, page)
            .into_iter()
            .find(|(n, _)| n == "Im1")
            .and_then(|(_, id)| id)
            .unwrap()
    }

    #[test]
    fn images_are_listed_with_their_place_on_the_page() {
        let (doc, pages, _) = document(40, 20);
        let images = list_images(&doc, pages[0]);
        assert_eq!(images.len(), 1);
        let image = &images[0];
        assert_eq!((image.name.as_str(), image.width, image.height), ("Im1", 40, 20));
        assert_eq!(image.pages_using, 2);
        assert!(image.has_mask);
        // `q 80 0 0 40 50 100 cm`: левый край 50, верх 800 − 140 = 660.
        let place = image.placements[0];
        assert!((place.left - 50.0).abs() < 1e-3 && (place.top - 660.0).abs() < 1e-3, "{place:?}");
        assert!((place.width - 80.0).abs() < 1e-3 && (place.height - 40.0).abs() < 1e-3);
    }

    #[test]
    fn a_jpeg_of_the_same_shape_replaces_the_image_on_one_page_only() {
        let (mut doc, pages, old) = document(40, 20);
        let done = replace_image(&mut doc, pages[0], "Im1", &jpeg(80, 40, [200, 0, 0]), ImageFit::Contain, ReplaceScope::Page)
            .unwrap();
        assert!(!done.framed, "пропорции те же — рамка не нужна");
        assert_eq!(done.untouched_pages, 1);

        let new = bound(&doc, pages[0]);
        assert_ne!(new, old);
        assert_eq!(bound(&doc, pages[1]), old, "соседняя страница обязана видеть старую картинку");

        let dict = &doc.get_object(new).unwrap().as_stream().unwrap().dict;
        assert_eq!(dict.get(b"Filter").unwrap().as_name().unwrap(), b"DCTDecode");
        assert_eq!(dict.get(b"Width").unwrap().as_i64().unwrap(), 80);
        assert_eq!(dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceRGB");
        for stale in [&b"DecodeParms"[..], b"Decode", b"SMask", b"Mask", b"ImageMask"] {
            assert!(!dict.has(stale), "в новом словаре остался {}", String::from_utf8_lossy(stale));
        }
        assert!(dict.has(b"OC"), "слой видимости описывает место и обязан переехать");
    }

    #[test]
    fn document_scope_replaces_every_use() {
        let (mut doc, pages, old) = document(40, 20);
        replace_image(&mut doc, pages[0], "Im1", &jpeg(80, 40, [0, 0, 200]), ImageFit::Contain, ReplaceScope::Document)
            .unwrap();
        assert_eq!(bound(&doc, pages[0]), old);
        assert_eq!(bound(&doc, pages[1]), old);
        let dict = &doc.get_object(old).unwrap().as_stream().unwrap().dict;
        assert_eq!(dict.get(b"Filter").unwrap().as_name().unwrap(), b"DCTDecode");
    }

    #[test]
    fn another_shape_is_framed_to_keep_its_proportions() {
        let (mut doc, pages, _) = document(40, 20);
        // Квадрат в рамку 2 : 1 — «целиком»: по высоте во всю рамку, по
        // ширине половина, посередине.
        let done = replace_image(&mut doc, pages[0], "Im1", &jpeg(30, 30, [0, 200, 0]), ImageFit::Contain, ReplaceScope::Page)
            .unwrap();
        assert!(done.framed);
        let form = doc.get_object(bound(&doc, pages[0])).unwrap().as_stream().unwrap();
        assert_eq!(form.dict.get(b"Subtype").unwrap().as_name().unwrap(), b"Form");
        let ops = Content::decode(&form.content).unwrap().operations;
        let cm: Vec<f32> = ops[1].operands.iter().map(|o| o.as_float().unwrap()).collect();
        assert_eq!(cm, [0.5, 0.0, 0.0, 1.0, 0.25, 0.0]);
    }

    #[test]
    fn placement_keeps_proportions_for_every_fit() {
        // Рамка 2 : 1, картинка 1 : 1.
        assert_eq!(placement(ImageFit::Contain, 2.0, 1.0), (0.5, 1.0, 0.25, 0.0));
        assert_eq!(placement(ImageFit::Cover, 2.0, 1.0), (1.0, 2.0, 0.0, -0.5));
        assert_eq!(placement(ImageFit::Stretch, 2.0, 1.0), (1.0, 1.0, 0.0, 0.0));
        // Картинка шире рамки.
        assert_eq!(placement(ImageFit::Contain, 1.0, 2.0), (1.0, 0.5, 0.0, 0.25));
        // На бумаге пропорции обязаны совпасть с картинкой: sx/sy · рамка.
        for (fit, frame, image) in [(ImageFit::Contain, 1.5, 0.7), (ImageFit::Cover, 0.6, 1.9)] {
            let (sx, sy, _, _) = placement(fit, frame, image);
            assert!((sx / sy * frame - image).abs() < 1e-5);
        }
    }

    #[test]
    fn a_missing_name_lists_what_is_there() {
        let (mut doc, pages, _) = document(40, 20);
        let error = replace_image(&mut doc, pages[0], "Im9", &jpeg(8, 8, [0; 3]), ImageFit::Contain, ReplaceScope::Page)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Im9") && error.contains("Im1"), "{error}");
    }

    #[test]
    fn a_form_is_not_taken_for_an_image() {
        let (mut doc, pages, _) = document(40, 20);
        let form = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => UNIT.to_object() },
            Vec::new(),
        ));
        pdfdoc::add_page_resource(&mut doc, pages[0], "XObject", "Fm1", form).unwrap();
        let error = replace_image(&mut doc, pages[0], "Fm1", &jpeg(8, 8, [0; 3]), ImageFit::Contain, ReplaceScope::Page)
            .unwrap_err()
            .to_string();
        assert!(error.contains("форма"), "{error}");
    }

    #[test]
    fn a_broken_file_is_an_error_and_the_page_is_left_alone() {
        let (mut doc, pages, old) = document(40, 20);
        assert!(replace_image(&mut doc, pages[0], "Im1", b"not an image", ImageFit::Contain, ReplaceScope::Page).is_err());
        assert_eq!(bound(&doc, pages[0]), old);
    }

    /// Квадратная картинка в широкую рамку — по центру и квадратом: рамка —
    /// предел, а не форма. Список картинок видит её там же, где она встала.
    #[test]
    fn an_inserted_picture_keeps_its_shape_inside_the_frame() {
        let (mut doc, pages, _) = document(40, 20);
        let frame = ViewRect { left: 100.0, top: 100.0, width: 200.0, height: 100.0 };
        let (name, placed, image) = insert_image(&mut doc, pages[0], frame, &jpeg(30, 30, [0, 0, 200]), true).unwrap();
        assert_eq!((image.width, image.height), (30, 30));
        assert!((placed.left - 150.0).abs() < 1e-3 && (placed.width - 100.0).abs() < 1e-3, "{placed:?}");
        assert!((placed.top - 100.0).abs() < 1e-3 && (placed.height - 100.0).abs() < 1e-3, "{placed:?}");
        let listed = list_images(&doc, pages[0]);
        let ours = listed.iter().find(|i| i.name == name).expect("новая картинка в списке");
        let seen = ours.placements[0];
        assert!((seen.left - placed.left).abs() < 1e-2 && (seen.top - placed.top).abs() < 1e-2, "{seen:?} против {placed:?}");
        assert!(listed.iter().any(|i| i.name == "Im1"), "прежняя картинка пропала");
        // Растянуть — значит занять рамку целиком.
        let (_, stretched, _) = insert_image(&mut doc, pages[0], frame, &jpeg(30, 30, [0, 0, 200]), false).unwrap();
        assert_eq!(stretched, frame);
    }

    /// Снятая картинка уходит и из потока, и из ресурсов страницы, а соседняя
    /// страница с общими потоком и ресурсами её по-прежнему рисует.
    #[test]
    fn a_removed_picture_leaves_the_page_and_its_resources_but_not_the_neighbour() {
        let (mut doc, pages, _) = document(40, 20);
        let (removed, dropped) = remove_image(&mut doc, pages[0], "Im1", None).unwrap();
        assert_eq!((removed, dropped), (1, true));
        assert!(list_images(&doc, pages[0]).is_empty(), "картинка осталась в ресурсах страницы");
        let raw = String::from_utf8_lossy(&content::read_raw(&doc, pages[0]).unwrap().bytes).into_owned();
        assert!(!raw.contains("Do"), "{raw}");
        let neighbour = list_images(&doc, pages[1]);
        assert_eq!(neighbour.len(), 1);
        assert_eq!(neighbour[0].placements.len(), 1, "соседняя страница перестала рисовать картинку");
        assert!(remove_image(&mut doc, pages[0], "Im1", None).is_err(), "снимать уже нечего");
    }

    /// Одно место из двух: второе остаётся, и имя из ресурсов не уходит.
    #[test]
    fn one_of_two_placements_is_removed_alone() {
        let (mut doc, pages, _) = document(40, 20);
        let twice = b"q 80 0 0 40 50 100 cm /Im1 Do Q q 80 0 0 40 300 500 cm /Im1 Do Q".to_vec();
        content::replace_page_content(&mut doc, pages[0], twice).unwrap();
        let (removed, dropped) = remove_image(&mut doc, pages[0], "Im1", Some(1)).unwrap();
        assert_eq!((removed, dropped), (1, false));
        let left = &list_images(&doc, pages[0])[0];
        assert_eq!(left.placements.len(), 1);
        assert!((left.placements[0].left - 50.0).abs() < 1e-3, "{:?}", left.placements);
        assert!(remove_image(&mut doc, pages[0], "Im1", Some(5)).is_err());
    }

    /// Положение, стороны, поворот и отражение уходят в файл и читаются
    /// обратно теми же; соседнее место той же картинки не двигается.
    #[test]
    fn a_transformed_picture_reads_back_as_it_was_set() {
        let (mut doc, pages, _) = document(40, 20);
        let twice = b"q 80 0 0 40 50 100 cm /Im1 Do Q q 80 0 0 40 300 500 cm /Im1 Do Q".to_vec();
        content::replace_page_content(&mut doc, pages[0], twice).unwrap();
        let before = list_images(&doc, pages[0]).remove(0).shapes;
        // `80 0 0 40 50 100`: середина (90, 120) в PDF — в интерфейсе 800 − 120.
        let first = before[0];
        assert!((first.center_x - 90.0).abs() < 1e-3 && (first.center_y - 680.0).abs() < 1e-3, "{first:?}");
        assert!((first.width - 80.0).abs() < 1e-3 && (first.height - 40.0).abs() < 1e-3 && first.rotation.abs() < 1e-3 && !first.flipped);

        for wanted in [
            ImageShape { center_x: 200.0, center_y: 300.0, width: 120.0, height: 30.0, rotation: 90.0, flipped: false },
            ImageShape { center_x: 150.0, center_y: 250.0, width: 60.0, height: 90.0, rotation: -35.0, flipped: true },
        ] {
            transform_image(&mut doc, pages[0], "Im1", 0, wanted).unwrap();
            let after = list_images(&doc, pages[0]).remove(0).shapes;
            let got = after[0];
            for (a, b) in [(got.center_x, wanted.center_x), (got.center_y, wanted.center_y), (got.width, wanted.width), (got.height, wanted.height), (got.rotation, wanted.rotation)] {
                assert!((a - b).abs() < 1e-2, "{got:?} против {wanted:?}");
            }
            assert_eq!(got.flipped, wanted.flipped);
            assert_eq!(after[1], before[1], "второе место той же картинки сдвинулось");
        }
        assert!(transform_image(&mut doc, pages[0], "Im1", 0, ImageShape { width: 0.0, ..before[0] }).is_err());
        assert!(transform_image(&mut doc, pages[0], "Im1", 7, before[0]).is_err());
    }

    /// На повёрнутой странице поворот считается на экране, как его видит
    /// человек, а не в собственных координатах страницы.
    #[test]
    fn rotation_is_on_screen_even_on_a_turned_page() {
        let (mut doc, pages, _) = document(40, 20);
        doc.get_dictionary_mut(pages[0]).unwrap().set("Rotate", 90);
        let shape = ImageShape { center_x: 300.0, center_y: 200.0, width: 100.0, height: 50.0, rotation: 30.0, flipped: false };
        transform_image(&mut doc, pages[0], "Im1", 0, shape).unwrap();
        let got = list_images(&doc, pages[0]).remove(0).shapes[0];
        assert!((got.rotation - 30.0).abs() < 1e-2 && (got.center_x - 300.0).abs() < 1e-2 && (got.center_y - 200.0).abs() < 1e-2, "{got:?}");
    }

    /// JPEG уходит в файл байт в байт, как лежит в документе.
    #[test]
    fn a_jpeg_is_extracted_byte_for_byte() {
        let dir = std::env::temp_dir().join(format!("marinpdf-extract-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut doc, pages, _) = document(40, 20);
        let bytes = jpeg(64, 32, [10, 120, 200]);
        let (name, _, image) = insert_image(&mut doc, pages[0], ViewRect { left: 10.0, top: 10.0, width: 64.0, height: 32.0 }, &bytes, true).unwrap();
        let embedded = doc.get_object(image.id).unwrap().as_stream().unwrap().content.clone();
        let pdf = dir.join("in.pdf");
        pdfdoc::save(&mut doc, &pdf).unwrap();
        let out = dir.join("picture.jpg");
        let report = extract(
            &SourceRef { path: pdf.to_string_lossy().into_owned(), pages: None, password: None },
            &ImageExtraction { page: 1, name, output: out.to_string_lossy().into_owned() },
        )
        .unwrap();
        assert!(report.verbatim);
        assert_eq!((report.width, report.height), (64, 32));
        assert_eq!(std::fs::read(&out).unwrap(), embedded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Осиротевшая картинка уходит при сохранении, а та, что ещё нужна
    /// соседу, остаётся.
    #[test]
    fn saving_keeps_only_images_that_are_still_used() {
        let dir = std::env::temp_dir().join(format!("marinpdf-editor-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.pdf");

        let (mut doc, pages, _) = document(40, 20);
        replace_image(&mut doc, pages[0], "Im1", &jpeg(80, 40, [9, 9, 9]), ImageFit::Contain, ReplaceScope::Page).unwrap();
        pdfdoc::save(&mut doc, &path).unwrap();
        let sizes: Vec<(i64, i64)> = image_objects(&pdfdoc::load(&path, None).unwrap()).into_values().collect();
        assert!(sizes.contains(&(80, 40)) && sizes.contains(&(40, 20)), "{sizes:?}");

        let (mut doc, pages, _) = document(40, 20);
        replace_image(&mut doc, pages[0], "Im1", &jpeg(80, 40, [9, 9, 9]), ImageFit::Contain, ReplaceScope::Document).unwrap();
        pdfdoc::save(&mut doc, &path).unwrap();
        let sizes: Vec<(i64, i64)> = image_objects(&pdfdoc::load(&path, None).unwrap()).into_values().collect();
        assert!(!sizes.contains(&(40, 20)), "старая картинка никому не нужна, а осталась: {sizes:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
