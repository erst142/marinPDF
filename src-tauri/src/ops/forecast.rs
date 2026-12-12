//! Прогноз размера файла после сжатия.
//!
//! ## Зачем
//!
//! Человек жмёт «Сжать» и узнаёт размер только потом. Прогноз отвечает на
//! вопрос заранее: «сколько примерно будет весить файл, если выбрать такой-то
//! уровень и такое разрешение».
//!
//! ## Как считается
//!
//! Оценка идёт по тем же правилам, что и само сжатие (см. модуль optimize): для
//! каждой картинки решается, пережмёт её компрессор или оставит как есть, и
//! считается ожидаемый размер. Размер JPEG оценивается по плотности
//! исходника — сколько байт на пиксель он занимает сейчас, — и переносится на
//! новое качество.
//!
//! Остальное в файле — шрифты, потоки страниц, словари — сжимается по своим
//! правилам, и каждая часть учитывается отдельно.
//!
//! Чего прогноз **не** делает: он не перекодирует картинки. А это и есть
//! половина работы сжатия, и без неё точный размер не узнать. Поэтому оценка
//! приблизительная — она годится, чтобы сравнивать режимы между собой, а не
//! чтобы обещать точные байты.

use std::collections::{HashMap, HashSet};

use lopdf::{Document, Object, ObjectId, Stream};

use crate::error::AppResult;
use crate::ops::jpegsource;
use crate::ops::{SourceRef, optimize};
use crate::pdfdoc;
use crate::util;

/// Качество, при котором плотность байтов считается базовой.
const BASE_QUALITY: u8 = 82;
/// Байт на пиксель у фотографии при базовом качестве.
const PHOTO_BPP: f64 = 0.17;
/// Плотность исходника: ниже этого — перед нами текст, выше — шум или фотография.
const CLASS_MIN: f64 = 0.3;
const CLASS_MAX: f64 = 2.0;
/// Во сколько раз страница с текстом весит меньше фотографии той же площади.
const TEXT_FACTOR: f64 = 0.5;
/// Сколько раз страница с текстом сжимается в один бит на пиксель.
const TEXT_COMPRESSION: f64 = 12.0;
/// Во сколько раз уменьшаются встроенные шрифты: лишние глифы выбрасывают.
const FONT_FACTOR: f64 = 0.7;
/// Во сколько раз уменьшаются прочие потоки: их жмут заново.
const STREAM_FACTOR: f64 = 0.92;
/// Во сколько раз уменьшается всё остальное: словари уезжают в объектные
/// потоки, а таблица ссылок — в поток ссылок.
const STRUCTURE_FACTOR: f64 = 0.3;
/// Во сколько раз уменьшается картинка, которую оставили как есть: её
/// перепаковывают без потерь — меняются только таблицы Хаффмана.
const KEPT_JPEG_FACTOR: f64 = 0.93;
/// Во сколько раз уменьшается картинка со стандартными таблицами Хаффмана:
/// там своя сборка выигрывает в разы.
const STANDARD_TABLES_FACTOR: f64 = 0.65;
/// Во сколько раз картинка после пережатия меньше, чем показывает перенос
/// плотности исходника.
///
/// Кодировщик у нас лучше исходного (треллис, оптимальные таблицы Хаффмана),
/// а уменьшение сглаживает картинку. Обе причины работают в одну сторону —
/// результат выходит меньше переноса плотности.
const JPEG_RECODE_FACTOR: f64 = 0.92;
const KEPT_STREAM_FACTOR: f64 = 0.95;
/// Во сколько раз серый JPEG меньше цветного.
const GREY_FACTOR: f64 = 0.5;

/// Что ждём от сжатия: сколько примерно будет весить файл.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeForecast {
    /// Размер исходного файла.
    pub original_size: u64,
    /// Ожидаемый размер результата.
    pub estimated_size: u64,
    /// Картинок, которые по прогнозу пережмутся.
    pub images_reshaped: u32,
    /// Картинок, которые останутся как есть.
    pub images_kept: u32,
    /// Оценка грубая: документ устроен нестандартно, и цифра может врать.
    pub approximate: bool,
}

