//! Внедрение растровых изображений в PDF.
//!
//! ## Почему не `lopdf::xobject::image`
//!
//! Штатный помощник lopdf при встраивании **выбрасывает альфа-канал**: строки
//! `ColorType::Rgba8 => img.into_rgb8()` просто отсекают прозрачность. Логотип с
//! прозрачным фоном превращается в чёрный прямоугольник — для водяных знаков и
//! подписей это неприемлемо.
//!
//! Здесь прозрачность сохраняется через `/SMask` — отдельное полутоновое
//! изображение-маску, штатный механизм PDF для мягкой прозрачности.
//!
//! Второе отличие — JPEG проходит насквозь. Байты JPEG кладутся в поток с
//! фильтром `/DCTDecode` как есть: без декодирования и повторного кодирования.
//! Это и быстрее, и не добавляет второго поколения артефактов сжатия.

use std::path::Path;

use image::{DynamicImage, GenericImageView};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy)]
pub struct EmbeddedImage {
    pub id: ObjectId,
    pub width: u32,
    pub height: u32,
}

impl EmbeddedImage {
    /// Соотношение сторон, ширина к высоте.
    pub fn aspect(&self) -> f32 {
        if self.height == 0 {
            1.0
        } else {
            self.width as f32 / self.height as f32
        }
    }
}

/// Определяет формат по сигнатуре файла (расширению не доверяем).
fn detect_jpeg(bytes: &[u8]) -> bool {
    bytes.len() > 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF
}

/// Кадр JPEG — то, что нужно, чтобы вставить его в PDF без перекодирования.
struct JpegFrame {
    width: u32,
    height: u32,
    components: u8,
    /// Маркер Adobe APP14 перед кадром.
    adobe: bool,
}

/// Читает кадр прямо из заголовка JPEG (маркеры SOF0…SOF15), не разжимая
/// изображение целиком.
fn jpeg_frame(bytes: &[u8]) -> Option<JpegFrame> {
    let mut adobe = false;
    let mut i = 2usize;
    while i + 9 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        // Маркеры без полезной нагрузки.
        if (0xD0..=0xD9).contains(&marker) || marker == 0x01 || marker == 0xFF {
            i += 2;
            continue;
        }
        let len = ((bytes[i + 2] as usize) << 8) | bytes[i + 3] as usize;
        if marker == 0xEE && bytes.get(i + 4..i + 9) == Some(b"Adobe".as_slice()) {
            adobe = true;
        }
        let is_sof = matches!(marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
        if is_sof && i + 9 < bytes.len() {
            let height = ((bytes[i + 5] as u32) << 8) | bytes[i + 6] as u32;
            let width = ((bytes[i + 7] as u32) << 8) | bytes[i + 8] as u32;
            return Some(JpegFrame {
                width,
                height,
                components: bytes[i + 9],
                adobe,
            });
        }
        i += 2 + len;
    }
    None
}

/// Метка поворота из EXIF. Испорченная метка — не повод отказывать в
/// картинке: тогда вставляем как есть, как и раньше.
fn orientation(bytes: &[u8]) -> image::metadata::Orientation {
    use image::ImageDecoder;
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_decoder().ok())
        .and_then(|mut decoder| decoder.orientation().ok())
        .unwrap_or(image::metadata::Orientation::NoTransforms)
}

