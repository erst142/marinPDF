//! Распознавание текста (OCR) и создание PDF с текстовым слоем.
//!
//! ## Выбор движка
//!
//! Распознаёт сама Windows — `Windows.Media.Ocr` (обёртка в [`crate::winocr`]).
//! До этого здесь был Tesseract, и он требовал от пользователя отдельной
//! установки на сотню мегабайт, где ещё надо было вспомнить про галочку
//! «русский язык». Системный движок не весит в установщике ничего, языковые
//! пакеты обычно уже стоят, а качество на печатных сканах сопоставимо.
//!
//! Второй движок — PP-OCRv5 на ONNX ([`crate::ppocr`]): детектор строк и
//! распознаватель нужного языка, скачиваемые на экране моделей. Он нужен там,
//! где у Windows нет языкового пакета, и там, где важна уверенность: системный
//! движок её **не сообщает**, и мы не подменяем её выдуманным числом —
//! интерфейсу честно сообщается `reportsConfidence: false`.
//!
//! Выбор движка — параметр `engine`. «Авто» оставляет системный движок первым:
//! он проверен на живых сканах и ничего не весит. PP-OCR берётся, когда у
//! Windows нет нужного языка, или когда его выбрали явно.
//!
//! ## Как получается «PDF с возможностью поиска»
//!
//! Ключевая мысль: исходную картинку страницы **трогать не нужно**. Поверх неё
//! кладётся невидимый текст (режим отрисовки `3 Tr`) ровно там, где движок
//! нашёл слова. Визуально документ не меняется ни на пиксель, но текст
//! выделяется, ищется и копируется.
//!
//! Тонкость, из-за которой у самодельных реализаций «плывёт» выделение: ширина
//! невидимого слова почти никогда не совпадает с шириной картинки под ним.
//! Здесь это исправляется оператором `Tz` — горизонтальным масштабированием
//! текста: строка растягивается ровно до ширины распознанной области, и рамка
//! выделения ложится на слово точно.
//!
//! ## Про выравнивание наклона
//!
//! Системный движок плохо переносит перекос, поэтому страница выправляется
//! заранее нашим `scan::geometry::deskew`. Но рамки слов возвращаются в
//! координатах **выправленной** картинки, а невидимый текст ложится на
//! **исходную**. Поэтому после распознавания каждая рамка поворачивается
//! обратно на тот же угол вокруг центра изображения. Без этой поправки
//! текстовый слой уезжает тем сильнее, чем кривее лежал лист в сканере.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use lopdf::content::{Content, Operation};
use lopdf::Object;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::info;
use crate::ops::{BoxRect, OpOutcome, SourceRef, Timer};
use crate::pdfdoc;
use crate::scan::geometry;
use crate::textfont::{FontFamily, TextFont, Writing};
use crate::textprobe;
use crate::util;
use crate::winocr;

// ---------------------------------------------------------------------------
// Сведения о движке
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrEngineInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub available: bool,
    /// Языки, для которых в системе есть распознаватель.
    pub languages: Vec<winocr::RecognizerLanguage>,
    pub has_russian: bool,
    /// Сообщает ли движок уверенность распознавания. У системного — нет.
    pub reports_confidence: bool,
    /// Наибольшая сторона картинки, которую примет движок.
    pub max_image_dimension: u32,
    /// Что делать, если нужного языка нет.
    pub hint: &'static str,
    /// Все движки — для выбора в окне распознавания.
    pub engines: Vec<EngineOption>,
}

/// Движок распознавания в списке выбора.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineOption {
    pub id: &'static str,
    pub name: &'static str,
    pub available: bool,
    /// Двухбуквенные коды языков, которые движок готов читать сейчас.
    pub languages: Vec<String>,
    pub reports_confidence: bool,
    /// Чего не хватает, если движок недоступен.
    pub hint: Option<String>,
}

/// Проверяет готовность распознавания: есть ли движок и какие языки доступны.
pub fn engine_info() -> OcrEngineInfo {
    let languages = winocr::available_languages();
    OcrEngineInfo {
        id: "windows",
        name: "Распознавание Windows",
        available: !languages.is_empty(),
        has_russian: languages.iter().any(is_russian),
        languages,
        reports_confidence: false,
        max_image_dimension: winocr::max_image_dimension(),
        hint: "Языки добавляются в «Параметры → Время и язык → Язык и регион»: \
               выберите язык, откройте «Параметры языка» и отметьте «Распознавание текста».",
        engines: engine_options(),
    }
}

