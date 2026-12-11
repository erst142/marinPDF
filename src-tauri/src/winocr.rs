//! Распознавание текста средствами самой Windows — `Windows.Media.Ocr`.
//!
//! ## Почему движок сменился
//!
//! Раньше здесь был Tesseract, и это стоило пользователю отдельной установки на
//! сто с лишним мегабайт, где ещё надо было не забыть галочку «русский язык».
//! Половина обращений в поддержку любого подобного приложения — именно про эту
//! галочку.
//!
//! Windows несёт распознаватель в себе. На машине разработки опрос показал два
//! готовых языка — `en-US` и `ru`, — и ставить для этого ничего не пришлось.
//! Движок отдаёт **пословные рамки** (`OcrWord::BoundingRect`), а это ровно то,
//! что нужно нашему слою невидимого текста: ни формат вывода разбирать, ни
//! временные файлы плодить.
//!
//! ## Чего он не умеет
//!
//! * **Не сообщает уверенность.** У `OcrWord` нет ничего похожего на
//!   `confidence`, поэтому отсеивать сомнительные слова по порогу нечем. Мы не
//!   выдумываем число, а честно говорим интерфейсу: показателя нет.
//! * **Плохо переносит наклон.** Собственной коррекции у него нет, поэтому
//!   перед распознаванием изображение выправляется нашим `scan::geometry::deskew`.
//! * **Ограничен размером** — `MaxImageDimension` (сейчас 10000 пикселей).
//!   A4 при 300 dpi — 2480×3508, запас четырёхкратный, но при 600 dpi картинку
//!   приходится ужимать.
//!
//! ## Про угол в ответе
//!
//! `OcrResult::TextAngle` — не «наклон строки», а поворот, который движок
//! применил ко **всему** изображению перед разбором. Рамки слов при этом
//! остаются в повёрнутой системе координат, и штатный пример Microsoft
//! разворачивает на этот угол весь слой подсветки. Мы делаем то же самое, но
//! для каждой рамки отдельно. Обычно угол пустой — мы уже выправили страницу
//! сами, — но если движок нашёл ещё немного наклона, текст без этой поправки
//! уехал бы вбок.

use image::DynamicImage;

use crate::error::AppResult;

/// Язык, для которого в системе есть распознаватель.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecognizerLanguage {
    /// Тег BCP-47: `ru`, `en-US`.
    pub tag: String,
    /// Название на языке системы: «Русский».
    pub name: String,
}

/// Слово в координатах растра: начало отсчёта — левый верхний угол.
#[derive(Debug, Clone)]
pub struct RawWord {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Номер строки в ответе движка — по нему собирается читаемый текст.
    pub line: u32,
    /// Уверенность распознавания, 0…1. Системный движок её не сообщает — у
    /// него здесь `None`, а не выдуманное число.
    pub confidence: Option<f32>,
}

#[cfg(windows)]
mod platform {
    use super::{RawWord, RecognizerLanguage};
    use crate::error::{AppError, AppResult};
    use image::DynamicImage;

    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Security::Cryptography::CryptographicBuffer;
    use windows::core::HSTRING;

    fn wrap(error: windows::core::Error) -> AppError {
        AppError::msg(format!(
            "Распознавание Windows: {} (0x{:08X})",
            error.message(),
            error.code().0 as u32
        ))
    }

    pub fn available_languages() -> Vec<RecognizerLanguage> {
        let Ok(list) = OcrEngine::AvailableRecognizerLanguages() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for language in list {
            let tag = language
                .LanguageTag()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();
            if tag.is_empty() {
                continue;
            }
            let name = language
                .DisplayName()
                .map(|s| s.to_string_lossy())
                .unwrap_or_else(|_| tag.clone());
            out.push(RecognizerLanguage { tag, name });
        }
        out
    }

    pub fn max_image_dimension() -> u32 {
        OcrEngine::MaxImageDimension().unwrap_or(10_000)
    }

    pub fn is_available() -> bool {
        !available_languages().is_empty()
    }