/// Разбирает картинку и поворачивает её так, как велит метка EXIF.
///
/// Телефон пишет не повёрнутый кадр, а метку «показать повёрнутым» — см.
/// грабли про `image::open`. Без этого вертикальный снимок лёг
/// бы в документ на бок.
pub fn decode_upright(bytes: &[u8]) -> AppResult<DynamicImage> {
    use image::ImageDecoder;
    check_readable(bytes)?;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

/// Раскладка кадра JPEG — ровно то, что нужно предохранителю ниже.
struct JpegLayout {
    /// Последовательный кадр с кодом Хаффмана (`SOF0`/`SOF1`).
    sequential: bool,
    /// Компонентов в кадре.
    components: u8,
    /// Хоть один компонент выбирается по вертикали чаще других (`V > 1`).
    vertical_subsampling: bool,
    /// Компонентов в первом скане.
    first_scan: u8,
}

/// Разбирает маркеры до первого скана. Сжатые данные не читаются вовсе.
fn jpeg_layout(bytes: &[u8]) -> Option<JpegLayout> {
    let mut frame: Option<(bool, u8, bool)> = None;
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        // Заполнитель перед маркером.
        if marker == 0xFF {
            i += 1;
            continue;
        }
        // Маркеры без полезной нагрузки.
        if (0xD0..=0xD9).contains(&marker) || marker == 0x01 {
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        // Длина меньше двух даёт перевёрнутый диапазон, и `get` вернёт `None`.
        let body = bytes.get(i + 4..i + 2 + len)?;
        match marker {
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                // P, Y, X, затем Nf и по три байта на компонент: C, H|V, Tq.
                let count = *body.get(5)?;
                let factors = body.get(6..6 + 3 * count as usize)?;
                let vertical = factors.chunks_exact(3).any(|c| c[1] & 0x0F > 1);
                frame = Some((matches!(marker, 0xC0 | 0xC1), count, vertical));
            }
            0xDA => {
                let (sequential, components, vertical_subsampling) = frame?;
                return Some(JpegLayout {
                    sequential,
                    components,
                    vertical_subsampling,
                    first_scan: *body.first()?,
                });
            }
            _ => {}
        }
        i += 2 + len;
    }
    None
}

/// JPEG, который zune-jpeg 0.5.15 — декодер внутри `image` — читает мусором
/// и **без ошибки**.
///
/// Последовательный кадр, компоненты разными сканами, цветность прорежена по
/// вертикали. Ветка раздельных сканов пересчитывает число блоков по
/// горизонтали, а по вертикали берёт то, что было бы у чередующегося скана
/// (zune-image #422). Выходит полосатая зелень, почти каждый пиксель мимо.
///
/// Раздельные сканы 4:4:4 и 4:2:2 совпадают с одиночным сканом до пикселя,
/// поэтому их не трогаем. Прогрессивный кадр идёт другой веткой и читается
/// верно. Исправлено в 0.5.16 (PR #421); условие снятия предохранителя — в
/// граблях про zune-jpeg — в комментариях к коду.
pub fn jpeg_misread_by_zune(bytes: &[u8]) -> bool {
    detect_jpeg(bytes)
        && jpeg_layout(bytes).is_some_and(|layout| {
            layout.sequential
                && layout.vertical_subsampling
                && layout.first_scan < layout.components
        })
}

/// Отказ вместо тихой порчи — см. [`jpeg_misread_by_zune`].
pub fn check_readable(bytes: &[u8]) -> AppResult<()> {
    if jpeg_misread_by_zune(bytes) {
        return Err(AppError::msg(
            "JPEG записан раздельными сканами с прореживанием цветности — такую \
             раскладку декодер читает с искажениями. Пересохраните файл в любом \
             графическом редакторе.",
        ));
    }
    Ok(())
}

/// Разбирает картинку из байтов.
///
/// Внешние картинки читаются отсюда, а не `image::load_from_memory` напрямую:
/// раскладку, которую декодер испортит молча, лучше отвергнуть явно.
///
/// Метку поворота EXIF не применяет. Так и нужно для картинки, взятой из
/// PDF: просмотрщики метку в потоке `/DCTDecode` не читают, и страница
/// показывает кадр как он лежит. Файл пользователя — через [`decode_upright`].
pub fn decode_bytes(bytes: &[u8]) -> AppResult<DynamicImage> {
    check_readable(bytes)?;
    Ok(image::load_from_memory(bytes)?)
}