/// Плотность JPEG относительно базового качества.
///
/// Размер зависит от качества нелинейно: низкие значения режут сильнее, чем
/// высокие добавляют. Показатель степени подобран по замерам кодировщика.
fn quality_factor(quality: u8) -> f64 {
    (quality as f64 / BASE_QUALITY as f64).powf(1.8)
}

/// Прогноз размера файла по выбранным параметрам сжатия.
pub fn estimate_size(
    source: &SourceRef,
    options: &optimize::CompressOptions,
) -> AppResult<SizeForecast> {
    let path = source.as_path();
    let original_size = util::file_size(&path);
    // Документ берём из кэша без копии: прогноз спрашивают часто, а копия
    // большого скана — это сотни мегабайт лишнего перекладывания.
    crate::doccache::read(&path, source.password(), |doc| {
        estimate_in(doc, original_size, options)
    })
}

/// Прогноз по разобранному документу.
fn estimate_in(
    doc: &Document,
    original_size: u64,
    options: &optimize::CompressOptions,
) -> SizeForecast {
    // Обход страниц прерывает только отмена, а прогноз отменять нечем. При
    // неудаче считаем, что картинок нет, — прогноз станет грубее, но не
    // выдуманным.
    let usage =
        optimize::measure_images(doc, &crate::ops::cancel::Watch::quiet()).unwrap_or_default();
    let masks = optimize::mask_ids(doc);
    let thumbnails = thumbnail_ids(doc);
    let fonts = font_program_ids(doc);

    // Параметры — ровно те, что получит компрессор.
    let (target_dpi, quality) = match options.level.image_params() {
        Some((dpi, quality)) => (
            options.target_dpi.unwrap_or(dpi).max(36),
            options.jpeg_quality.unwrap_or(quality).clamp(10, 100),
        ),
        // Без потерь картинки не трогают вовсе.
        None => (0, 0),
    };
    let settings = optimize::ShrinkSettings {
        target_dpi,
        quality,
        grayscale: options.grayscale,
        jbig2: options.jbig2,
        progressive: true,
        normalize_background: options.normalize_background,
        deskew: options.deskew,
    };
    let forecast = Forecast {
        doc,
        usage: &usage,
        target_dpi,
        quality,
        settings,
    };

    // Кому какая маска принадлежит: маску ведёт её хозяйка.
    let mut host_of: HashMap<ObjectId, ObjectId> = HashMap::new();
    for (id, object) in &doc.objects {
        let Ok(stream) = object.as_stream() else {
            continue;
        };
        if !optimize::is_image(stream) {
            continue;
        }
        for key in [b"SMask".as_slice(), b"Mask".as_slice()] {
            if let Ok(mask) = stream.dict.get(key).and_then(Object::as_reference) {
                host_of.insert(mask, *id);
            }
        }
    }

    let mut images_now: u64 = 0;
    let mut images_after: u64 = 0;
    let mut fonts_now: u64 = 0;
    let mut other_now: u64 = 0;
    let mut thumbs_now: u64 = 0;
    let mut reshaped = 0u32;
    let mut kept = 0u32;
    let mut scales: HashMap<ObjectId, f64> = HashMap::new();

    for (id, object) in &doc.objects {
        let Ok(stream) = object.as_stream() else {
            continue;
        };
        let len = stream.content.len() as u64;
        // Шрифт: его урежут, глифов без текста в файле не будет.
        if fonts.contains(id) {
            fonts_now += len;
            continue;
        }
        if !optimize::is_image(stream) {
            other_now += len;
            continue;
        }
        // Миниатюра — это метаданные, а не содержимое страницы.
        if thumbnails.contains(id) {
            thumbs_now += len;
            continue;
        }
        images_now += len;
        if masks.contains(id) {
            // Маску считают вместе с хозяйкой: её масштабируют следом.
            continue;
        }
        let plan = forecast.plan_image(*id, stream);
        images_after += plan.bytes;
        scales.insert(*id, plan.scale);
        if plan.reshaped {
            reshaped += 1;
        } else {
            kept += 1;
        }
    }

    // Маски: вес маски — тот же растр в половинном цвете, и он уменьшается
    // вместе с хозяйкой.
    for (id, object) in &doc.objects {
        let Ok(stream) = object.as_stream() else {
            continue;
        };
        if !optimize::is_image(stream) || !masks.contains(id) {
            continue;
        }
        if thumbnails.contains(id) {
            continue;
        }
        let now = stream.content.len() as u64;
        let scale = host_of
            .get(id)
            .and_then(|host| scales.get(host))
            .copied()
            .unwrap_or(1.0);
        images_after += (now as f64 * scale) as u64;
    }

    // Всё, что не поток: словари, таблица ссылок, заголовок файла. После
    // сжатия эта мелочь уезжает в объектные потоки и почти исчезает.
    let structure_now = original_size
        .saturating_sub(images_now)
        .saturating_sub(fonts_now)
        .saturating_sub(other_now)
        .saturating_sub(thumbs_now);

    let mut other_after = other_now as f64 * STREAM_FACTOR;
    let mut thumbs_after = thumbs_now as f64;
    if options.strip_metadata {
        // Метаданные снимают — из файла они уйдут целиком.
        let removable = removable_metadata(doc);
        other_after -= (removable.saturating_sub(thumbs_now)) as f64;
        thumbs_after = 0.0;
    }

    let estimated_size = (images_after as f64
        + fonts_now as f64 * FONT_FACTOR
        + other_after
        + thumbs_after
        + structure_now as f64 * STRUCTURE_FACTOR) as u64;

    // Грубая оценка: картинок нет вовсе, и считать нечего — остаётся
    // прикидка по остатку файла.
    let approximate = images_now == 0;

    SizeForecast {
        original_size,
        estimated_size: estimated_size.max(1),
        images_reshaped: reshaped,
        images_kept: kept,
        approximate,
    }
}