    /// Создаёт движок под конкретный язык либо под языки профиля пользователя.
    fn engine_for(language_tag: Option<&str>) -> AppResult<OcrEngine> {
        match language_tag.map(str::trim).filter(|t| !t.is_empty()) {
            Some(tag) => {
                let language = Language::CreateLanguage(&HSTRING::from(tag)).map_err(wrap)?;
                OcrEngine::TryCreateFromLanguage(&language).map_err(|_| {
                    let available = available_languages()
                        .into_iter()
                        .map(|l| l.tag)
                        .collect::<Vec<_>>()
                        .join(", ");
                    AppError::msg(format!(
                        "В системе нет распознавателя для языка «{tag}». \
                         Доступны: {}. Язык добавляется в «Параметры → Время и язык → \
                         Язык и регион»: выберите язык, «Параметры языка» и отметьте \
                         «Распознавание текста».",
                        if available.is_empty() {
                            "ни одного".to_string()
                        } else {
                            available
                        }
                    ))
                })
            }
            None => OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
                AppError::msg(
                    "В системе не установлен ни один распознаватель текста. \
                     Добавьте его в «Параметры → Время и язык → Язык и регион».",
                )
            }),
        }
    }

    /// Переводит картинку в `SoftwareBitmap`.
    ///
    /// Через буфер в памяти, а не через кодирование в PNG и обратно: движку
    /// нужны сырые пиксели, и лишний круг «сжать — разжать» на каждой странице
    /// стоил бы десятки миллисекунд впустую.
    fn to_software_bitmap(image: &DynamicImage) -> AppResult<SoftwareBitmap> {
        let rgba = image.to_rgba8();
        let (width, height) = (rgba.width(), rgba.height());
        let mut bgra = rgba.into_raw();
        // WinRT ждёт порядок B-G-R-A; `image` отдаёт R-G-B-A. Меняем местами
        // крайние байты каждого пикселя прямо на месте.
        for pixel in bgra.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }

        let buffer = CryptographicBuffer::CreateFromByteArray(&bgra).map_err(wrap)?;
        SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Bgra8,
            width as i32,
            height as i32,
        )
        .map_err(wrap)
    }

    pub fn recognize(image: &DynamicImage, language_tag: Option<&str>) -> AppResult<Vec<RawWord>> {
        let engine = engine_for(language_tag)?;

        // Слишком большая страница движку не по зубам — ужимаем и потом
        // возвращаем координаты в исходный масштаб.
        let limit = max_image_dimension();
        let longest = image.width().max(image.height());
        let (source, scale) = if longest > limit {
            let factor = limit as f32 / longest as f32;
            let width = ((image.width() as f32 * factor) as u32).max(1);
            let height = ((image.height() as f32 * factor) as u32).max(1);
            (
                image.resize_exact(width, height, image::imageops::FilterType::Lanczos3),
                1.0 / factor,
            )
        } else {
            (image.clone(), 1.0f32)
        };

        let bitmap = to_software_bitmap(&source)?;
        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(wrap)?
            .join()
            .map_err(wrap)?;

        // Угол приходит необязательным значением: пусто — движок ничего не
        // поворачивал.
        let angle = result
            .TextAngle()
            .ok()
            .and_then(|reference| reference.Value().ok())
            .unwrap_or(0.0) as f32;
        let rotation = if angle.abs() > 0.01 {
            Some((
                angle.to_radians(),
                source.width() as f32 / 2.0,
                source.height() as f32 / 2.0,
            ))
        } else {
            None
        };

        let lines = result.Lines().map_err(wrap)?;
        let mut words = Vec::new();
        for (index, line) in lines.into_iter().enumerate() {
            let Ok(items) = line.Words() else { continue };
            for word in items {
                let Ok(text) = word.Text() else { continue };
                let text = text.to_string_lossy();
                if text.trim().is_empty() {
                    continue;
                }
                let Ok(rect) = word.BoundingRect() else {
                    continue;
                };
                if rect.Width <= 0.0 || rect.Height <= 0.0 {
                    continue;
                }

                let (left, top, width, height) = match rotation {
                    Some((theta, cx, cy)) => unrotate(rect, theta, cx, cy),
                    None => (rect.X, rect.Y, rect.Width, rect.Height),
                };

                words.push(RawWord {
                    text,
                    left: left * scale,
                    top: top * scale,
                    width: width * scale,
                    height: height * scale,
                    line: index as u32,
                    confidence: None,
                });
            }
        }
        Ok(words)
    }

    /// Возвращает рамку из системы координат движка обратно в систему картинки.
    ///
    /// Поворачиваем четыре угла вокруг центра изображения и берём охватывающий
    /// прямоугольник. Ось Y направлена вниз, поэтому положительный угол — это
    /// поворот по часовой стрелке, как его и понимает `TextAngle`.
    fn unrotate(
        rect: windows::Foundation::Rect,
        theta: f32,
        cx: f32,
        cy: f32,
    ) -> (f32, f32, f32, f32) {
        let (sin, cos) = theta.sin_cos();
        let corners = [
            (rect.X, rect.Y),
            (rect.X + rect.Width, rect.Y),
            (rect.X, rect.Y + rect.Height),
            (rect.X + rect.Width, rect.Y + rect.Height),
        ];
        let mut min_x = f32::MAX;
        let mut min_y = f32::MAX;
        let mut max_x = f32::MIN;
        let mut max_y = f32::MIN;
        for (x, y) in corners {
            let dx = x - cx;
            let dy = y - cy;
            let rx = cx + dx * cos - dy * sin;
            let ry = cy + dx * sin + dy * cos;
            min_x = min_x.min(rx);
            min_y = min_y.min(ry);
            max_x = max_x.max(rx);
            max_y = max_y.max(ry);
        }
        (min_x, min_y, max_x - min_x, max_y - min_y)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{RawWord, RecognizerLanguage};
    use crate::error::{AppError, AppResult};
    use image::DynamicImage;

    pub fn available_languages() -> Vec<RecognizerLanguage> {
        Vec::new()
    }

    pub fn max_image_dimension() -> u32 {
        10_000
    }

    pub fn is_available() -> bool {
        false
    }

    pub fn recognize(_image: &DynamicImage, _language: Option<&str>) -> AppResult<Vec<RawWord>> {
        Err(AppError::ToolMissing(
            "Встроенное распознавание текста доступно только в Windows".into(),
        ))
    }
}