pub fn embed_file(doc: &mut Document, path: &Path) -> AppResult<EmbeddedImage> {
    let bytes = std::fs::read(path)
        .map_err(|e| AppError::msg(format!("Не удалось прочитать {}: {e}", path.display())))?;
    embed_bytes(doc, &bytes)
}

/// Встраивает изображение из байтов исходного файла.
///
/// JPEG идёт насквозь, если его можно показать как есть: без метки поворота
/// и с понятным числом компонентов. Иначе картинка разбирается,
/// поворачивается по EXIF и кладётся заново — снимок с телефона обычно
/// приходит именно с меткой.
pub fn embed_bytes(doc: &mut Document, bytes: &[u8]) -> AppResult<EmbeddedImage> {
    let upright = || orientation(bytes) == image::metadata::Orientation::NoTransforms;
    if detect_jpeg(bytes) {
        if let Some(frame) = jpeg_frame(bytes).filter(|_| upright()) {
            // Четыре компонента — CMYK. Adobe пишет его инвертированным, и
            // с маркером APP14 значения нужно развернуть через `/Decode` —
            // так делает и `img2pdf`. Без этого CMYK-снимок выходил негативом,
            // а раньше и вовсе объявлялся как RGB.
            let (space, inverted) = match frame.components {
                1 => (Some("DeviceGray"), false),
                3 => (Some("DeviceRGB"), false),
                4 => (Some("DeviceCMYK"), frame.adobe),
                _ => (None, false),
            };
            if let Some(space) = space {
                let mut dict = dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => Object::Integer(frame.width as i64),
                    "Height" => Object::Integer(frame.height as i64),
                    "ColorSpace" => space,
                    "BitsPerComponent" => Object::Integer(8),
                    "Filter" => "DCTDecode",
                };
                if inverted {
                    dict.set("Decode", [1, 0, 1, 0, 1, 0, 1, 0].map(Object::Integer).to_vec());
                }
                let id = doc.add_object(Stream::new(dict, bytes.to_vec()));
                return Ok(EmbeddedImage {
                    id,
                    width: frame.width,
                    height: frame.height,
                });
            }
        }
        // Повёрнутый снимок перекодируется: без потерь он весил бы в разы
        // больше исходного JPEG.
        let decoded = decode_upright(bytes)?;
        return embed_dynamic(doc, &decoded, Some(92));
    }

    let decoded = decode_upright(bytes)?;
    embed_dynamic(doc, &decoded, None)
}

/// Встраивает уже разобранное изображение.
///
/// `jpeg_quality` включает перекодирование в JPEG — это нужно инструменту
/// сжатия. `None` означает потоки без потерь (Flate).
pub fn embed_dynamic(
    doc: &mut Document,
    img: &DynamicImage,
    jpeg_quality: Option<u8>,
) -> AppResult<EmbeddedImage> {
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 {
        return Err(AppError::msg("Изображение имеет нулевой размер"));
    }

    let has_alpha = img.color().has_alpha();
    let is_gray = matches!(
        img.color(),
        image::ColorType::L8 | image::ColorType::L16 | image::ColorType::La8 | image::ColorType::La16
    );

    // Маска прозрачности выносится в отдельный поток /SMask.
    let smask_id = if has_alpha {
        let alpha: Vec<u8> = img.to_rgba8().pixels().map(|p| p.0[3]).collect();
        // Полностью непрозрачная картинка маски не требует.
        if alpha.iter().all(|a| *a == 255) {
            None
        } else {
            let mut stream = Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => Object::Integer(width as i64),
                    "Height" => Object::Integer(height as i64),
                    "ColorSpace" => "DeviceGray",
                    "BitsPerComponent" => Object::Integer(8),
                },
                alpha,
            );
            let _ = stream.compress();
            Some(doc.add_object(stream))
        }
    } else {
        None
    };

    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => Object::Integer(width as i64),
        "Height" => Object::Integer(height as i64),
        "BitsPerComponent" => Object::Integer(8),
    };
    if let Some(mask) = smask_id {
        dict.set("SMask", Object::Reference(mask));
    }

    let stream = match jpeg_quality {
        Some(quality) => {
            // JPEG не умеет прозрачность, но она уже сохранена отдельно в SMask.
            let rgb = img.to_rgb8();
            let mut buffer: Vec<u8> = Vec::new();
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::Cursor::new(&mut buffer),
                quality.clamp(1, 100),
            );
            encoder.encode(
                rgb.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgb8,
            )?;
            dict.set("ColorSpace", "DeviceRGB");
            dict.set("Filter", "DCTDecode");
            Stream::new(dict, buffer)
        }
        None if is_gray => {
            dict.set("ColorSpace", "DeviceGray");
            let mut s = Stream::new(dict, img.to_luma8().into_raw());
            let _ = s.compress();
            s
        }
        None => {
            dict.set("ColorSpace", "DeviceRGB");
            let mut s = Stream::new(dict, img.to_rgb8().into_raw());
            let _ = s.compress();
            s
        }
    };

    Ok(EmbeddedImage {
        id: doc.add_object(stream),
        width,
        height,
    })
}

