//! Сеанс оцифровки: страницы, их обработка и сборка в готовый документ.
//!
//! Модуль связывает воедино остальные части сканера. Страница описывается не
//! готовым растром, а **рецептом**: путь к исходнику плюс что с ним сделать —
//! какие углы обрезать, какой фильтр применить, на сколько повернуть.
//!
//! Такой подход выбран не случайно. Пользователь по десять раз меняет фильтр и
//! двигает углы, прежде чем остановиться; если хранить результат, каждая правка
//! требовала бы возврата к оригиналу, а цепочка правок накапливала бы потери от
//! повторных интерполяций. Здесь же исходник всегда цел, а обработка каждый раз
//! выполняется с нуля — и предпросмотр, и итоговый файл получаются из одного и
//! того же рецепта, так что расхождений между тем, что видно, и тем, что
//! сохранилось, не бывает.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use base64::Engine as _;
use image::DynamicImage;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::ops::{OpOutcome, Timer};
use crate::pdfdoc::{self, Rect};
use crate::util;

use super::ai_page;
use super::detect::{self, QualityReport};
use super::dewarp;
use super::enhance::{self, EnhanceOptions, ScanFilter};
use super::geometry::{self, Point, Quad};

// ---------------------------------------------------------------------------
// Описание страницы
// ---------------------------------------------------------------------------

/// Рецепт одной страницы будущего документа.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanPage {
    /// Идентификатор для сопоставления с интерфейсом.
    pub id: String,
    /// Путь к исходному снимку или скану.
    pub source: String,
    /// Углы обрезки. Пусто — брать кадр целиком.
    #[serde(default)]
    pub quad: Option<Quad>,
    #[serde(default)]
    pub filter: ScanFilter,
    /// Поворот на четверти оборота: 0, 1, 2 или 3.
    #[serde(default)]
    pub rotation: i32,
    /// Довыровнять строки после обрезки.
    #[serde(default = "yes")]
    pub deskew: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessOptions {
    #[serde(flatten)]
    pub enhance: EnhanceOptions,
    /// Предел поворота при выравнивании строк, градусы.
    #[serde(default = "default_max_skew")]
    pub max_skew: f32,
    /// Выравнивать освещение: убрать тень от руки и перепад света.
    ///
    /// Снимок с телефона почти всегда снят при неравномерном свете, и без
    /// этого шага бумага остаётся серой с одной стороны и белой с другой.
    /// Скан со стекла шаг почти не трогает: там бумага и так ровная, и
    /// выравнивать нечего.
    #[serde(default = "yes")]
    pub illumination: bool,
    /// Выпрямлять изогнутый лист.
    ///
    /// Лист из книги или согнутый пополам снимок идёт дугой, и распознавание
    /// на дуге читает хуже, чем на прямой. Изгиб считается по строкам текста,
    /// поэтому на странице без текста выпрямление ничего не делает.
    #[serde(default = "yes")]
    pub dewarp: bool,
}

/// Предел выравнивания строк, градусы.
///
/// Десять — с оглядкой на оба случая. Лист, положенный на стекло рукой, уходит
/// и на десяток градусов; снимок с телефона после выпрямления перспективы
/// почти ровный, и большой запас ему только вредит.
///
/// Пятнадцать пробовали — стало хуже. Перебор углов всегда находит
/// какой-нибудь «лучший», и чем шире предел, тем размашистее промах на листе,
/// где структура читается в обе стороны: тетрадь в клетку доворачивало на
/// несколько градусов уже после честного выпрямления. Настоящая защита не в
/// пределе, а в проверке уверенности — она теперь стоит в
/// `geometry::estimate_skew`, — но и предел незачем делать шире необходимого.
fn default_max_skew() -> f32 {
    10.0
}