fn engine_options() -> Vec<EngineOption> {
    let windows: Vec<String> = winocr::available_languages()
        .iter()
        .map(|language| crate::nmt::normalize_language(&language.tag))
        .collect();
    let ppocr = crate::ppocr::languages();
    // Мастер-выключатель ИИ: PP-OCR — нейросеть, и при выключенном ИИ она
    // недоступна вовсе, а не «не скачана». Разница видна человеку, и
    // поэтому написана прямо.
    let ai_on = crate::ai::enabled();
    vec![
        EngineOption {
            id: ENGINE_WINDOWS,
            name: "Распознавание Windows",
            available: !windows.is_empty(),
            hint: windows
                .is_empty()
                .then(|| "В системе не установлен ни один язык распознавания".to_string()),
            languages: windows,
            reports_confidence: false,
        },
        EngineOption {
            id: ENGINE_PPOCR,
            name: "PP-OCRv5",
            available: ai_on && !ppocr.is_empty(),
            hint: if !ai_on {
                Some("ИИ выключен в настройках («Перевод и ИИ»)".to_string())
            } else {
                ppocr.is_empty().then(|| {
                    "Скачайте детектор строк и распознаватель языка на экране «Модели и службы ИИ»"
                        .to_string()
                })
            },
            languages: ppocr,
            reports_confidence: true,
        },
    ]
}

const ENGINE_AUTO: &str = "auto";
const ENGINE_WINDOWS: &str = "windows";
const ENGINE_PPOCR: &str = "ppocr";

/// Движок, который будет работать: выбранный явно или подобранный под язык.
///
/// «Авто» — системный движок, если у него есть язык, иначе PP-OCR, если у него
/// есть. Системный первым, потому что он проверен на живых сканах и ничего не
/// весит; PP-OCR, скачанный человеком, выручает там, где у Windows языка нет.
fn resolve_engine(options: &OcrOptions) -> AppResult<&'static str> {
    resolve_engine_with(options, crate::ai::enabled())
}

/// Движок, который будет работать, — при заданном состоянии мастер-выключателя.
///
/// Отдельная функция — чтобы правило «ИИ выключен» можно было проверить, не
/// трогая настройку: тесты идут параллельно, и запрет, оставленный на
/// чужой тест, сломал бы и его.
fn resolve_engine_with(options: &OcrOptions, ai_on: bool) -> AppResult<&'static str> {
    let wanted = options.engine.trim();
    let language = options.language.trim();
    let explicit = !language.is_empty() && !language.eq_ignore_ascii_case("auto");
    let windows_ready = winocr::is_available()
        && (!explicit
            || winocr::available_languages()
                .iter()
                .any(|l| crate::nmt::normalize_language(&l.tag) == crate::nmt::normalize_language(language)));
    // Мастер-выключатель ИИ: PP-OCR — нейросеть, и при выключенном ИИ она
    // не запускается вовсе. Остаётся системный движок Windows, а он ничего
    // не весит и ничего не качает.
    let ppocr_ready = ai_on && crate::ppocr::is_ready(Some(language));

    match wanted {
        ENGINE_WINDOWS => require_windows().map(|_| ENGINE_WINDOWS),
        ENGINE_PPOCR => {
            if !ai_on {
                return Err(crate::ai::disabled());
            }
            crate::ppocr::models_for(Some(language)).map(|_| ENGINE_PPOCR)
        }
        _ if windows_ready => Ok(ENGINE_WINDOWS),
        _ if ppocr_ready => Ok(ENGINE_PPOCR),
        // Не готов ни один. При выключенном ИИ объясняем оба конца сразу:
        // чего не хватает в системе и почему второй движок не выручит.
        _ if !ai_on => Err(AppError::ToolMissing(
            "ИИ выключен в настройках, а в Windows нет распознавания текста. \
             Включите ИИ («Перевод и ИИ») или добавьте язык с распознавателем \
             в «Параметры → Время и язык»."
                .into(),
        )),
        // Не готов ни один — объясняем про системный: он не требует загрузок,
        // и путь к нему короче.
        _ => require_windows().map(|_| ENGINE_WINDOWS),
    }
}

fn is_russian(language: &winocr::RecognizerLanguage) -> bool {
    language.tag.eq_ignore_ascii_case("ru") || language.tag.to_lowercase().starts_with("ru-")
}

/// Разрешает значение `language` из параметров в конкретный тег движка.
///
/// `auto` означает «русский, если он есть». Русскоязычные документы — основной
/// сценарий приложения, а движок, запущенный на языках профиля, на смешанном
/// русско-английском тексте склонен выбирать латиницу.
fn resolve_language(requested: &str) -> Option<String> {
    let requested = requested.trim();
    if !requested.is_empty() && !requested.eq_ignore_ascii_case("auto") {
        return Some(requested.to_string());
    }
    let languages = winocr::available_languages();
    languages
        .iter()
        .find(|l| is_russian(l))
        .or_else(|| languages.first())
        .map(|l| l.tag.clone())
}