/// Встраивает штриховое изображение, тратя один бит на пиксель.
///
/// Отсканированный текст после бинаризации — это чистое чёрно-белое поле, и
/// хранить его байтом на пиксель расточительно: страница A4 при 300 dpi
/// занимает 8,7 МБ вместо 1,1 МБ. После сжатия разница остаётся примерно
/// пятикратной. JPEG здесь тем более не годится: на резких границах букв он
/// даёт «звон» — серую бахрому вокруг штрихов, которая портит и вид, и
/// последующее распознавание.
///
/// В однобитном изображении PDF единица означает белое, ноль — чёрное. Строки
/// выравниваются по границе байта, старший бит идёт первым.
pub fn embed_bilevel(
    doc: &mut Document,
    image: &image::GrayImage,
    threshold: u8,
) -> AppResult<EmbeddedImage> {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return Err(AppError::msg("Изображение имеет нулевой размер"));
    }

    let row_bytes = width.div_ceil(8) as usize;
    let mut packed = vec![0u8; row_bytes * height as usize];

    for y in 0..height {
        let row_start = y as usize * row_bytes;
        for x in 0..width {
            if image.get_pixel(x, y).0[0] > threshold {
                // Белый пиксель — взводим бит.
                packed[row_start + (x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
    }

    let mut stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => Object::Integer(width as i64),
            "Height" => Object::Integer(height as i64),
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => Object::Integer(1),
        },
        packed,
    );
    let _ = stream.compress();

    Ok(EmbeddedImage {
        id: doc.add_object(stream),
        width,
        height,
    })
}

/// Удаляет из JPEG приватные метаданные: Exif (в том числе GPS-координаты
/// съёмки), XMP и IPTC. Профиль ICC и JFIF сохраняются — без них поплывёт цвет.
///
/// Работает на уровне маркеров: сами кодированные данные не трогаются, поэтому
/// изображение не теряет ни бита качества.
pub fn strip_jpeg_metadata(bytes: &[u8]) -> Option<Vec<u8>> {
    if !detect_jpeg(bytes) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[0..2]); // SOI

    let mut i = 2usize;
    let mut removed = false;
    while i + 3 < bytes.len() {
        if bytes[i] != 0xFF {
            break;
        }
        let marker = bytes[i + 1];
        if marker == 0xDA {
            // Начало скана — дальше идут сжатые данные до конца файла.
            out.extend_from_slice(&bytes[i..]);
            return if removed { Some(out) } else { None };
        }
        let len = ((bytes[i + 2] as usize) << 8) | bytes[i + 3] as usize;
        if len < 2 || i + 2 + len > bytes.len() {
            break;
        }
        let payload = &bytes[i + 4..i + 2 + len];
        let drop = match marker {
            // APP1: Exif и XMP.
            0xE1 => {
                payload.starts_with(b"Exif\0") || payload.starts_with(b"http://ns.adobe.com/xap/")
            }
            // APP13: IPTC / Photoshop.
            0xED => true,
            // COM: текстовый комментарий.
            0xFE => true,
            _ => false,
        };
        if drop {
            removed = true;
        } else {
            out.extend_from_slice(&bytes[i..i + 2 + len]);
        }
        i += 2 + len;
    }

    if removed {
        out.extend_from_slice(&bytes[i..]);
        Some(out)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Три записи одного кадра 16×16 в 4:2:0, сделанные `jpeg-encoder` 0.6.1:
    // раздельными сканами (так он пишет с оптимизированными таблицами),
    // одним сканом и прогрессивно.
    const SEPARATE: &[u8] = include_bytes!("../tests/jpeg_fixture/420-separate-scans.jpg");
    const SINGLE: &[u8] = include_bytes!("../tests/jpeg_fixture/420-single-scan.jpg");
    const PROGRESSIVE: &[u8] = include_bytes!("../tests/jpeg_fixture/420-progressive.jpg");

    /// Кадр, из которого записаны все три файла.
    fn source() -> image::RgbImage {
        image::RgbImage::from_fn(16, 16, |x, y| {
            image::Rgb([(x * 255 / 16) as u8, (y * 255 / 16) as u8, 128])
        })
    }

    /// Средняя ошибка по каналам после чтения через `image`, мимо предохранителя.
    fn mean_error(bytes: &[u8]) -> f64 {
        let decoded = image::load_from_memory(bytes).expect("разобрать JPEG").to_rgb8();
        let source = source();
        let total: f64 = decoded
            .as_raw()
            .iter()
            .zip(source.as_raw())
            .map(|(a, b)| (*a as f64 - *b as f64).abs())
            .sum();
        total / source.as_raw().len() as f64
    }

    #[test]
    fn a_jpeg_with_separate_subsampled_scans_is_refused() {
        assert!(jpeg_misread_by_zune(SEPARATE));
        assert!(decode_bytes(SEPARATE).is_err());
    }

    #[test]
    fn ordinary_jpegs_pass_the_guard() {
        for bytes in [SINGLE, PROGRESSIVE] {
            assert!(!jpeg_misread_by_zune(bytes));
            assert!(decode_bytes(bytes).is_ok());
        }

        // Свои JPEG приложение пишет одним сканом 4:4:4.
        let mut own = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut own, 82)
            .encode_image(&source())
            .expect("закодировать JPEG");
        assert!(!jpeg_misread_by_zune(&own));

        let mut png = Vec::new();
        source()
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("закодировать PNG");
        assert!(!jpeg_misread_by_zune(&png));
        assert!(decode_bytes(&png).is_ok());
    }

    /// Заголовок приходит из чужих файлов: обрезанный или испорченный он не
    /// должен ронять разбор ни на одном байте.
    #[test]
    fn a_broken_header_does_not_panic() {
        for end in 0..SEPARATE.len() {
            let _ = jpeg_misread_by_zune(&SEPARATE[..end]);
        }
        for position in 0..SEPARATE.len() {
            for value in [0x00, 0x01, 0xFF] {
                let mut spoiled = SEPARATE.to_vec();
                spoiled[position] = value;
                let _ = jpeg_misread_by_zune(&spoiled);
            }
        }
    }

    /// Вставляет в JPEG минимальный EXIF с меткой поворота — как в тесте
    /// `geometry::a_photo_arrives_rotated_the_way_the_camera_marked_it`.
    fn with_orientation(jpeg: &[u8], value: u16) -> Vec<u8> {
        let mut exif: Vec<u8> = b"Exif\0\0MM\0\x2a".to_vec();
        exif.extend_from_slice(&8u32.to_be_bytes());
        exif.extend_from_slice(&1u16.to_be_bytes());
        exif.extend_from_slice(&0x0112u16.to_be_bytes());
        exif.extend_from_slice(&3u16.to_be_bytes());
        exif.extend_from_slice(&1u32.to_be_bytes());
        exif.extend_from_slice(&value.to_be_bytes());
        exif.extend_from_slice(&0u16.to_be_bytes());
        exif.extend_from_slice(&0u32.to_be_bytes());
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&exif);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn a_photo_marked_as_turned_is_embedded_upright() {
        let wide = image::RgbImage::from_pixel(40, 20, image::Rgb([200, 200, 200]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
            .encode_image(&wide)
            .expect("закодировать JPEG");
        let mut doc = Document::with_version("1.7");

        let turned = embed_bytes(&mut doc, &with_orientation(&jpeg, 6)).expect("вставить снимок");
        assert_eq!((turned.width, turned.height), (20, 40), "метка EXIF не применена");

        // Без метки JPEG идёт насквозь, байт в байт.
        let plain = embed_bytes(&mut doc, &jpeg).expect("вставить снимок");
        assert_eq!((plain.width, plain.height), (40, 20));
        let stream = doc.get_object(plain.id).unwrap().as_stream().unwrap();
        assert_eq!(stream.content, jpeg);
    }

    /// Adobe пишет CMYK инвертированным; без `/Decode` снимок вышел бы
    /// негативом, а раньше он и вовсе объявлялся как RGB.
    #[test]
    fn an_adobe_cmyk_jpeg_is_declared_cmyk_and_inverted() {
        // Только заголовок: SOI, APP14 «Adobe», SOF0 на четыре компонента.
        // Сжатые данные при сквозной вставке никто не разбирает.
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xEE, 0x00, 0x0E];
        bytes.extend_from_slice(b"Adobe");
        bytes.extend_from_slice(&[0x00, 0x64, 0, 0, 0, 0, 0x02]);
        bytes.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x14, 8, 0, 2, 0, 3, 4]);
        for component in 1..=4u8 {
            bytes.extend_from_slice(&[component, 0x11, 0]);
        }
        bytes.extend_from_slice(&[0xFF, 0xD9]);

        let mut doc = Document::with_version("1.7");
        let embedded = embed_bytes(&mut doc, &bytes).expect("вставить CMYK");
        assert_eq!((embedded.width, embedded.height), (3, 2));
        let dict = &doc.get_object(embedded.id).unwrap().as_stream().unwrap().dict;
        assert_eq!(dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceCMYK");
        let decode: Vec<i64> = dict
            .get(b"Decode")
            .expect("у Adobe CMYK обязан быть /Decode")
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_i64().unwrap())
            .collect();
        assert_eq!(decode, [1, 0, 1, 0, 1, 0, 1, 0]);
    }

    /// Канарейка: пока этот тест проходит, предохранитель нужен.
    ///
    /// Упадёт, когда `cargo update` подтянет zune-jpeg, читающий такие файлы
    /// верно (0.5.16, PR #421). Тогда предохранитель снимается — но сначала
    /// проверить zune-image #448, см. грабли про zune-jpeg в комментариях к коду.
    #[test]
    fn zune_still_misreads_separate_scans() {
        // Рамка сравнения верна: тот же кадр одним сканом читается почти точно.
        let ordinary = mean_error(SINGLE);
        assert!(ordinary < 8.0, "обычный скан прочитан с ошибкой {ordinary:.1}");

        let error = mean_error(SEPARATE);
        assert!(
            error > 50.0,
            "zune-jpeg прочёл раздельные сканы верно (ошибка {error:.1}): \
             предохранитель `jpeg_misread_by_zune` можно снимать, см. комментарий выше"
        );
    }
}