/// Что сделает компрессор с картинкой и сколько она будет весить.
struct ImagePlan {
    /// Ожидаемый размер в байтах.
    bytes: u64,
    /// Во сколько раз меньше площадь новой картинки.
    scale: f64,
    /// Картинку пережимают.
    reshaped: bool,
}

/// Считает по одной картинке.
struct Forecast<'a> {
    doc: &'a Document,
    usage: &'a optimize::ImageUsage,
    /// Целевое разрешение; ноль — сжатие без потерь.
    target_dpi: u32,
    /// Качество JPEG.
    quality: u8,
    /// Настройки те же, что у компрессора.
    settings: optimize::ShrinkSettings,
}

impl Forecast<'_> {
    /// Что компрессор сделает с картинкой и сколько она будет весить.
    fn plan_image(&self, id: ObjectId, stream: &Stream) -> ImagePlan {
        let original = stream.content.len() as u64;
        let keep = ImagePlan {
            bytes: original,
            scale: 1.0,
            reshaped: false,
        };
        // Без потерь картинки не трогают вовсе.
        if self.target_dpi == 0 {
            return ImagePlan {
                bytes: (original as f64 * kept_factor(stream)) as u64,
                ..keep
            };
        }
        let (Some(width), Some(height)) =
            (pixel_side(stream, b"Width"), pixel_side(stream, b"Height"))
        else {
            return keep;
        };
        if width == 0 || height == 0 {
            return keep;
        }
        // Картинку, которую компрессор не меряет, он и не трогает.
        let Some(size) = self.usage.drawn.get(&id).copied() else {
            return keep;
        };
        if self.usage.unmeasured.contains(&id) {
            return keep;
        }

        let drawn_in = (size.width_pt as f64 / 72.0).max(0.1);
        let dpi = width as f64 / drawn_in;

        // Правку скана просят — значит картинку пережмут вопреки защите от
        // двойного сжатия: иначе просьба была бы молча проигнорирована.
        let fix_requested = self.usage.is_scan(id)
            && (self.settings.normalize_background
                || (self.settings.deskew && self.usage.can_deskew(id)));
        if !fix_requested
            && optimize::skip_double_compression(stream, size, self.settings).is_some()
        {
            // Картинка уже сжата не хуже просимого: её оставят как есть.
            return ImagePlan {
                bytes: (original as f64 * kept_factor(stream)) as u64,
                ..keep
            };
        }

        let scale = if dpi > self.target_dpi as f64 {
            self.target_dpi as f64 / dpi
        } else {
            1.0
        };
        let new_w = ((width as f64 * scale).round() as u64).max(1);
        let new_h = ((height as f64 * scale).round() as u64).max(1);
        let new_px = new_w * new_h;

        let mut bytes = (self.jpeg_bytes(stream, width, height, new_px, original) as f64
            * JPEG_RECODE_FACTOR) as u64;
        // Серая картинка весит меньше: один канал вместо трёх.
        if self.settings.grayscale && !self.is_grey(stream) {
            bytes = (bytes as f64 * GREY_FACTOR) as u64;
        }
        // JBIG2: страница в один бит на пиксель. Предсказывать такой
        // результат можно только там, где один бит заведомо есть, — картинка
        // уже чёрно-белая. У остальных страниц решение принимается по
        // пикселям, а прогноз пиксели не читает: обещать размер в десять раз
        // меньше на глаз нельзя.
        if self.settings.jbig2 && is_one_bit(stream) {
            let bilevel = (new_px as f64 / 8.0 / TEXT_COMPRESSION) as u64;
            bytes = bytes.min(bilevel);
        }
        // Пережатие без выигрыша компрессор отменяет.
        if bytes >= original && scale >= 1.0 {
            return keep;
        }
        ImagePlan {
            bytes,
            scale: scale * scale,
            reshaped: true,
        }
    }

    /// Ожидаемый размер JPEG по картинке.
    fn jpeg_bytes(
        &self,
        stream: &Stream,
        width: u64,
        height: u64,
        new_px: u64,
        original: u64,
    ) -> u64 {
        let px = (width * height) as f64;
        if px <= 0.0 {
            return original;
        }
        let observed = original as f64 / px;
        let bpp = if optimize::is_jpeg_stream(stream) {
            // У JPEG качество исходника известно: переносим его на новое.
            let old = jpegsource::estimate_quality(&stream.content).unwrap_or(BASE_QUALITY);
            // Плотность исходника класть без предела нельзя: у шумной
            // картинки она в разы выше всякой фотографии, а пережатие всё
            // равно сглаживает шум. Потолок и пол оставляют оценку в разумных
            // пределах.
            let class = (observed / (PHOTO_BPP * quality_factor(old))).clamp(CLASS_MIN, CLASS_MAX);
            PHOTO_BPP * quality_factor(self.quality) * class
        } else {
            // Прочие форматы о качестве ничего не говорят. Смотрим, насколько
            // сильно сжат исходник: по этому узнаём содержимое страницы.
            let class = self.content_class(stream, width, height, original);
            PHOTO_BPP * quality_factor(self.quality) * class
        };
        (new_px as f64 * bpp) as u64
    }

    /// Тип содержимого страницы по тому, насколько сильно сжат исходник.
    ///
    /// Текст сжимается в десятки раз, фотография — в полтора-два. Разница
    /// большая, и по одной плотности байтов их не спутать: одинаковая
    /// плотность у фотографии и у текста означает разные вещи, а JPEG отдаёт
    /// им разный размер.
    fn content_class(&self, stream: &Stream, width: u64, height: u64, original: u64) -> f64 {
        let components = optimize::image_space(self.doc, stream)
            .map(|(kind, _)| kind.components())
            .unwrap_or(3) as f64;
        let bits = stream
            .dict
            .get(b"BitsPerComponent")
            .ok()
            .and_then(|value| value.as_i64().ok())
            .unwrap_or(8) as f64;
        let raw = (width * height) as f64 * components * bits / 8.0;
        if raw <= 0.0 || original == 0 {
            return 1.0;
        }
        let ratio = raw / original as f64;
        if ratio >= 10.0 {
            TEXT_FACTOR
        } else {
            1.0
        }
    }

    /// Картинка уже серая — переводить её в серый нечего.
    fn is_grey(&self, stream: &Stream) -> bool {
        matches!(
            optimize::image_space(self.doc, stream).map(|(kind, _)| kind),
            Some(optimize::Kind::Gray)
        )
    }
}