fn require_windows() -> AppResult<()> {
    if winocr::is_available() {
        Ok(())
    } else {
        Err(AppError::ToolMissing(
            "распознаватель текста Windows. Откройте «Параметры → Время и язык → \
             Язык и регион», выберите русский язык, зайдите в «Параметры языка» и \
             отметьте компонент «Распознавание текста»."
                .into(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Параметры
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Тег языка BCP-47 (`ru`, `en-US`) либо `auto`.
    #[serde(default = "default_language")]
    pub language: String,
    /// Разрешение растеризации. 300 — оптимум для печатного текста: ниже
    /// теряются засечки и тонкие штрихи, выше — растёт время без прироста
    /// точности.
    #[serde(default = "default_ocr_dpi")]
    pub dpi: u32,
    /// Пропускать страницы, где текстовый слой уже есть.
    #[serde(default = "yes")]
    pub skip_pages_with_text: bool,
    /// Перед распознаванием повышать контраст.
    #[serde(default = "yes")]
    pub preprocess: bool,
    /// Выправлять наклон страницы. Системный движок к перекосу чувствителен.
    #[serde(default = "yes")]
    pub deskew: bool,
    /// Выбеливать цветные чернила — печати, штампы, цветные подписи.
    ///
    /// По умолчанию выключено: на документе, где цветом набран сам текст
    /// (синие заголовки, таблицы), выбеливание сотрёт его вместе с печатью.
    #[serde(default)]
    pub drop_color: bool,
    /// Движок: `auto`, `windows` или `ppocr`.
    #[serde(default = "default_engine")]
    pub engine: String,
}

fn default_language() -> String {
    "auto".into()
}
fn default_engine() -> String {
    ENGINE_AUTO.into()
}
fn default_ocr_dpi() -> u32 {
    300
}
fn yes() -> bool {
    true
}

// `#[derive(Default)]` здесь использовать нельзя: он заполнит поля нулями и
// `false`, не заглянув в `#[serde(default = "…")]`. Расхождение всплывает
// только там, где параметры создаются из кода, — например в пакетном движке.
impl Default for OcrOptions {
    fn default() -> Self {
        OcrOptions {
            pages: None,
            language: default_language(),
            dpi: default_ocr_dpi(),
            skip_pages_with_text: true,
            preprocess: true,
            deskew: true,
            drop_color: false,
            engine: default_engine(),
        }
    }
}

// ---------------------------------------------------------------------------
// Распознанные слова
// ---------------------------------------------------------------------------

/// Слово в координатах растра: начало отсчёта в левом верхнем углу.
#[derive(Debug, Clone)]
pub struct OcrWord {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Номер строки — по нему собирается читаемый текст.
    pub line: u32,
    /// Уверенность, 0…1, — у движков, которые её сообщают.
    pub confidence: Option<f32>,
}

/// Насколько цветные чернила выбеливаются сверх самого светлого канала.
///
/// Подобрано на живом скане с синей печатью поверх текста: при 0,6 печать
/// уходит в почти белый, а чёрный текст под ней остаётся чёрным. При 1,0
/// выбеливание задевает уже и слегка подкрашенный текст.
const DROP_GAIN: f32 = 0.6;

/// Выбеливает цветные чернила: печати, штампы, цветные подписи.
///
/// Синяя печать поверх строки — обычное дело на российских документах, и
/// движок на таком месте путается: он читает текст самой печати, строки
/// рвутся, а слова под кольцом штампа пропадают.
///
/// Приём: цветные чернила поглощают не весь свет, поэтому в самом светлом
/// канале они заметно светлее, чем в яркости по формуле. Чёрный текст
/// поглощает все каналы одинаково и в любом канале остаётся тёмным. Значит,
/// если взять самый светлый канал и прибавить к нему «цветность» (разницу
/// между самым светлым и самым тёмным каналом), печать уйдёт в белое, а
/// текст не изменится.
///
/// Где печать лежит плотно и поверх букв, чернила закрывают текст на самом
/// скане — там не помогает никакая предобработка.
fn drop_colored_ink(image: image::DynamicImage) -> image::DynamicImage {
    let rgb = image.to_rgb8();
    let mut gray = image::GrayImage::new(rgb.width(), rgb.height());
    for (target, source) in gray.pixels_mut().zip(rgb.pixels()) {
        let [r, g, b] = source.0;
        let max = r.max(g).max(b) as f32;
        let min = r.min(g).min(b) as f32;
        let value = max + (max - min) * DROP_GAIN;
        target.0[0] = value.min(255.0) as u8;
    }
    image::DynamicImage::ImageLuma8(gray)
}

/// Подготовка изображения к распознаванию.
///
/// Движок заметно лучше работает с полутоновым изображением высокой
/// контрастности, чем с цветным сканом: цветной шум и лёгкая желтизна бумаги
/// сбивают внутренний порог бинаризации. Приводим к серому и слегка растягиваем
/// гистограмму — простое действие, дающее ощутимый прирост на плохих сканах.
fn preprocess(image: image::DynamicImage) -> image::DynamicImage {
    let mut gray = image.to_luma8();

    // Находим фактический диапазон яркостей, отбрасывая по 1 % с краёв, чтобы
    // одиночные чёрные точки и блики не задавали границы.
    let mut histogram = [0u32; 256];
    for pixel in gray.pixels() {
        histogram[pixel.0[0] as usize] += 1;
    }
    let total: u32 = histogram.iter().sum();
    let cut = (total as f32 * 0.01) as u32;

    let mut accumulated = 0;
    let mut low = 0u8;
    for (value, count) in histogram.iter().enumerate() {
        accumulated += count;
        if accumulated > cut {
            low = value as u8;
            break;
        }
    }
    accumulated = 0;
    let mut high = 255u8;
    for (value, count) in histogram.iter().enumerate().rev() {
        accumulated += count;
        if accumulated > cut {
            high = value as u8;
            break;
        }
    }

    if high > low + 8 {
        let span = (high - low) as f32;
        for pixel in gray.pixels_mut() {
            let value = ((pixel.0[0].saturating_sub(low)) as f32 / span * 255.0).clamp(0.0, 255.0);
            pixel.0[0] = value as u8;
        }
    }

    image::DynamicImage::ImageLuma8(gray)
}

/// Распознаёт одну страницу. Координаты слов возвращаются в системе **исходной**
/// картинки, даже если ради распознавания её пришлось выправлять.
fn recognize_page(
    image: &image::DynamicImage,
    options: &OcrOptions,
    engine: &str,
) -> AppResult<Vec<OcrWord>> {
    let language = resolve_language(&options.language);

    let (prepared, angle) = if options.deskew {
        // Больше пяти градусов — это уже не перекос при сканировании, а
        // повёрнутый лист; правкой такого мы рискуем испортить нормальную
        // страницу с диагональным штампом.
        geometry::deskew(image, 5.0)
    } else {
        (image.clone(), 0.0)
    };
    // Цветные чернила выбеливаются до растяжения контраста: иначе печать
    // задаёт нижнюю границу гистограммы и «съедает» часть диапазона у текста.
    let prepared = if options.drop_color {
        drop_colored_ink(prepared)
    } else {
        prepared
    };
    let prepared = if options.preprocess {
        preprocess(prepared)
    } else {
        prepared
    };

    let raw = if engine == ENGINE_PPOCR {
        // Язык PP-OCR — из параметров, а не из списка Windows: у системного
        // движка может не быть языка, ради которого PP-OCR и выбран.
        let requested = options.language.trim();
        crate::ppocr::recognize(&prepared, Some(requested))?
    } else {
        winocr::recognize(&prepared, language.as_deref())?
    };

    let center = (image.width() as f32 / 2.0, image.height() as f32 / 2.0);
    let words = raw
        .into_iter()
        .map(|word| {
            let (left, top, width, height) = if angle.abs() > 0.01 {
                // Картинку повернули по часовой стрелке на `angle` — значит
                // рамку надо повернуть на столько же обратно.
                unrotate_box(
                    word.left,
                    word.top,
                    word.width,
                    word.height,
                    -angle.to_radians(),
                    center.0,
                    center.1,
                )
            } else {
                (word.left, word.top, word.width, word.height)
            };
            OcrWord {
                text: word.text,
                left,
                top,
                width,
                height,
                line: word.line,
                confidence: word.confidence,
            }
        })
        .collect();
    Ok(words)
}

/// Средняя уверенность слов страницы — если движок её сообщает.
fn mean_confidence(words: &[OcrWord]) -> Option<f32> {
    let known: Vec<f32> = words.iter().filter_map(|word| word.confidence).collect();
    (!known.is_empty()).then(|| known.iter().sum::<f32>() / known.len() as f32)
}

/// Поворачивает рамку вокруг точки и возвращает охватывающий прямоугольник.
///
/// Ось Y направлена вниз, поэтому матрица `[[cos, −sin], [sin, cos]]` даёт
/// поворот по часовой стрелке — та же договорённость, что у
/// `imageproc::rotate_about_center` и у `scan::geometry::rotate`.
fn unrotate_box(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    theta: f32,
    cx: f32,
    cy: f32,
) -> (f32, f32, f32, f32) {
    let (sin, cos) = theta.sin_cos();
    let corners = [
        (left, top),
        (left + width, top),
        (left, top + height),
        (left + width, top + height),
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

// ---------------------------------------------------------------------------
// Результаты
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrPageResult {
    pub page: u32,
    pub text: String,
    pub words: u32,
    pub skipped: bool,
    /// Средняя уверенность слов, 0…1. Пусто — движок её не сообщает.
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrReport {
    pub outcome: Option<OpOutcome>,
    pub pages: Vec<OcrPageResult>,
    pub text: String,
    /// Язык, на котором работал движок.
    pub language: Option<String>,
    /// Какой движок распознавал: `windows` или `ppocr`.
    pub engine: String,
    pub elapsed_ms: u64,
}

/// Собирает распознанные слова обратно в читаемый текст, восстанавливая строки.
fn words_to_text(words: &[OcrWord]) -> String {
    let mut out = String::new();
    let mut current_line: Option<u32> = None;
    for word in words {
        match current_line {
            Some(id) if id == word.line => out.push(' '),
            Some(_) => out.push('\n'),
            None => {}
        }
        current_line = Some(word.line);
        out.push_str(&word.text);
    }
    out
}

/// Текст, распознанный в прямоугольнике страницы.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionText {
    /// Текст с переводами строк: так его собрали слова движка.
    pub text: String,
    /// Сколько слов распознано.
    pub words: u32,
    /// Движок, который распознавал: `windows` или `ppocr`.
    pub engine: String,
    /// Язык, на котором работал движок.
    pub language: Option<String>,
    /// Средняя уверенность слов, 0…1. Пусто — движок её не сообщает.
    pub confidence: Option<f32>,
}

/// Распознаёт текст в прямоугольнике страницы.
///
/// Прямоугольник — в координатах интерфейса: пункты от левого верхнего угла
/// видимого листа. Так его отдаёт рамка блока, и пересчитывать ничего не нужно.
///
/// Нужен там, где шрифт блока прочесть нельзя: буквы на странице нарисованы
/// по-настоящему, и картинка читается всегда.
pub fn recognize_region(
    path: &Path,
    password: Option<&str>,
    page: u32,
    region: BoxRect,
    options: &OcrOptions,
) -> AppResult<RegionText> {
    let engine = resolve_engine(options)?;
    let (image, _dpi) =
        info::render_page_region(path, password, page, region, Some(options.dpi))?;
    // Вырезанный блок не выправляем: он и так стоит ровно, а движок выбрал бы
    // угол по случайной черте и увёл бы весь текст.
    let mut options = options.clone();
    options.deskew = false;
    let words = recognize_page(&image, &options, engine)?;
    Ok(RegionText {
        text: words_to_text(&words),
        words: words.len() as u32,
        engine: engine.to_string(),
        language: report_language(&options, engine),
        confidence: mean_confidence(&words),
    })
}

// ---------------------------------------------------------------------------
// Ход работы
// ---------------------------------------------------------------------------

/// Сколько страниц распознано — для шкалы в окне распознавания.
///
/// Страница на сканах в 300 dpi идёт секунды, а документ бывает в сотни
/// листов: без шкалы человек видит крутящийся значок и не знает, ждать ему
/// минуту или час. Пропущенная страница (текст уже есть) тоже засчитывается —
/// она ведь сделана.
#[derive(Debug, Clone, Copy)]
pub struct OcrProgress {
    /// Сколько страниц из выбранных уже позади.
    pub done: u32,
    pub total: u32,
    /// Номер страницы в документе, которую распознают сейчас. Пусто — все
    /// распознаны и идёт запись файла.
    pub page: Option<u32>,
}

/// Наблюдение за распознаванием: ход работы наружу, отмена внутрь.
pub struct OcrWatch<'a> {
    pub cancel: &'a AtomicBool,
    pub progress: &'a dyn Fn(OcrProgress),
}

static NEVER_CANCELLED: AtomicBool = AtomicBool::new(false);

fn unobserved(_: OcrProgress) {}

impl OcrWatch<'static> {
    /// Без шкалы и без отмены — для тестов и вызовов изнутри ядра.
    pub fn quiet() -> OcrWatch<'static> {
        OcrWatch {
            cancel: &NEVER_CANCELLED,
            progress: &unobserved,
        }
    }
}

impl OcrWatch<'_> {
    /// Перед каждой страницей: остановили — выходим, нет — сообщаем, какая
    /// идёт. Отмена проверяется между страницами: внутри страницы прервать
    /// движок Windows нечем, а ждать её — секунды.
    fn page(&self, done: usize, total: usize, page: u32) -> AppResult<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Распознавание остановлено"));
        }
        (self.progress)(OcrProgress {
            done: done as u32,
            total: total as u32,
            page: Some(page),
        });
        Ok(())
    }

    fn finished(&self, total: usize) {
        (self.progress)(OcrProgress {
            done: total as u32,
            total: total as u32,
            page: None,
        });
    }
}