/// Значения по умолчанию задаются явно: производный `Default` не читает
/// атрибуты serde.
impl Default for ProcessOptions {
    fn default() -> Self {
        ProcessOptions {
            enhance: EnhanceOptions::default(),
            max_skew: default_max_skew(),
            illumination: true,
            dewarp: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Обработка
// ---------------------------------------------------------------------------

/// Обработанная страница: картинка и фильтр, которым она обработана.
///
/// Фильтр живёт рядом с картинкой, потому что при «Авто» он выбирается по
/// содержимому страницы, а не задаётся человеком заранее. По нему решается,
/// упаковывать ли страницу одним битом на пиксель, и решать это надо по
/// факту, а не по пожеланию.
pub struct ProcessedPage {
    /// Картинка после обработки.
    pub image: DynamicImage,
    /// Фильтр, которым обработана страница.
    pub filter: ScanFilter,
}

/// Дальнейшая обработка: выравнивание освещения и фильтр.
///
/// Общая часть для обоих путей — из файла и из уже загруженной картинки:
/// порядок шагов обязан совпадать, иначе предпросмотр показывал бы не то,
/// что уедет в документ.
fn finish(straight: DynamicImage, page: &ScanPage, options: &ProcessOptions) -> ProcessedPage {
    // Выравнивание освещения идёт после геометрии, а не до: поворот
    // заливает открывшиеся углы белым, и белая заливка попала бы в оценку
    // бумаги — поле сдвинулось бы и тень ушла бы не до конца.
    let lit = if options.illumination {
        match enhance::normalize_illumination(&straight) {
            Some(image) => image,
            None => straight,
        }
    } else {
        straight
    };
    let filtered = enhance::apply_filtered(&lit, &page_enhance(page, options));
    ProcessedPage {
        image: filtered.image,
        filter: filtered.filter,
    }
}

/// Прогоняет страницу через весь конвейер.
///
/// Порядок шагов важен и обратному перемешиванию не подлежит:
///
/// 1. **Обрезка по углам** — до всего остального, чтобы фон стола не влиял ни
///    на оценку наклона, ни на определение цвета бумаги.
/// 2. **Поворот на четверти** — перестановка пикселей без потерь; выполняется
///    до выравнивания, иначе оценка наклона искала бы строки в перевёрнутом
///    изображении.
/// 3. **Выпрямление изгиба** — дуга, по которой идут строки изогнутого листа.
///    До выравнивания: у изогнутого листа строки дугой, и оценка наклона по
///    горизонтальной проекции мечется между ними.
/// 4. **Выравнивание строк** — оставшийся мелкий угол.
/// 5. **Фильтр** — последним, уже по выпрямленному изображению: пороги
///    бинаризации, рассчитанные до поворота, после интерполяции поплыли бы.
pub fn process(page: &ScanPage, options: &ProcessOptions) -> AppResult<ProcessedPage> {
    let path = Path::new(&page.source);
    let source = geometry::open_photo_cached(path)?;

    // 1. Обрезка.
    let cropped = match page.quad {
        Some(quad) => geometry::perspective_correct(&source, quad, None)?,
        None => source.as_ref().clone(),
    };

    // 2. Поворот на прямые углы.
    let rotated = geometry::rotate_quarter(&cropped, page.rotation);

    // 3. Выпрямление изгиба.
    //
    // Именно здесь, а не после выравнивания строк: у изогнутого листа
    // строки идут дугой, и оценка наклона по горизонтальной проекции
    // мечется между ними. Сначала дуга straightened, потом ищется наклон.
    let unbent = if options.dewarp {
        // Сначала сеть: сильный изгиб она выпрямляет заметно лучше
        // классики. Модели нет, человек её запретил или страница
        // альбомная — тогда классический приём, по строкам текста.
        match ai_page::dewarp(&rotated) {
            Ok(image) => image,
            Err(_) => match dewarp::dewarp(&rotated) {
                Some((image, _)) => image,
                None => rotated,
            },
        }
    } else {
        rotated
    };

    // 4. Выравнивание строк.
    let straight = if page.deskew {
        geometry::deskew(&unbent, options.max_skew).0
    } else {
        unbent
    };

    // 5. Освещение и фильтр.
    Ok(finish(straight, page, options))
}

/// Настройки фильтра для конкретной страницы.
///
/// Фильтр — свойство **листа**, а не задания: в одной пачке спокойно уживаются
/// цветная обложка и чёрно-белый текст. Пороги же общие, их задают на весь
/// сеанс.
///
/// До этого `process` брал фильтр целиком из задания, а интерфейс его туда не
/// клал — и получалось худшее из возможного: предпросмотр считался с фильтром
/// страницы (его фронт передавал отдельно), а файл собирался с фильтром по
/// умолчанию. Человек выбирал «Чёрно-белый», видел его в ленте, а в документ
/// уходил оригинал — вдобавок упакованный одним битом на пиксель по грубому
/// порогу, потому что **это** решение принималось как раз по `page.filter`.
fn page_enhance(page: &ScanPage, options: &ProcessOptions) -> EnhanceOptions {
    EnhanceOptions {
        filter: page.filter,
        ..options.enhance
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PagePreview {
    pub id: String,
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub elapsed_ms: u64,
}

/// Готовит уменьшенное изображение для показа в интерфейсе.
///
/// Предпросмотр намеренно считается на уменьшенной копии: снимок с телефона —
/// это 12 мегапикселей, и гонять по ним k-средние при каждом движении ползунка
/// значит превратить интерфейс в слайд-шоу. Все фильтры устойчивы к масштабу:
/// на уменьшенной копии виден тот же результат, что получится в итоге.
pub fn preview(page: &ScanPage, options: &ProcessOptions, max_side: u32) -> AppResult<PagePreview> {
    let timer = Timer::start();
    let path = Path::new(&page.source);
    let source = geometry::open_photo_cached(path)?;

    let limit = max_side.clamp(200, 2400);
    let factor = limit as f32 / source.width().max(source.height()).max(1) as f32;

    // Углы заданы в координатах оригинала — их нужно пересчитать вместе с ним.
    let (small, quad) = if factor < 1.0 {
        let width = ((source.width() as f32 * factor).round() as u32).max(1);
        let height = ((source.height() as f32 * factor).round() as u32).max(1);
        (
            source.resize_exact(width, height, image::imageops::FilterType::Triangle),
            page.quad.map(|q| q.scaled(factor)),
        )
    } else {
        (source.as_ref().clone(), page.quad)
    };

    let scaled_page = ScanPage {
        id: page.id.clone(),
        source: page.source.clone(),
        quad,
        filter: page.filter,
        rotation: page.rotation,
        deskew: page.deskew,
    };

    let processed = process_in_memory(&small, &scaled_page, options)?.image;
    let (width, height) = (processed.width(), processed.height());

    let mut buffer: Vec<u8> = Vec::new();
    processed.write_to(
        &mut std::io::Cursor::new(&mut buffer),
        image::ImageFormat::Png,
    )?;

    Ok(PagePreview {
        id: page.id.clone(),
        data_url: format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&buffer)
        ),
        width,
        height,
        elapsed_ms: timer.ms(),
    })
}

/// Та же цепочка, но по уже загруженному изображению.
fn process_in_memory(
    source: &DynamicImage,
    page: &ScanPage,
    options: &ProcessOptions,
) -> AppResult<ProcessedPage> {
    let cropped = match page.quad {
        Some(quad) => geometry::perspective_correct(source, quad, None)?,
        None => source.clone(),
    };
    let rotated = geometry::rotate_quarter(&cropped, page.rotation);
    let unbent = if options.dewarp {
        match dewarp::dewarp(&rotated) {
            Some((image, _)) => image,
            None => rotated,
        }
    } else {
        rotated
    };
    let straight = if page.deskew {
        geometry::deskew(&unbent, options.max_skew).0
    } else {
        unbent
    };
    Ok(finish(straight, page, options))
}

/// Анализирует снимок: где границы листа и годится ли он для распознавания.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageAnalysis {
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub boundary: detect::BoundaryResult,
    pub quality: QualityReport,
    /// Уменьшенный оригинал для показа в редакторе границ.
    pub preview_data_url: String,
}

pub fn analyse(
    source_path: &Path,
    preview_side: u32,
    mode: detect::DetectMode,
) -> AppResult<PageAnalysis> {
    let source = geometry::open_photo_cached(source_path)?;
    let (full_width, full_height) = (source.width(), source.height());
    let (working, back) = working_copy_ref(&source);

    let detected = detect::detect(&working, mode);
    let boundary = detect::BoundaryResult {
        quad: detected.quad.scaled(back),
        ..detected
    };
    let quality = detect::assess_quality(&working);

    let limit = preview_side.clamp(200, 2400);
    let preview_image = if working.width().max(working.height()) > limit {
        let factor = limit as f32 / working.width().max(working.height()) as f32;
        working.resize(
            ((working.width() as f32 * factor) as u32).max(1),
            ((working.height() as f32 * factor) as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        working
    };

    let mut buffer: Vec<u8> = Vec::new();
    preview_image.write_to(
        &mut std::io::Cursor::new(&mut buffer),
        image::ImageFormat::Jpeg,
    )?;

    Ok(PageAnalysis {
        source: util::path_str(source_path),
        width: full_width,
        height: full_height,
        boundary,
        quality,
        preview_data_url: format!(
            "data:image/jpeg;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&buffer)
        ),
    })
}

/// Готовит увеличенную копию снимка — для точной расстановки углов.
///
/// Лупа и зум в редакторе границ работают по **этой** картинке, а не дёргают
/// ядро на каждое движение мыши. Причина уже известна по прошлым правкам:
/// тяжёлую операцию нельзя вешать на `pointermove` — очередь запросов растёт
/// быстрее, чем разгребается, и предпросмотр не появляется никогда. Одна
/// картинка на страницу, дальше всё делает браузер.
pub fn zoom_image(source_path: &Path, max_side: u32) -> AppResult<String> {
    let source = geometry::open_photo_cached(source_path)?;

    let limit = max_side.clamp(600, 3000);
    let longest = source.width().max(source.height());
    let image = if longest > limit {
        let factor = limit as f32 / longest as f32;
        source.resize(
            ((source.width() as f32 * factor) as u32).max(1),
            ((source.height() as f32 * factor) as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        source.as_ref().clone()
    };

    let mut buffer: Vec<u8> = Vec::new();
    // Качество ниже обычного: картинка нужна для наведения угла, а не для
    // разглядывания, зато вдвое легче по весу в памяти интерфейса.
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
        std::io::Cursor::new(&mut buffer),
        78,
    );
    encoder
        .encode_image(&image.to_rgb8())
        .map_err(|e| AppError::msg(format!("Не удалось подготовить увеличение: {e}")))?;

    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&buffer)
    ))
}

/// Кусок снимка с фильтром — для шторки «до / после» в редакторе границ.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilteredFrame {
    pub data_url: String,
    /// Где этот кусок лежит на снимке — в пикселях оригинала.
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

/// Снимок с фильтром в той геометрии, в какой его показывает редактор
/// границ: без обрезки и выпрямления, иначе шторка не легла бы на кадр.
///
/// Фильтр считается не по всему снимку, а по охватывающему прямоугольнику
/// рамки. Пороги «Цветного документа» и растяжение контраста берут
/// статистику со всего, что им дали, и стол вокруг листа сдвинул бы её:
/// в шторке лист выглядел бы не так, как в собранном документе. Остаток
/// стола в углах прямоугольника на это почти не влияет, а за его краем
/// шторка показывает оригинал.
pub fn filtered_frame(
    source_path: &Path,
    filter: ScanFilter,
    quad: Option<Quad>,
    max_side: u32,
    options: Option<ProcessOptions>,
) -> AppResult<FilteredFrame> {
    let source = geometry::open_photo_cached(source_path)?;
    let (full_w, full_h) = (source.width(), source.height());
    let (left, top, right, bottom) = match quad {
        Some(q) => {
            let xs = [q.top_left.x, q.top_right.x, q.bottom_right.x, q.bottom_left.x];
            let ys = [q.top_left.y, q.top_right.y, q.bottom_right.y, q.bottom_left.y];
            let clamp = |v: f32, max: u32| v.max(0.0).min(max as f32);
            (
                clamp(xs.iter().copied().fold(f32::INFINITY, f32::min), full_w).floor() as u32,
                clamp(ys.iter().copied().fold(f32::INFINITY, f32::min), full_h).floor() as u32,
                clamp(xs.iter().copied().fold(f32::NEG_INFINITY, f32::max), full_w).ceil() as u32,
                clamp(ys.iter().copied().fold(f32::NEG_INFINITY, f32::max), full_h).ceil() as u32,
            )
        }
        None => (0, 0, full_w, full_h),
    };
    if right <= left + 1 || bottom <= top + 1 {
        return Err(AppError::msg("Рамка листа вырождена — фильтру нечего показать"));
    }
    let (width, height) = (right - left, bottom - top);
    let piece = source.crop_imm(left, top, width, height);
    // Снимок остаётся в кэше: он понадобится при сборке страницы, и
    // декодировать его заново — это секунды на кадре.

    let limit = max_side.clamp(400, 2400);
    let longest = width.max(height);
    let piece = if longest > limit {
        let factor = limit as f32 / longest as f32;
        piece.resize_exact(
            ((width as f32 * factor).round() as u32).max(1),
            ((height as f32 * factor).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        piece
    };
    // Параметры фильтра — те же, что в предпросмотре: шторка «до / после»
    // обязана показывать ровно то, что уедет в документ.
    let illumination = options.as_ref().map(|o| o.illumination).unwrap_or(true);
    let enhance = EnhanceOptions {
        filter,
        ..options.unwrap_or_default().enhance
    };
    // Шторка обязана показывать ровно то, что уедет в документ, поэтому
    // выравнивание освещения здесь тоже применяется: иначе сравнение
    // «до / после» обещало бы не тот результат.
    let lit = if illumination {
        match enhance::normalize_illumination(&piece) {
            Some(image) => image,
            None => piece,
        }
    } else {
        piece
    };
    let filtered = enhance::apply(&lit, &enhance);

    let mut buffer: Vec<u8> = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::Cursor::new(&mut buffer), 85)
        .encode_image(&filtered.to_rgb8())
        .map_err(|e| AppError::msg(format!("Не удалось подготовить вид с фильтром: {e}")))?;
    Ok(FilteredFrame {
        data_url: format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(&buffer)),
        left,
        top,
        width,
        height,
    })
}

/// Копия снимка, на которой идёт анализ, и множитель обратного пересчёта
/// углов в координаты оригинала.
///
/// Уменьшаем **один раз** и дальше работаем только с копией.
///
/// Раньше полноразмерный снимок трогали трижды: поиск границ переводил его
/// в оттенки серого, оценка резкости делала то же самое заново, и ещё раз
/// кадр масштабировался под миниатюру. На снимке с телефона (12 Мп) это
/// складывалось в десяток секунд — пользователь видел бесконечный
/// индикатор и решал, что программа зависла.
///
/// Точность от этого не страдает: `detect_boundaries` внутри всё равно
/// сводит картинку к 800 пикселям по большей стороне, а оценка резкости —
/// к 600. Двухступенчатое уменьшение даже мягче одноступенчатого.
///
/// Открыта наружу ради замера на публичных наборах (`tests/boundary_corpus.rs`):
/// он обязан искать границы на той же копии, что и окно сканера. Уменьшение
/// меняет и края, и шум, и своя копия в тесте мерила бы не то, что работает.
pub fn working_copy(source: DynamicImage) -> (DynamicImage, f32) {
    working_copy_ref(&source)
}

/// То же, но снимок не забирает: распакованная копия остаётся в кэше.
pub fn working_copy_ref(source: &DynamicImage) -> (DynamicImage, f32) {
    let (full_width, full_height) = (source.width(), source.height());
    let longest = full_width.max(full_height);
    if longest <= WORKING_SIDE {
        return (source.clone(), 1.0);
    }
    let factor = WORKING_SIDE as f32 / longest as f32;
    let resized = source.resize(
        ((full_width as f32 * factor) as u32).max(1),
        ((full_height as f32 * factor) as u32).max(1),
        image::imageops::FilterType::Triangle,
    );
    // Коэффициент обратного пересчёта: углы обязаны вернуться в координаты
    // оригинала — именно в них потом идёт обработка.
    let back = full_width as f32 / resized.width().max(1) as f32;
    (resized, back)
}

/// По какой стороне уменьшать снимок перед анализом.
///
/// 1400 с запасом перекрывает и поиск границ (800), и оценку резкости (600), и
/// любую разумную миниатюру.
const WORKING_SIDE: u32 = 1400;

/// Притягивает угол, поставленный вручную, к ближайшему краю листа.
///
/// Радиус задаётся в координатах оригинала. По умолчанию берём сотую часть
/// большей стороны: на снимке 4000 пикселей это 40 — примерно тот промах,
/// который человек делает мышью, и заведомо меньше расстояния до соседнего
/// угла.
pub fn snap_corner(source_path: &Path, point: Point, radius: Option<u32>) -> AppResult<Point> {
    let source = geometry::open_photo_cached(source_path)?;
    let radius = radius.unwrap_or_else(|| (source.width().max(source.height()) / 100).max(16));
    Ok(detect::snap_corner(&source, point, radius).unwrap_or(point))
}

// ---------------------------------------------------------------------------
// Сборка документа
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOptions {
    #[serde(default)]
    pub process: ProcessOptions,
    /// Разрешение, в котором пиксели пересчитываются в размер листа.
    #[serde(default = "default_export_dpi")]
    pub dpi: u32,
    /// Качество JPEG для цветных и полутоновых страниц.
    #[serde(default = "default_export_quality")]
    pub jpeg_quality: u8,
    /// Формат листа в готовом документе.
    #[serde(default)]
    pub paper: Paper,
}

/// Формат листа готового документа.
///
/// «По снимку» — не то же самое, что «A4». Лист, отсканированный в 300 dpi,
/// даёт натуральную величину сам по себе, и приводить его к стандарту незачем;
/// а вот снимок с телефона стандартного размера не имеет вовсе, и печатать его
/// без приведения — значит получить лист произвольной величины.
///
/// Стороны в пунктах (1/72 дюйма) — в них измеряется `MediaBox`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Paper {
    /// Размер берётся из снимка и заявленного разрешения.
    Auto,
    A3,
    A4,
    A5,
    Letter,
    Legal,
}

impl Default for Paper {
    fn default() -> Self {
        Paper::Auto
    }
}

impl Paper {
    /// Стороны листа в книжной ориентации, пункты. `None` — размер по снимку.
    pub fn size(self) -> Option<(f32, f32)> {
        let mm = |w: f32, h: f32| Some((w * 72.0 / 25.4, h * 72.0 / 25.4));
        match self {
            Paper::Auto => None,
            Paper::A3 => mm(297.0, 420.0),
            Paper::A4 => mm(210.0, 297.0),
            Paper::A5 => mm(148.0, 210.0),
            Paper::Letter => mm(215.9, 279.4),
            Paper::Legal => mm(215.9, 355.6),
        }
    }
}

fn default_export_dpi() -> u32 {
    300
}
fn default_export_quality() -> u8 {
    82
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            process: ProcessOptions::default(),
            dpi: default_export_dpi(),
            jpeg_quality: default_export_quality(),
            paper: Paper::Auto,
        }
    }
}