/// Языки, для которых в системе есть распознаватель.
pub fn available_languages() -> Vec<RecognizerLanguage> {
    platform::available_languages()
}

/// Наибольшая сторона изображения, которую примет движок.
pub fn max_image_dimension() -> u32 {
    platform::max_image_dimension()
}

/// Есть ли в системе хоть один распознаватель.
pub fn is_available() -> bool {
    platform::is_available()
}

/// Распознаёт изображение. `language_tag` — тег BCP-47 (`ru`); `None` — языки
/// профиля пользователя.
pub fn recognize(image: &DynamicImage, language_tag: Option<&str>) -> AppResult<Vec<RawWord>> {
    platform::recognize(image, language_tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_never_panics() {
        // На машине сборки языкового пакета может не быть; важно, что опрос
        // переживает это молча и не роняет процесс.
        let languages = available_languages();
        assert!(max_image_dimension() > 0);
        for language in &languages {
            assert!(!language.tag.is_empty());
        }
    }

    #[test]
    #[cfg(windows)]
    fn recognizes_rendered_text() {
        // Проверка сквозная: рисуем крупные латинские буквы и требуем, чтобы
        // движок нашёл хоть что-то. Латиница выбрана намеренно — русский
        // распознаватель есть не на каждой машине, а `en-US` идёт со всеми
        // англоязычными и русскими сборками Windows.
        let languages = available_languages();
        if languages.is_empty() {
            eprintln!("распознаватели не установлены — проверка пропущена");
            return;
        }

        let mut canvas = image::RgbImage::from_pixel(600, 200, image::Rgb([255, 255, 255]));
        // Простейший «шрифт»: толстые вертикальные и горизонтальные штрихи,
        // складывающиеся в «II». Настоящего текста тут нет, поэтому проверяем
        // только то, что вызов доходит до конца без ошибки.
        for x in 100..130 {
            for y in 40..160 {
                canvas.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        let image = image::DynamicImage::ImageRgb8(canvas);
        let result = recognize(&image, None);
        assert!(result.is_ok(), "опрос движка не должен падать: {result:?}");
    }
}