// ---------------------------------------------------------------------------
// Только текст
// ---------------------------------------------------------------------------

/// Распознаёт документ и возвращает текст, ничего не записывая.
pub fn extract_text(source: &SourceRef, options: &OcrOptions) -> AppResult<OcrReport> {
    extract_text_watched(source, options, &OcrWatch::quiet())
}

/// [`extract_text`] со шкалой и отменой.
pub fn extract_text_watched(source: &SourceRef, options: &OcrOptions, watch: &OcrWatch) -> AppResult<OcrReport> {
    let timer = Timer::start();
    let engine = resolve_engine(options)?;
    let input = source.as_path();

    let doc = crate::pdfium_engine::open(&input, source.password())?;
    let total = doc.pages().len() as u32;
    drop(doc);

    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let mut pages = Vec::with_capacity(targets.len());
    let mut all_text = String::new();

    for (done, number) in targets.iter().enumerate() {
        watch.page(done, targets.len(), *number)?;
        let image = info::render_page(&input, source.password(), *number, options.dpi)?;
        let words = recognize_page(&image, options, engine)?;
        let text = words_to_text(&words);

        if !all_text.is_empty() {
            all_text.push_str("\n\n");
        }
        all_text.push_str(&text);

        pages.push(OcrPageResult {
            page: *number,
            text,
            words: words.len() as u32,
            skipped: false,
            confidence: mean_confidence(&words),
        });
    }
    watch.finished(targets.len());

    Ok(OcrReport {
        outcome: None,
        pages,
        text: all_text,
        language: report_language(options, engine),
        engine: engine.to_string(),
        elapsed_ms: timer.ms(),
    })
}