/// Во сколько раз уменьшится картинка, которую оставили как есть.
///
/// Её перепаковывают без потерь: у JPEG меняются только таблицы Хаффмана, у
/// прочих потоков — упаковка.
///
/// Выигрыш зависит от того, какие таблицы стояли в исходнике. Стандартные
/// рассчитаны на среднюю картинку, а не на страницу с текстом: своя сборка
/// на них уменьшает файл в разы. Свои таблицы уже посчитаны, и там выигрыш
/// — несколько процентов.
fn kept_factor(stream: &Stream) -> f64 {
    if !optimize::is_jpeg_stream(stream) {
        return KEPT_STREAM_FACTOR;
    }
    match jpegsource::uses_standard_huffman(&stream.content) {
        Some(true) => STANDARD_TABLES_FACTOR,
        Some(false) | None => KEPT_JPEG_FACTOR,
    }
}

/// Картинка уже чёрно-белая: в ней по одному биту на пиксель.
fn is_one_bit(stream: &Stream) -> bool {
    stream
        .dict
        .get(b"BitsPerComponent")
        .ok()
        .and_then(|value| value.as_i64().ok())
        == Some(1)
}

/// Сторона картинки в пикселях.
fn pixel_side(stream: &Stream, key: &[u8]) -> Option<u64> {
    stream
        .dict
        .get(key)
        .ok()?
        .as_i64()
        .ok()
        .map(|value| value.max(0) as u64)
}