/// Разрешение, принятое устройством при сканировании: путь файла → dpi.
///
/// Ключ — путь к файлу: в одной пачке могут смешаться листы со сканера и
/// снимки с телефона, а разрешение у них разное (у снимка его нет вовсе).
///
/// Заявленное в задании разрешение для этого не годится: драйвер может
/// молча взять своё (см. `docs/грабли.md`, «WIA: разрешение задаётся раньше
/// границ области»), и тогда лист в PDF получает неверный физический размер.
fn applied_dpi_by_file() -> &'static Mutex<HashMap<String, u32>> {
    static APPLIED: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    APPLIED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Предел на число записанных файлов: иначе память росла бы с каждой пачкой.
const APPLIED_DPI_LIMIT: usize = 8192;

/// Запоминает разрешение, принятое устройством, для файлов скана.
pub fn remember_applied_dpi(files: &[String], dpi: u32) {
    // Ноль — разрешения нет: запоминать нечего, иначе заявленное в задании
    // значение вытеснилось бы пустым.
    if dpi == 0 {
        return;
    }
    let Ok(mut map) = applied_dpi_by_file().lock() else {
        return;
    };
    if map.len() > APPLIED_DPI_LIMIT {
        // Старое забываем: столько листов набирается за месяцы работы, а
        // без предела память росла бы с каждой пачкой.
        map.clear();
    }
    for file in files {
        map.insert(file.clone(), dpi);
    }
}