// ---------------------------------------------------------------------------
// PDF с текстовым слоем
// ---------------------------------------------------------------------------

/// Добавляет к документу невидимый текстовый слой.
///
/// Исходное изображение страницы остаётся нетронутым — мы только дописываем
/// содержимое. Поэтому операция безопасна: качество скана не меняется, а файл
/// вырастает лишь на размер текста и шрифта.
pub fn make_searchable(
    source: &SourceRef,
    options: &OcrOptions,
    output: &Path,
) -> AppResult<OcrReport> {
    make_searchable_watched(source, options, output, &OcrWatch::quiet())
}

/// [`make_searchable`] со шкалой и отменой.
pub fn make_searchable_watched(
    source: &SourceRef,
    options: &OcrOptions,
    output: &Path,
    watch: &OcrWatch,
) -> AppResult<OcrReport> {
    let timer = Timer::start();
    let engine = resolve_engine(options)?;
    let input = source.as_path();

    // Где текст уже есть — узнаём постранично, на ходу. Обход всего документа
    // ради этого стоил полного разбора каждой страницы (а на большом файле —
    // ещё и извлечения текста движком), хотя распознаются-то выбранные
    // страницы.
    let mut doc = pdfdoc::load(&input, source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    let total = page_ids.len() as u32;

    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let mut recognized: Vec<(u32, Vec<OcrWord>, f32, f32)> = Vec::new();
    let mut pages_report = Vec::with_capacity(targets.len());
    let mut all_text = String::new();

    for (done, number) in targets.iter().enumerate() {
        watch.page(done, targets.len(), *number)?;
        // Повторно распознавать страницу с готовым текстовым слоем незачем.
        let has_text = page_ids
            .get((*number - 1) as usize)
            .map(|page_id| textprobe::page_presence(&doc, *page_id).is_present())
            .unwrap_or(false);
        if options.skip_pages_with_text && has_text {
            pages_report.push(OcrPageResult {
                page: *number,
                text: String::new(),
                words: 0,
                skipped: true,
                confidence: None,
            });
            continue;
        }

        let image = info::render_page(&input, source.password(), *number, options.dpi)?;
        let (pixel_w, pixel_h) = (image.width() as f32, image.height() as f32);
        let words = recognize_page(&image, options, engine)?;
        let text = words_to_text(&words);

        if !all_text.is_empty() {
            all_text.push_str("\n\n");
        }
        all_text.push_str(&text);

        pages_report.push(OcrPageResult {
            page: *number,
            text,
            words: words.len() as u32,
            skipped: false,
            confidence: mean_confidence(&words),
        });
        recognized.push((*number, words, pixel_w, pixel_h));
    }

    if recognized.is_empty() {
        return Err(AppError::msg(
            "Распознавать нечего: на выбранных страницах уже есть текстовый слой",
        ));
    }
    watch.finished(targets.len());

    // Шрифт узнаёт полный набор символов до внедрения. Письменность — по
    // распознанному: у Arial иероглифов нет, и у всех знаков китайского скана
    // был бы один глиф `.notdef` — такой слой не копируется и не ищется.
    let sample: String = recognized
        .iter()
        .flat_map(|(_, words, _, _)| words.iter().map(|word| word.text.as_str()))
        .collect();
    let mut font = TextFont::load_for(FontFamily::Sans, Writing::of_text(&sample));
    for (_, words, _, _) in &recognized {
        for word in words {
            font.prepare(&word.text);
        }
    }
    let font_id = font.install(&mut doc)?;

    for (number, words, pixel_w, pixel_h) in &recognized {
        let page_id = page_ids[(*number - 1) as usize];
        let area = pdfdoc::visible_box(&doc, page_id);
        // Масштаб перевода пикселей растра в пункты страницы.
        let scale_x = area.width() / pixel_w.max(1.0);
        let scale_y = area.height() / pixel_h.max(1.0);

        let font_name = pdfdoc::free_resource_name(&doc, page_id, "Font", "MPOF");
        pdfdoc::add_page_resource(&mut doc, page_id, "Font", &font_name, font_id)?;

        let ops = invisible_text(words, &font, &font_name, area, scale_x, scale_y);
        let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
        pdfdoc::overlay(&mut doc, page_id, bytes)?;
    }

    pdfdoc::save(&mut doc, output)?;

    let scanned = pages_report.iter().filter(|p| !p.skipped).count();

    Ok(OcrReport {
        outcome: Some(
            OpOutcome::single(output, total, timer.ms())
                .note(format!("Распознано страниц: {scanned}")),
        ),
        pages: pages_report,
        text: all_text,
        language: report_language(options, engine),
        engine: engine.to_string(),
        elapsed_ms: timer.ms(),
    })
}

/// Невидимый текстовый слой: блок `BT … ET`, где каждое слово лежит на своей
/// рамке.
///
/// Рамки — в пикселях растра, `scale_x`/`scale_y` переводят их в пункты
/// страницы, а `area` — видимая область, на которую растр лёг. Общая для
/// распознавания и для сборки DjVu: текстовый слой обоих должен выделяться и
/// копироваться одинаково, а два набора одних и тех же формул однажды
/// разошлись бы.
pub(crate) fn invisible_text(
    words: &[OcrWord],
    font: &TextFont,
    font_name: &str,
    area: pdfdoc::Rect,
    scale_x: f32,
    scale_y: f32,
) -> Vec<Operation> {
    let mut ops: Vec<Operation> = vec![
        Operation::new("BT", vec![]),
        // Режим отрисовки 3 — «не рисовать»: текст есть, но его не видно.
        Operation::new("Tr", vec![Object::Integer(3)]),
    ];

    for word in words {
        let box_width = word.width * scale_x;
        let box_height = word.height * scale_y;
        if box_width <= 0.1 || box_height <= 0.1 {
            continue;
        }

        // Ось Y растра направлена вниз, у страницы — вверх.
        let x = area.x0 + word.left * scale_x;
        let y = area.y1 - (word.top + word.height) * scale_y;

        // Кегль подбираем по высоте рамки: движок охватывает ею прописные
        // буквы вместе с выносными элементами.
        let size = (box_height * 0.86).max(1.0);
        let natural = font.width(&word.text, size);
        // Горизонтальное масштабирование, чтобы невидимое слово легло
        // ровно на видимое: иначе рамка выделения уезжает.
        let horizontal = if natural > 0.01 {
            (box_width / natural * 100.0).clamp(10.0, 400.0)
        } else {
            100.0
        };

        ops.push(Operation::new(
            "Tf",
            vec![
                Object::Name(font_name.as_bytes().to_vec()),
                Object::Real(size),
            ],
        ));
        ops.push(Operation::new("Tz", vec![Object::Real(horizontal)]));
        ops.push(Operation::new(
            "Tm",
            vec![
                Object::Real(1.0),
                Object::Real(0.0),
                Object::Real(0.0),
                Object::Real(1.0),
                Object::Real(x),
                Object::Real(y),
            ],
        ));
        ops.extend(font.show(&word.text, size));
    }

    ops.push(Operation::new("ET", vec![]));
    ops
}

impl From<winocr::RawWord> for OcrWord {
    fn from(word: winocr::RawWord) -> OcrWord {
        OcrWord {
            text: word.text,
            left: word.left,
            top: word.top,
            width: word.width,
            height: word.height,
            line: word.line,
            confidence: word.confidence,
        }
    }
}

/// Язык для отчёта: у системного движка — его тег, у PP-OCR — запрошенный.
fn report_language(options: &OcrOptions, engine: &str) -> Option<String> {
    if engine == ENGINE_PPOCR {
        let requested = crate::nmt::normalize_language(&options.language);
        Some(if requested.is_empty() || requested == "auto" {
            "ru".into()
        } else {
            requested
        })
    } else {
        resolve_language(&options.language)
    }
}

/// Распознаёт изображения и собирает из них PDF с текстовым слоем.
///
/// Это путь «со сканера в архив»: на входе набор снимков, на выходе документ,
/// который выглядит как оригинал и при этом ищется поиском.
pub fn images_to_searchable_pdf(
    images: &[String],
    options: &OcrOptions,
    output: &Path,
    watch: &OcrWatch,
) -> AppResult<OcrReport> {
    let timer = Timer::start();
    resolve_engine(options)?;

    let staging = util::scratch_dir("ocr-images")?;
    let intermediate = staging.join("scan.pdf");

    let result = (|| -> AppResult<OcrReport> {
        crate::ops::convert_to::images_to_pdf(
            images,
            &crate::ops::convert_to::ImagesToPdfOptions {
                assumed_dpi: options.dpi,
                ..Default::default()
            },
            &intermediate,
        )?;

        let source = SourceRef {
            path: util::path_str(&intermediate),
            pages: None,
            password: None,
        };
        let mut report = make_searchable_watched(&source, options, output, watch)?;
        report.elapsed_ms = timer.ms();
        Ok(report)
    })();

    let _ = std::fs::remove_dir_all(&staging);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_serde() {
        // Ровно та ошибка, из-за которой заведено правило писать `Default`
        // вручную: производный `Default` дал бы `dpi = 0` и пустой язык.
        let from_serde: OcrOptions = serde_json::from_str("{}").unwrap();
        let from_code = OcrOptions::default();
        assert_eq!(from_serde.dpi, from_code.dpi);
        assert_eq!(from_serde.language, from_code.language);
        assert_eq!(from_serde.deskew, from_code.deskew);
        assert_eq!(from_serde.preprocess, from_code.preprocess);
        assert_eq!(
            from_serde.skip_pages_with_text,
            from_code.skip_pages_with_text
        );
        assert_eq!(from_serde.drop_color, from_code.drop_color);
    }

    #[test]
    fn colored_ink_is_lightened_and_black_text_stays() {
        let mut rgb = image::RgbImage::new(4, 1);
        // Синяя печать, красный штамп, чёрный текст и бумага.
        rgb.put_pixel(0, 0, image::Rgb([0, 100, 180]));
        rgb.put_pixel(1, 0, image::Rgb([200, 30, 30]));
        rgb.put_pixel(2, 0, image::Rgb([20, 20, 20]));
        rgb.put_pixel(3, 0, image::Rgb([250, 250, 245]));

        let out = drop_colored_ink(image::DynamicImage::ImageRgb8(rgb)).to_luma8();
        // Цветные чернила ушли в белое.
        assert!(out.get_pixel(0, 0).0[0] >= 250);
        assert!(out.get_pixel(1, 0).0[0] >= 250);
        // Чёрный текст не тронут: цветности нет, прибавлять нечего.
        assert_eq!(out.get_pixel(2, 0).0[0], 20);
        // Бумага осталась бумагой.
        assert!(out.get_pixel(3, 0).0[0] >= 250);
    }

    /// Текст, который лежит поверх печати, темнеет в обоих каналах — он должен
    /// остаться темнее бумаги, иначе строка под кольцом штампа пропадёт.
    #[test]
    fn text_under_the_stamp_stays_darker_than_paper() {
        let mut rgb = image::RgbImage::new(2, 1);
        rgb.put_pixel(0, 0, image::Rgb([20, 30, 90]));
        rgb.put_pixel(1, 0, image::Rgb([250, 250, 250]));

        let out = drop_colored_ink(image::DynamicImage::ImageRgb8(rgb)).to_luma8();
        assert!(out.get_pixel(0, 0).0[0] < 160);
        assert!(out.get_pixel(0, 0).0[0] > 20);
    }

    /// Серое изображение выбеливание не меняет вовсе: цветности нет.
    #[test]
    fn gray_image_is_untouched() {
        let mut gray = image::GrayImage::new(2, 1);
        gray.put_pixel(0, 0, image::Luma([15]));
        gray.put_pixel(1, 0, image::Luma([200]));

        let out = drop_colored_ink(image::DynamicImage::ImageLuma8(gray)).to_luma8();
        assert_eq!(out.get_pixel(0, 0).0[0], 15);
        assert_eq!(out.get_pixel(1, 0).0[0], 200);
    }

    #[test]
    fn box_rotation_is_reversible() {
        let (x, y, w, h) = (100.0f32, 50.0, 40.0, 20.0);
        let theta = 3.0f32.to_radians();
        let (rx, ry, rw, rh) = unrotate_box(x, y, w, h, theta, 300.0, 200.0);
        // Обратный поворот охватывающего прямоугольника чуть шире исходного —
        // это нормально, важно, что центр возвращается на место.
        let (bx, by, bw, bh) = unrotate_box(rx, ry, rw, rh, -theta, 300.0, 200.0);
        assert!((bx + bw / 2.0 - (x + w / 2.0)).abs() < 0.5);
        assert!((by + bh / 2.0 - (y + h / 2.0)).abs() < 0.5);
    }

    #[test]
    fn text_joins_by_line() {
        let words = vec![
            OcrWord {
                text: "Привет".into(),
                left: 0.0,
                top: 0.0,
                width: 10.0,
                height: 5.0,
                line: 0,
                confidence: Some(0.9),
            },
            OcrWord {
                text: "мир".into(),
                left: 12.0,
                top: 0.0,
                width: 8.0,
                height: 5.0,
                line: 0,
                confidence: Some(0.7),
            },
            OcrWord {
                text: "снова".into(),
                left: 0.0,
                top: 8.0,
                width: 9.0,
                height: 5.0,
                line: 1,
                confidence: None,
            },
        ];
        assert_eq!(words_to_text(&words), "Привет мир\nснова");
        // Среднее — только по словам, где уверенность есть: слово без неё не
        // тянет среднее к нулю.
        assert!((mean_confidence(&words).unwrap() - 0.8).abs() < 1e-5);
    }

    #[test]
    fn an_explicitly_chosen_engine_that_is_not_ready_explains_itself() {
        if crate::ppocr::is_ready(Some("ru")) {
            return;
        }
        let options = OcrOptions {
            engine: ENGINE_PPOCR.into(),
            language: "ru".into(),
            ..OcrOptions::default()
        };
        let error = resolve_engine(&options).unwrap_err().to_string();
        assert!(error.contains("PP-OCR"), "{error}");
    }

    /// При выключенном ИИ PP-OCR не выбирается никогда.
    ///
    /// Системный движок Windows при этом остаётся в силе: запрет касается
    /// нейросетей, а не распознавания как такового.
    #[test]
    fn with_ai_off_ppocr_is_never_chosen() {
        let options = OcrOptions {
            engine: ENGINE_AUTO.into(),
            language: "ru".into(),
            ..OcrOptions::default()
        };
        match resolve_engine_with(&options, false) {
            Ok(engine) => assert_ne!(
                engine, ENGINE_PPOCR,
                "при выключенном ИИ PP-OCR запускаться не должен"
            ),
            // Системного движка на этой машине может не быть — тогда отказ
            // правильный, и проверять тут нечего.
            Err(error) => {
                let message = error.to_string();
                assert!(message.contains("ИИ выключен"), "{message}");
            }
        }
    }

    /// Явный выбор PP-OCR при выключенном ИИ — отказ с объяснением.
    #[test]
    fn with_ai_off_ppocr_cannot_be_asked_for() {
        let options = OcrOptions {
            engine: ENGINE_PPOCR.into(),
            language: "ru".into(),
            ..OcrOptions::default()
        };
        let error = resolve_engine_with(&options, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("ИИ выключен"), "{error}");
    }
}