/// Миниатюры страниц: встроенные картинки, а не содержимое документа.
fn thumbnail_ids(doc: &Document) -> HashSet<ObjectId> {
    let mut ids = HashSet::new();
    for page_id in pdfdoc::page_ids(doc) {
        let Ok(page) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(thumb) = page.get(b"Thumb") else {
            continue;
        };
        if let Ok(id) = thumb.as_reference() {
            ids.insert(id);
        }
    }
    ids
}

/// Встроенные шрифты: потоки программ шрифта.
fn font_program_ids(doc: &Document) -> HashSet<ObjectId> {
    let mut ids = HashSet::new();
    for object in doc.objects.values() {
        let Object::Dictionary(dict) = object else {
            continue;
        };
        if dict.get(b"Type").ok().and_then(|value| value.as_name().ok()) != Some(b"FontDescriptor") {
            continue;
        }
        for key in [
            b"FontFile".as_slice(),
            b"FontFile2".as_slice(),
            b"FontFile3".as_slice(),
        ] {
            if let Some(id) = dict.get(key).ok().and_then(|value| value.as_reference().ok()) {
                ids.insert(id);
            }
        }
    }
    ids
}

/// Длина потока в байтах: и по ссылке, и вложенный.
fn stream_len(doc: &Document, object: &Object) -> u64 {
    match object {
        Object::Reference(id) => doc
            .get_object(*id)
            .ok()
            .and_then(|target| target.as_stream().ok())
            .map(|stream| stream.content.len() as u64)
            .unwrap_or(0),
        Object::Stream(stream) => stream.content.len() as u64,
        _ => 0,
    }
}

/// Что снимет галочка «удалить метаданные и миниатюры страниц».
fn removable_metadata(doc: &Document) -> u64 {
    let mut total = 0;
    // Миниатюры страниц.
    for page_id in pdfdoc::page_ids(doc) {
        let Ok(page) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(thumb) = page.get(b"Thumb") else {
            continue;
        };
        total += stream_len(doc, thumb);
    }
    // XMP — поток с метаданными.
    if let Ok(catalog) = doc.catalog() {
        if let Ok(meta) = catalog.get(b"Metadata") {
            total += stream_len(doc, meta);
        }
    }
    // Сведения об авторе и названии.
    if let Ok(info) = doc.trailer.get(b"Info") {
        if let Ok(id) = info.as_reference() {
            if let Ok(dict) = doc.get_dictionary(id) {
                for (_, value) in dict.iter() {
                    if let Ok(text) = value.as_str() {
                        total += text.len() as u64;
                    }
                }
            }
        }
    }
    total
}