/// Разрешение листа: принятое устройством, а если его нет — заявленное.
fn page_dpi(source: &str, requested: u32) -> f32 {
    let applied = applied_dpi_by_file()
        .lock()
        .ok()
        .and_then(|map| map.get(source).copied())
        .filter(|dpi| *dpi > 0);
    applied.unwrap_or(requested).clamp(72, 1200) as f32
}

/// Собирает обработанные страницы в один PDF.
///
/// Способ упаковки выбирается по содержимому страницы, а не задаётся одинаковым
/// для всех: чёрно-белые страницы идут одним битом на пиксель, остальные —
/// сжатым JPEG. На пачке из полусотни текстовых листов разница в размере
/// итогового файла получается кратной.
pub fn export_pdf(
    pages: &[ScanPage],
    options: &ExportOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    use lopdf::{dictionary, Document, Object};

    let timer = Timer::start();
    if pages.is_empty() {
        return Err(AppError::msg("Не добавлено ни одной страницы"));
    }

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids: Vec<Object> = Vec::with_capacity(pages.len());
    let mut notes: Vec<String> = Vec::new();

    for page in pages {
        let processed = match process(page, &options.process) {
            Ok(processed) => processed,
            Err(error) => {
                notes.push(format!("{}: пропущена ({error})", page.source));
                continue;
            }
        };

        // Режим упаковки — по фильтру, который реально применился. При
        // «Авто» это не то, что человек выбрал в списке, а то, что подошло
        // странице; упаковывать битовым то, что оказалось полутоном, нельзя.
        let bilevel = processed.filter == ScanFilter::BlackAndWhite;
        let embedded = if bilevel {
            imaging::embed_bilevel(&mut doc, &processed.image.to_luma8(), 127)?
        } else {
            imaging::embed_dynamic(&mut doc, &processed.image, Some(options.jpeg_quality))?
        };

        // Пиксели переводим в пункты через разрешение, которое в итоге
        // приняло устройство: заявленное в задании может отличаться (драйвер
        // берёт своё), и тогда лист вышел бы неверного физического размера.
        // Если разрешение неизвестно — берём заявленное.
        let dpi = page_dpi(&page.source, options.dpi);
        let natural_w = embedded.width as f32 * 72.0 / dpi;
        let natural_h = embedded.height as f32 * 72.0 / dpi;

        let (page_w, page_h, draw_w, draw_h, offset_x, offset_y) = match options.paper.size() {
            // Вписываем в лист выбранного формата, сохраняя пропорции.
            //
            // Ориентация берётся у самого снимка, а не у формата: альбомный
            // лист, приведённый к книжному A4, лёг бы на страницу узкой
            // полосой в четверть высоты, с полями в две трети.
            Some((short, long)) => {
                let (sheet_w, sheet_h) = if natural_w > natural_h {
                    (long, short)
                } else {
                    (short, long)
                };
                let fit = (sheet_w / natural_w).min(sheet_h / natural_h);
                let w = natural_w * fit;
                let h = natural_h * fit;
                (
                    sheet_w,
                    sheet_h,
                    w,
                    h,
                    (sheet_w - w) / 2.0,
                    (sheet_h - h) / 2.0,
                )
            }
            None => (natural_w, natural_h, natural_w, natural_h, 0.0, 0.0),
        };

        let content = lopdf::content::Content {
            operations: vec![
                lopdf::content::Operation::new("q", vec![]),
                lopdf::content::Operation::new(
                    "cm",
                    vec![
                        Object::Real(draw_w),
                        Object::Real(0.0),
                        Object::Real(0.0),
                        Object::Real(draw_h),
                        Object::Real(offset_x),
                        Object::Real(offset_y),
                    ],
                ),
                lopdf::content::Operation::new("Do", vec![Object::Name(b"MPS1".to_vec())]),
                lopdf::content::Operation::new("Q", vec![]),
            ],
        };
        let content_id = doc.add_object(lopdf::Stream::new(
            dictionary! {},
            content.encode().map_err(AppError::Pdf)?,
        ));

        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => Rect::new(0.0, 0.0, page_w, page_h).to_object(),
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {
                "XObject" => dictionary! { "MPS1" => Object::Reference(embedded.id) },
            },
        });
        kids.push(Object::Reference(page_id));
    }

    if kids.is_empty() {
        return Err(AppError::msg("Ни одну страницу не удалось обработать"));
    }

    let count = kids.len() as u32;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(count as i64),
            "Kids" => Object::Array(kids),
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    doc.trailer.set("Root", Object::Reference(catalog_id));

    pdfdoc::save(&mut doc, output)?;

    let mut outcome = OpOutcome::single(output, count, timer.ms());
    outcome.notes = notes;
    Ok(outcome)
}

/// Сохраняет обработанные страницы отдельными изображениями.
pub fn export_images(
    pages: &[ScanPage],
    options: &ExportOptions,
    output_dir: &Path,
    format: &str,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    std::fs::create_dir_all(output_dir)?;

    let extension = match format.trim().to_ascii_lowercase().as_str() {
        "png" => "png",
        "webp" => "webp",
        "tiff" | "tif" => "tif",
        _ => "jpg",
    };

    let width = pages.len().to_string().len();
    let mut outputs: Vec<PathBuf> = Vec::with_capacity(pages.len());
    let mut notes = Vec::new();

    for (index, page) in pages.iter().enumerate() {
        let processed = match process(page, &options.process) {
            Ok(processed) => processed.image,
            Err(error) => {
                notes.push(format!("Страница {}: пропущена ({error})", index + 1));
                continue;
            }
        };

        let path = util::unique_path(
            output_dir,
            &format!("скан_{:0width$}", index + 1, width = width),
            extension,
        );

        if extension == "jpg" {
            let rgb = processed.to_rgb8();
            // Файл появляется на месте целиком: неудавшийся скан не оставит
            // половину картинки, которую потом пришлось бы убирать руками.
            util::write_via_temp(&path, |temp| {
                let file = std::fs::File::create(temp)?;
                let mut writer = std::io::BufWriter::new(file);
                let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                    &mut writer,
                    options.jpeg_quality.clamp(1, 100),
                );
                encoder.encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )?;
                writer.flush()?;
                Ok(())
            })?;
        } else {
            util::write_via_temp(&path, |temp| {
                processed.save(temp)?;
                Ok(())
            })?;
        }
        outputs.push(path);
    }

    if outputs.is_empty() {
        return Err(AppError::msg("Ни одну страницу не удалось обработать"));
    }

    let mut outcome = OpOutcome::many(&outputs, outputs.len() as u32, timer.ms());
    outcome.notes = notes;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    /// Предпросмотр обязан **выпрямлять** перспективу, а не вырезать
    /// прямоугольник по крайним точкам.
    ///
    /// Разница видна в углах результата. Гомография «натягивает» кривой
    /// четырёхугольник на прямоугольник, поэтому лист заполняет кадр целиком и
    /// по углам остаётся бумага. Вырезание по описанной рамке оставило бы в
    /// каждом углу треугольник фона — и лист остался бы перекошенным.
    ///
    /// Проверяется именно путь предпросмотра (`preview` → `process_in_memory`),
    /// а не только сборка документа: жалоба была на миниатюру.
    #[test]
    fn the_preview_straightens_perspective_instead_of_cropping_a_box() {
        let dir = std::env::temp_dir().join("marinpdf-warp");
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        let path = dir.join("наклонный лист.png");

        // Тёмный стол, на нём — белый лист под углом.
        let (width, height) = (600u32, 800u32);
        let mut canvas = RgbImage::from_pixel(width, height, image::Rgb([28u8, 28, 30]));
        let quad = Quad {
            top_left: Point::new(150.0, 70.0),
            top_right: Point::new(505.0, 155.0),
            bottom_right: Point::new(430.0, 725.0),
            bottom_left: Point::new(85.0, 640.0),
        };

        // Заливка четырёхугольника: точка внутри, если она с одной стороны от
        // всех четырёх сторон обхода.
        let corners = [
            quad.top_left,
            quad.top_right,
            quad.bottom_right,
            quad.bottom_left,
        ];
        for y in 0..height {
            for x in 0..width {
                let point = (x as f32 + 0.5, y as f32 + 0.5);
                let inside = corners.iter().enumerate().all(|(index, from)| {
                    let to = corners[(index + 1) % 4];
                    let edge = (to.x - from.x, to.y - from.y);
                    let radius = (point.0 - from.x, point.1 - from.y);
                    edge.0 * radius.1 - edge.1 * radius.0 >= 0.0
                });
                if inside {
                    canvas.put_pixel(x, y, image::Rgb([242u8, 240, 235]));
                }
            }
        }
        DynamicImage::ImageRgb8(canvas)
            .save(&path)
            .expect("сохранить снимок");

        let page = ScanPage {
            id: "лист".into(),
            source: util::path_str(&path),
            quad: Some(quad),
            filter: ScanFilter::Original,
            rotation: 0,
            // Выравнивание строк выключаем намеренно: проверяем именно
            // перспективу, а на чистом листе строк нет и доворачивать нечего.
            deskew: false,
        };

        let preview = preview(&page, &ProcessOptions::default(), 400).expect("предпросмотр");
        let payload = preview
            .data_url
            .split_once(',')
            .expect("в data-URL есть запятая")
            .1;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .expect("разобрать base64");
        let result = image::load_from_memory(&bytes).expect("прочитать предпросмотр");

        let (w, h) = (result.width(), result.height());
        assert!(w > 8 && h > 8, "предпросмотр вышел вырожденным: {w}×{h}");

        // Отступаем от самого края: интерполяция по границе смешивает цвета.
        let inset = 3;
        let corners_of_result = [
            (inset, inset),
            (w - 1 - inset, inset),
            (w - 1 - inset, h - 1 - inset),
            (inset, h - 1 - inset),
        ];
        let luma = result.to_luma8();
        for (x, y) in corners_of_result {
            let value = luma.get_pixel(x, y).0[0];
            assert!(
                value > 200,
                "угол ({x}, {y}) тёмный ({value}): в кадр попал фон стола, \
                 то есть вместо выпрямления перспективы вырезан прямоугольник"
            );
        }

        let _ = std::fs::remove_file(&path);
    }

    fn write_test_image(dir: &Path, name: &str) -> PathBuf {
        let mut canvas = RgbImage::from_pixel(400, 560, image::Rgb([235u8, 232, 224]));
        for y in (60..500).step_by(24) {
            for x in 50..350 {
                for dy in 0..3 {
                    canvas.put_pixel(x, y + dy, image::Rgb([30u8, 30, 35]));
                }
            }
        }
        let path = dir.join(name);
        canvas.save(&path).unwrap();
        path
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("marinpdf-scan-tests")
            .join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn processing_runs_the_whole_chain() {
        let dir = scratch("process");
        let source = write_test_image(&dir, "page.png");

        let page = ScanPage {
            id: "1".into(),
            source: util::path_str(&source),
            quad: Some(Quad {
                top_left: super::super::geometry::Point::new(20.0, 30.0),
                top_right: super::super::geometry::Point::new(380.0, 25.0),
                bottom_right: super::super::geometry::Point::new(375.0, 530.0),
                bottom_left: super::super::geometry::Point::new(25.0, 535.0),
            }),
            filter: ScanFilter::BlackAndWhite,
            rotation: 0,
            deskew: true,
        };

        let result = process(&page, &ProcessOptions::default()).unwrap();
        assert!(result.image.width() > 100 && result.image.height() > 100);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_produces_a_readable_pdf() {
        let dir = scratch("export");
        let first = write_test_image(&dir, "a.png");
        let second = write_test_image(&dir, "b.png");

        let pages: Vec<ScanPage> = [first, second]
            .iter()
            .enumerate()
            .map(|(i, path)| ScanPage {
                id: i.to_string(),
                source: util::path_str(path),
                quad: None,
                filter: ScanFilter::BlackAndWhite,
                rotation: 0,
                deskew: false,
            })
            .collect();

        let output = dir.join("scan.pdf");
        let outcome = export_pdf(&pages, &ExportOptions::default(), &output).unwrap();
        assert_eq!(outcome.page_count, 2);

        // Перечитываем результат независимо от того, чем он создан.
        let doc = pdfdoc::load(&output, None).unwrap();
        assert_eq!(pdfdoc::page_count(&doc), 2);

        // Страница, отсканированная в 300 dpi, должна получить размер,
        // близкий к натуральному, а не 400×560 пунктов.
        let ids = pdfdoc::page_ids(&doc);
        let media = pdfdoc::media_box(&doc, ids[0]);
        assert!(
            (media.width() - 96.0).abs() < 2.0,
            "400 пикселей при 300 dpi — это 96 пунктов, получили {}",
            media.width()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Размер листа считается по разрешению, которое приняло устройство, а
    /// не по заявленному в задании: драйвер мог взять своё, и лист вышел бы
    /// неверного физического размера.
    #[test]
    fn page_size_follows_the_resolution_the_device_took() {
        let dir = scratch("applied-dpi");
        let source = write_test_image(&dir, "page.png");
        let source_path = util::path_str(&source);

        // Устройство отдало 400 пикселей при 600 dpi: это 48 пунктов, а не
        // 96, как при заявленных в задании 300.
        remember_applied_dpi(&[source_path.clone()], 600);

        let page = ScanPage {
            id: "1".into(),
            source: source_path,
            quad: None,
            filter: ScanFilter::Original,
            rotation: 0,
            deskew: false,
        };
        let options = ExportOptions {
            dpi: 300,
            ..ExportOptions::default()
        };
        let output = dir.join("scan.pdf");
        export_pdf(&[page], &options, &output).unwrap();

        let doc = pdfdoc::load(&output, None).unwrap();
        let ids = pdfdoc::page_ids(&doc);
        let media = pdfdoc::media_box(&doc, ids[0]);
        assert!(
            (media.width() - 48.0).abs() < 1.0,
            "400 пикселей при 600 dpi — это 48 пунктов, получили {}",
            media.width()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Снимок с телефона разрешения не имеет: для него берётся заявленное в
    /// задании.
    #[test]
    fn page_without_a_scan_falls_back_to_the_requested_resolution() {
        let dir = scratch("requested-dpi");
        let source = write_test_image(&dir, "page.png");

        let page = ScanPage {
            id: "1".into(),
            source: util::path_str(&source),
            quad: None,
            filter: ScanFilter::Original,
            rotation: 0,
            deskew: false,
        };
        let options = ExportOptions {
            dpi: 300,
            ..ExportOptions::default()
        };
        let output = dir.join("scan.pdf");
        export_pdf(&[page], &options, &output).unwrap();

        let doc = pdfdoc::load(&output, None).unwrap();
        let ids = pdfdoc::page_ids(&doc);
        let media = pdfdoc::media_box(&doc, ids[0]);
        assert!(
            (media.width() - 96.0).abs() < 1.0,
            "400 пикселей при 300 dpi — это 96 пунктов, получили {}",
            media.width()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bilevel_pages_are_much_smaller_than_colour() {
        let dir = scratch("size");
        let source = write_test_image(&dir, "page.png");

        let make = |filter: ScanFilter| ScanPage {
            id: "1".into(),
            source: util::path_str(&source),
            quad: None,
            filter,
            rotation: 0,
            deskew: false,
        };

        let bw_path = dir.join("bw.pdf");
        export_pdf(&[make(ScanFilter::BlackAndWhite)], &ExportOptions::default(), &bw_path).unwrap();

        let colour_path = dir.join("colour.pdf");
        export_pdf(&[make(ScanFilter::Original)], &ExportOptions::default(), &colour_path).unwrap();

        let bw = util::file_size(&bw_path);
        let colour = util::file_size(&colour_path);
        assert!(
            bw < colour,
            "штриховая страница должна быть легче цветной: {bw} против {colour}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn analysis_reports_boundary_and_quality() {
        let dir = scratch("analyse");
        let source = write_test_image(&dir, "page.png");

        // Строго без сети: этот тест про разбор снимка, а не про модель.
        // С «Умным» режимом он на машине со скачанной моделью проверял бы
        // одно, а на машине без неё — другое.
        let analysis = analyse(&source, 400, detect::DetectMode::BasicOnly).unwrap();
        assert_eq!(analysis.width, 400);
        assert_eq!(analysis.height, 560);
        assert!(analysis.preview_data_url.starts_with("data:image/jpeg;base64,"));
        // Границы либо найдены, либо честно помечены как не найденные.
        assert!(analysis.boundary.detected || analysis.boundary.note.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_is_smaller_than_the_original() {
        let dir = scratch("preview");
        let source = write_test_image(&dir, "page.png");

        let page = ScanPage {
            id: "1".into(),
            source: util::path_str(&source),
            quad: None,
            filter: ScanFilter::MagicColor,
            rotation: 0,
            deskew: false,
        };

        let preview = preview(&page, &ProcessOptions::default(), 200).unwrap();
        assert!(preview.width <= 200 && preview.height <= 200, "{preview:?}");
        assert!(preview.data_url.starts_with("data:image/png;base64,"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
