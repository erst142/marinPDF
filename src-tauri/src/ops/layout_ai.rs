//! Разметка страницы нейросетью PP-DocLayout-S.
//!
//! Модель находит на картинке страницы области: абзацы, заголовки, подписи,
//! колонтитулы, таблицы и картинки. Редактор текста по этим областям решает,
//! какие строки сливать в один абзац, а какие оставить отдельными блоками.
//!
//! ## Почему это необязательно
//!
//! Геометрический разбор (`ops::layout`) работает без единого файла модели и
//! на большинстве страниц даёт правильный результат. Нейросеть нужна там, где
//! геометрия ошибается: два соседних абзаца одного кегля без красной строки,
//! подпись под рисунком, колонтитул, который от текста не отличить.
//!
//! Поэтому модель — дополнение, а не замена: нет файла, не поднялся движок,
//! не открылся документ движком PDFium, ответ не похож на детекции — всё это
//! значит «разметки нет», и вызывающий молча берёт геометрию. Ни одна из этих
//! причин не должна превращаться в ошибку на ровном месте: человек правит
//! текст, а не настраивает нейросеть.
//!
//! ## Какой файл нужен
//!
//! ONNX-экспорт PP-DocLayout-S (Apache-2.0, 4,8 МБ) с входом `image` и, если
//! он есть, `scale_factor`. Экспорт ждёт картинку 640×640, **вписанную** в
//! квадрат без растяжения (пустые поля по краям), приведённую к диапазону 0…1 и
//! нормированную по ImageNet, а отдаёт строки
//! `[class_id, score, x1, y1, x2, y2]` в пикселях входа. Сторона берётся из
//! формы входа самой модели, поэтому экспорт другого размера работает без
//! правки кода.
//!
//! Классы — 23 штуки, в порядке `inference.yml`:
//! 0 paragraph_title, 1 image, 2 text, 3 number, 4 abstract, 5 content,
//! 6 figure_title, 7 formula, 8 table, 9 table_title, 10 reference,
//! 11 doc_title, 12 footnote, 13 header, 14 algorithm, 15 footer, 16 seal,
//! 17 chart_title, 18 chart, 19 formula_number, 20 header_image,
//! 21 footer_image, 22 aside_text.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

use image::{imageops, DynamicImage};
use ort::session::Session;
use ort::value::Tensor;
use serde::Serialize;

use crate::ai::onnx;

/// Имя файла модели в папке моделей.
const MODEL_FILE: &str = "pp_doclayout_s.onnx";

/// Сторона входа, если модель её не объявила.
///
/// Шестьсот сорок — сторона, на которой обучен PP-DocLayout-S: страница
/// вписывается в квадрат целиком, поля остаются пустыми.
const DEFAULT_SIDE: u32 = 640;

/// Разрешение растеризации страницы. Ниже — мелкие подписи сливаются в кашу,
/// выше — растёт время без заметной пользы: модель всё равно впишет лист в
/// квадрат входа.
const RENDER_DPI: u32 = 110;

/// Порог уверенности: ниже него область не учитывается вовсе.
const SCORE_THRESHOLD: f32 = 0.45;

/// Порог пересечения рамок при подавлении дублей.
const NMS_IOU: f32 = 0.5;

/// Сколько страниц держим в кэше разметки.
const CACHE_PAGES: usize = 32;

/// Нормировка ImageNet: сначала пиксель делится на 255, потом вычитается
/// среднее и делится на отклонение.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Классы модели в порядке `inference.yml`.
pub const LABELS: [&str; 23] = [
    "paragraph_title",
    "image",
    "text",
    "number",
    "abstract",
    "content",
    "figure_title",
    "formula",
    "table",
    "table_title",
    "reference",
    "doc_title",
    "footnote",
    "header",
    "algorithm",
    "footer",
    "seal",
    "chart_title",
    "chart",
    "formula_number",
    "header_image",
    "footer_image",
    "aside_text",
];

/// Что область значит для редактора текста.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiKind {
    /// Обычный текст: абзац, список, аннотация, список литературы.
    Body,
    /// Заголовок любого уровня.
    Heading,
    /// Подпись к рисунку, таблице или графику.
    Caption,
    /// Колонтитул, номер страницы, сноска.
    Furniture,
    /// Таблица: строки внутри неё группирует геометрия.
    Table,
    /// Картинка, график, печать, формула: абзацев для правки не содержат.
    Picture,
}

impl AiKind {
    /// Класс модели → смысл для редактора.
    pub fn of_class(id: usize) -> AiKind {
        match id {
            // paragraph_title, doc_title
            0 | 11 => AiKind::Heading,
            // figure_title, table_title, chart_title
            6 | 9 | 17 => AiKind::Caption,
            // number, footnote, header, footer, formula_number
            3 | 12 | 13 | 15 | 19 => AiKind::Furniture,
            8 => AiKind::Table,
            // image, formula, seal, chart, header_image, footer_image
            1 | 7 | 16 | 18 | 20 | 21 => AiKind::Picture,
            // text, abstract, content, reference, algorithm, aside_text
            _ => AiKind::Body,
        }
    }

    /// Годится ли область для группировки строк в абзацы.
    ///
    /// Таблицы и картинки отдаются геометрии: у таблицы строки режутся по
    /// ячейкам, а в картинке абзацев нет вовсе.
    pub fn groups_lines(self) -> bool {
        matches!(self, AiKind::Body | AiKind::Heading | AiKind::Caption | AiKind::Furniture)
    }
}

/// Область страницы, найденная нейросетью.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiRegion {
    pub kind: AiKind,
    pub score: f32,
    /// Доли видимой страницы: x0, y0, x1, y1 от левого верхнего угла, Y вниз.
    pub rect: (f32, f32, f32, f32),
}

/// Состояние модели разметки — для окна настроек.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LayoutModelStatus {
    /// Файл модели на месте.
    pub available: bool,
    /// Где его ждут.
    pub path: String,
}

/// Где лежит модель: переменная окружения важнее папки моделей.
///
/// Дальше — папка, которую модель занимает в менеджере моделей: он её туда
/// скачивает, он же оттуда убирает. Прежнее место (прямо в папке моделей)
/// оставлено вторым, чтобы файл, положенный руками, продолжал работать.
pub fn model_path() -> PathBuf {
    if let Some(explicit) = std::env::var_os("MARINPDF_LAYOUT_MODEL") {
        let path = PathBuf::from(explicit);
        if !path.as_os_str().is_empty() {
            return path;
        }
    }
    let managed = crate::ai::catalog::entries(crate::ai::catalog::Capability::Layout)
        .into_iter()
        .find(|entry| entry.id == crate::ai::catalog::LAYOUT_MODEL_ID)
        .and_then(|entry| entry.file(crate::ai::contract::Role::Model));
    let legacy = crate::ai::storage::models_dir().join(MODEL_FILE);
    match managed {
        Some(path) if path.is_file() || !legacy.is_file() => path,
        _ => legacy,
    }
}

/// Состояние модели: файл на месте или нет.
pub fn status() -> LayoutModelStatus {
    let path = model_path();
    LayoutModelStatus {
        // При выключенном ИИ модель не используется, и показывать её «на
        // месте» нечестно: человек решил бы, что разметка работает.
        available: crate::ai::enabled() && path.is_file(),
        path: crate::util::path_str(&path),
    }
}

/// Поднятая модель вместе с путём, откуда её взяли.
struct Loaded {
    path: PathBuf,
    session: Option<Session>,
}

static LOADED: OnceLock<Mutex<Option<Loaded>>> = OnceLock::new();

/// Работа с сессией модели: поднимается один раз, а если файл появился позже
/// или его переставили — поднимается заново.
fn with_session<T>(run: impl FnOnce(&mut Session) -> Option<T>) -> Option<T> {
    // Мастер-выключатель ИИ: разметка страницы — работа нейросети, и при
    // выключенном ИИ она не запускается вовсе.
    if !crate::ai::enabled() {
        return None;
    }
    let path = model_path();
    if !path.is_file() {
        return None;
    }
    let cell = LOADED.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().ok()?;
    let stale = match guard.as_ref() {
        None => true,
        Some(loaded) => loaded.path != path || loaded.session.is_none(),
    };
    if stale {
        *guard = Some(Loaded {
            path: path.clone(),
            session: onnx::session(&path).ok(),
        });
    }
    run(guard.as_mut()?.session.as_mut()?)
}

/// Снимает модель с памяти: менеджер зовёт это, когда модель убирают, — иначе
/// удалённый файл продолжал бы работать до конца сеанса.
pub fn unload() {
    if let Some(cell) = LOADED.get() {
        if let Ok(mut guard) = cell.lock() {
            *guard = None;
        }
    }
    if let Some(cell) = CACHE.get() {
        if let Ok(mut guard) = cell.lock() {
            guard.clear();
        }
    }
}

/// Сторона входа: что объявила модель, или умолчание.
fn side_of(port: &onnx::Port) -> u32 {
    for value in port.shape.iter().rev().take(2) {
        if *value > 0 && *value <= 2048 {
            return *value as u32;
        }
    }
    DEFAULT_SIDE
}

/// Как страница легла в квадрат входа.
///
/// Лист вписывается в квадрат целиком, без растяжения: растянутая страница
/// искажает буквы, и рамки выходят из-под текста. Пустые поля — по краям,
/// и по ним потом снимается смещение.
#[derive(Debug, Clone, Copy)]
struct Fit {
    /// Во сколько раз страница увеличилась.
    scale: f32,
    /// Отступ слева и сверху, пиксели входа.
    pad_x: f32,
    pad_y: f32,
    /// Размеры исходной картинки, пиксели.
    width: f32,
    height: f32,
}

/// Перевод координат входа в доли исходной картинки.
///
/// Множители и смещения — по каждой оси свои: у вписывания в квадрат поля
/// добавляются к одной стороне, а не к обеим.
#[derive(Debug, Clone, Copy)]
struct ToFraction {
    scale: (f32, f32),
    origin: (f32, f32),
}

impl ToFraction {
    /// Доля координаты входа на исходной картинке.
    fn of(&self, x: f32, y: f32) -> (f32, f32) {
        (
            (x - self.origin.0) * self.scale.0,
            (y - self.origin.1) * self.scale.1,
        )
    }
}

/// Готовит вход модели: страница, вписанная в квадрат, NCHW, ImageNet.
///
/// Пропорции сохраняются: лист уменьшается до меньшей стороны квадрата и
/// кладётся в него целиком, поля остаются пустыми. Растяжение искажает буквы,
/// и рамки выходят из-под текста.
fn prepare(image: &DynamicImage, side: u32) -> Option<(Vec<i64>, Vec<f32>, Fit)> {
    let rgb = image.to_rgb8();
    let (width, height) = (rgb.width().max(1), rgb.height().max(1));
    let scale = (side as f32 / width as f32).min(side as f32 / height as f32);
    let new_width = ((width as f32 * scale).round() as u32).clamp(1, side);
    let new_height = ((height as f32 * scale).round() as u32).clamp(1, side);
    let resized = imageops::resize(&rgb, new_width, new_height, imageops::FilterType::Triangle);
    let pad_x = (side - new_width) / 2;
    let pad_y = (side - new_height) / 2;

    // Холст: поля — чёрные, содержимое — посередине.
    let row = side as usize * 3;
    let mut canvas = vec![0u8; row * side as usize];
    for line in 0..new_height as usize {
        let from = line * new_width as usize * 3;
        let to = (line + pad_y as usize) * row + pad_x as usize * 3;
        canvas[to..to + new_width as usize * 3]
            .copy_from_slice(&resized.as_raw()[from..from + new_width as usize * 3]);
    }

    let plane = (side as usize) * (side as usize);
    let mut data = vec![0.0f32; 3 * plane];
    for (index, pixel) in canvas.chunks_exact(3).enumerate() {
        for channel in 0..3 {
            let value = pixel[channel] as f32 / 255.0;
            data[channel * plane + index] = (value - MEAN[channel]) / STD[channel];
        }
    }
    let fit = Fit {
        scale,
        pad_x: pad_x as f32,
        pad_y: pad_y as f32,
        width: width as f32,
        height: height as f32,
    };
    Some((vec![1, 3, side as i64, side as i64], data, fit))
}

/// Прогоняет картинку через модель и отдаёт области страницы.
fn detect(session: &mut Session, image: &DynamicImage) -> Option<Vec<AiRegion>> {
    // Имена портов снимаем до запуска: результат держит сессию за собой, и
    // спрашивать её во второй раз было бы уже нельзя.
    let inputs = onnx::inputs(session);
    let produced = onnx::outputs(session);
    let image_port = inputs.iter().find(|port| port.shape.len() == 4)?;
    // Строки детекций ищем по форме, а не по имени: у разных экспортов выход
    // называется по-разному. Если модель оставила последнюю размерность
    // свободной, берём первый подходящий выход — форму проверит разбор.
    let detections = produced
        .iter()
        .find(|port| port.dtype.contains("Float") && port.shape.last() == Some(&6))
        .or_else(|| {
            produced
                .iter()
                .find(|port| port.dtype.contains("Float") && port.shape.len() >= 2)
        })?;
    let counter = produced.iter().find(|port| port.dtype.contains("Int"));
    let scale_port = inputs
        .iter()
        .find(|port| port.shape.len() == 2 && port.shape[1] == 2);

    let side = side_of(image_port);
    let (shape, data, fit) = prepare(image, side)?;
    let tensor = Tensor::from_array((shape, data)).ok()?;

    // `scale_factor` — коэффициент, на который экспорт умножает свои рамки.
    // Единица означает «ничего не пересчитывать»: координаты приходят в
    // пикселях входа, а перевод в доли страницы делаем мы — так вписывание
    // в квадрат считается верно при любом соглашении экспорта.
    let outputs = match scale_port {
        Some(port) => {
            let factor = Tensor::from_array((vec![1i64, 2], vec![1.0f32, 1.0])).ok()?;
            session
                .run(ort::inputs![
                    image_port.name.as_str() => tensor,
                    port.name.as_str() => factor
                ])
                .ok()?
        }
        None => session
            .run(ort::inputs![image_port.name.as_str() => tensor])
            .ok()?,
    };

    let (shape, values) = outputs[detections.name.as_str()].try_extract_tensor::<f32>().ok()?;
    let dims: Vec<i64> = shape.iter().copied().collect();
    if dims.last() != Some(&6) {
        return None;
    }
    let rows = values.len() / 6;
    // Экспорт дополняет тензор пустыми строками до фиксированной длины, а
    // сколько их на самом деле — говорит отдельным выходом.
    let valid = match counter {
        Some(port) => {
            let value = &outputs[port.name.as_str()];
            let from = value
                .try_extract_tensor::<i64>()
                .ok()
                .and_then(|(_, data)| data.first().copied());
            let from = from.or_else(|| {
                value
                    .try_extract_tensor::<i32>()
                    .ok()
                    .and_then(|(_, data)| data.first().copied())
                    .map(i64::from)
            });
            from.and_then(|n| usize::try_from(n).ok())
                .map_or(rows, |n| n.min(rows))
        }
        None => rows,
    };
    // Пиксели входа → доли исходной страницы: снимаем поля вписывания и
    // масштаб, в который страница вписана.
    let to_fraction = ToFraction {
        scale: (
            1.0 / (fit.scale * fit.width),
            1.0 / (fit.scale * fit.height),
        ),
        origin: (fit.pad_x, fit.pad_y),
    };
    decode(&values[..valid * 6], to_fraction)
}

/// Похоже ли значение на номер класса и на уверенность.
fn plausible(class: f32, score: f32) -> bool {
    class.is_finite()
        && score.is_finite()
        && (0.0..=1.0).contains(&score)
        && class >= 0.0
        && class < LABELS.len() as f32
        && (class - class.round()).abs() < 1e-3
}

/// Строки детекций → области страницы.
///
/// Порядок столбцов сверяется, а не предполагается: у опубликованного экспорта
/// это `[class_id, score, x1, y1, x2, y2]`, у других встречается
/// `[x1, y1, x2, y2, score, class_id]`. Берём тот, под который подходят все
/// строки; не подошёл ни один — разметки нет.
fn decode(values: &[f32], to_fraction: ToFraction) -> Option<Vec<AiRegion>> {
    let rows: Vec<&[f32]> = values.chunks_exact(6).collect();
    let (class_at, score_at, box_at) = if rows.iter().all(|row| plausible(row[0], row[1])) {
        (0, 1, 2)
    } else if rows.iter().all(|row| plausible(row[5], row[4])) {
        (5, 4, 0)
    } else {
        return None;
    };

    let mut found: Vec<AiRegion> = Vec::with_capacity(rows.len());
    for row in rows {
        let score = row[score_at];
        if score < SCORE_THRESHOLD {
            continue;
        }
        let (x0, y0) = to_fraction.of(row[box_at], row[box_at + 1]);
        let (x1, y1) = to_fraction.of(row[box_at + 2], row[box_at + 3]);
        if !(x1 > x0 && y1 > y0) {
            continue;
        }
        found.push(AiRegion {
            kind: AiKind::of_class(row[class_at].round() as usize),
            score,
            rect: (
                x0.clamp(0.0, 1.0),
                y0.clamp(0.0, 1.0),
                x1.clamp(0.0, 1.0),
                y1.clamp(0.0, 1.0),
            ),
        });
    }
    Some(suppress_duplicates(found))
}

/// Подавление дублей: из рамок одного смысла, пересекающихся сильнее порога,
/// остаётся самая уверенная.
fn suppress_duplicates(mut found: Vec<AiRegion>) -> Vec<AiRegion> {
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    let mut kept: Vec<AiRegion> = Vec::with_capacity(found.len());
    for region in found {
        let clash = kept
            .iter()
            .any(|other| other.kind == region.kind && overlap_ratio(other.rect, region.rect) > NMS_IOU);
        if !clash {
            kept.push(region);
        }
    }
    kept
}

/// Доля пересечения двух рамок от их объединения.
fn overlap_ratio(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> f32 {
    let width = (a.2.min(b.2) - a.0.max(b.0)).max(0.0);
    let height = (a.3.min(b.3) - a.1.max(b.1)).max(0.0);
    let shared = width * height;
    let area = |r: (f32, f32, f32, f32)| (r.2 - r.0).max(0.0) * (r.3 - r.1).max(0.0);
    let union = area(a) + area(b) - shared;
    if union <= 0.0 {
        0.0
    } else {
        shared / union
    }
}

/// Ключ кэша: файл и страница. Размер и время изменения страхуют от того, что
/// файл успели перезаписать под тем же именем.
#[derive(Debug, Clone, PartialEq)]
struct CacheKey {
    path: PathBuf,
    len: u64,
    modified: u64,
    page: u32,
}

static CACHE: OnceLock<Mutex<Vec<(CacheKey, Vec<AiRegion>)>>> = OnceLock::new();

fn cache_cell() -> &'static Mutex<Vec<(CacheKey, Vec<AiRegion>)>> {
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn cache_get(key: &CacheKey) -> Option<Vec<AiRegion>> {
    let mut guard = cache_cell().lock().ok()?;
    let at = guard.iter().position(|(known, _)| known == key)?;
    let entry = guard.remove(at);
    let regions = entry.1.clone();
    // Недавно спрошенное — в конец: вытесняется с начала.
    guard.push(entry);
    Some(regions)
}

fn cache_put(key: CacheKey, regions: Vec<AiRegion>) {
    let Ok(mut guard) = cache_cell().lock() else {
        return;
    };
    guard.retain(|(known, _)| *known != key);
    guard.push((key, regions));
    while guard.len() > CACHE_PAGES {
        guard.remove(0);
    }
}

/// Области страницы по мнению нейросети.
///
/// `None` — разметки нет, и вызывающий берёт геометрию. Так будет и без файла
/// модели, и без PDFium, и на любом сбое: молча, потому что человеку править
/// текст, а не разбираться с нейросетью.
pub fn regions_of_page(path: &Path, password: Option<&str>, page: u32) -> Option<Vec<AiRegion>> {
    if page == 0 || !model_path().is_file() {
        return None;
    }
    let metadata = std::fs::metadata(path).ok()?;
    let key = CacheKey {
        path: path.to_path_buf(),
        len: metadata.len(),
        // Наносекунды, а не секунды: файл, перезаписанный в ту же секунду,
        // — это другой документ, и по секундам кэш отдал бы старый разбор.
        modified: metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos() as u64),
        page,
    };
    if let Some(hit) = cache_get(&key) {
        return Some(hit);
    }
    let regions = detect_page(path, password, page)?;
    cache_put(key, regions.clone());
    Some(regions)
}

/// Растеризует страницу движком и прогоняет её через модель.
fn detect_page(path: &Path, password: Option<&str>, page: u32) -> Option<Vec<AiRegion>> {
    let document = crate::pdfium_engine::open(path, password).ok()?;
    let pages = document.pages();
    if page == 0 || page > pages.len() as u32 {
        return None;
    }
    let sheet = pages.get((page - 1) as i32).ok()?;
    let image = crate::ops::info::render_page_image(&sheet, RENDER_DPI).ok()?;
    with_session(|session| detect(session, &image))
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Перевод координат входа в доли страницы без полей: лист ровно вписан
    /// в квадрат.
    fn plain() -> ToFraction {
        ToFraction {
            scale: (0.01, 0.005),
            origin: (0.0, 0.0),
        }
    }

    #[test]
    fn classes_mean_what_the_editor_needs() {
        assert_eq!(LABELS.len(), 23);
        assert_eq!(AiKind::of_class(2), AiKind::Body);
        assert_eq!(AiKind::of_class(11), AiKind::Heading);
        assert_eq!(AiKind::of_class(6), AiKind::Caption);
        assert_eq!(AiKind::of_class(13), AiKind::Furniture);
        assert_eq!(AiKind::of_class(8), AiKind::Table);
        assert_eq!(AiKind::of_class(1), AiKind::Picture);
        assert!(AiKind::Body.groups_lines());
        assert!(AiKind::Furniture.groups_lines());
        assert!(!AiKind::Table.groups_lines());
        assert!(!AiKind::Picture.groups_lines());
    }

    #[test]
    fn the_declared_side_wins_over_the_default() {
        let fixed = onnx::Port {
            name: "image".into(),
            shape: vec![1, 3, 640, 640],
            dtype: "Float32".into(),
        };
        assert_eq!(side_of(&fixed), 640);
        let free = onnx::Port {
            name: "image".into(),
            shape: vec![-1, 3, -1, -1],
            dtype: "Float32".into(),
        };
        assert_eq!(side_of(&free), DEFAULT_SIDE);
    }

    #[test]
    fn a_uniform_picture_keeps_its_colour_after_normalisation() {
        let buffer = image::RgbImage::from_pixel(2, 2, image::Rgb([10u8, 20, 30]));
        let image = DynamicImage::ImageRgb8(buffer);
        let (shape, data, _fit) = prepare(&image, 2).expect("подготовка");
        assert_eq!(shape, vec![1, 3, 2, 2]);
        assert_eq!(data.len(), 12);
        let expected = |channel: usize, value: u8| (value as f32 / 255.0 - MEAN[channel]) / STD[channel];
        assert!((data[0] - expected(0, 10)).abs() < 1e-5);
        assert!((data[4] - expected(1, 20)).abs() < 1e-5);
        assert!((data[8] - expected(2, 30)).abs() < 1e-5);
    }

    #[test]
    fn a_documented_row_becomes_a_region() {
        // [class_id, score, x1, y1, x2, y2]
        let rows = [2.0f32, 0.9, 10.0, 20.0, 90.0, 180.0];
        let found = decode(&rows, plain()).expect("разбор");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, AiKind::Body);
        assert!((found[0].rect.0 - 0.1).abs() < 1e-6);
        assert!((found[0].rect.1 - 0.1).abs() < 1e-6);
        assert!((found[0].rect.2 - 0.9).abs() < 1e-6);
        assert!((found[0].rect.3 - 0.9).abs() < 1e-6);
    }

    #[test]
    fn a_swapped_row_is_recognised_too() {
        // [x1, y1, x2, y2, score, class_id]
        let rows = [10.0f32, 20.0, 90.0, 180.0, 0.9, 8.0];
        let found = decode(&rows, plain()).expect("разбор");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, AiKind::Table);
    }

    #[test]
    fn a_row_that_is_neither_order_gives_no_layout() {
        let rows = [10.0f32, 20.0, 90.0, 180.0, 700.0, 3.0];
        assert!(decode(&rows, plain()).is_none());
    }

    #[test]
    fn a_weak_detection_is_dropped() {
        let rows = [2.0f32, 0.2, 10.0, 20.0, 90.0, 180.0];
        assert!(decode(&rows, plain()).expect("разбор").is_empty());
    }

    #[test]
    fn duplicates_of_one_kind_leave_the_confident_one() {
        let rows = [
            2.0f32, 0.9, 10.0, 20.0, 90.0, 180.0, //
            2.0, 0.7, 12.0, 22.0, 92.0, 182.0, //
        ];
        let found = decode(&rows, plain()).expect("разбор");
        assert_eq!(found.len(), 1);
        assert!((found[0].score - 0.9).abs() < 1e-6);
    }

    #[test]
    fn the_catalog_hands_over_the_file_the_engine_reads() {
        use crate::ai::catalog::{Capability, LAYOUT_MODEL_ID};
        use crate::ai::contract::Role;

        let entry = crate::ai::catalog::entries(Capability::Layout)
            .into_iter()
            .find(|entry| entry.id == LAYOUT_MODEL_ID)
            .expect("модель разметки обязана быть в каталоге");
        let model = entry.file(Role::Model).expect("файл весов");
        assert_eq!(
            model.file_name().and_then(|name| name.to_str()),
            Some(MODEL_FILE),
            "каталог и движок должны называть один файл"
        );
        assert!(model.starts_with(crate::ai::storage::models_dir()));
    }

    #[test]
    fn a_page_that_cannot_be_read_has_no_layout() {
        assert!(regions_of_page(Path::new("нет-такого-файла.pdf"), None, 1).is_none());
    }

    /// Лист вписывается в квадрат целиком: пропорции сохранены, поля пустые.
    #[test]
    fn the_page_keeps_its_proportions_in_the_square() {
        // Полоса 200×100 в квадрате 640: по широкой стороне, поля сверху и снизу.
        let buffer = image::RgbImage::from_pixel(200, 100, image::Rgb([255u8, 255, 255]));
        let image = DynamicImage::ImageRgb8(buffer);
        let (shape, _data, fit) = prepare(&image, 640).expect("подготовка");
        assert_eq!(shape, vec![1, 3, 640, 640]);
        assert!((fit.scale - 3.2).abs() < 1e-4, "масштаб: {}", fit.scale);
        assert!(fit.pad_x.abs() < 1e-4, "слева поля нет: страница начинается с края");
        assert!((fit.pad_y - 160.0).abs() < 1e-4, "поля сверху и снизу поровну");
        assert!((fit.width - 200.0).abs() < 1e-4);
        assert!((fit.height - 100.0).abs() < 1e-4);
    }

    /// Координата входа переводится в долю страницы: поля снимаются.
    #[test]
    fn a_box_in_the_input_becomes_a_share_of_the_page() {
        let buffer = image::RgbImage::from_pixel(200, 100, image::Rgb([255u8, 255, 255]));
        let image = DynamicImage::ImageRgb8(buffer);
        let (_, _, fit) = prepare(&image, 640).expect("подготовка");
        let to_fraction = ToFraction {
            scale: (
                1.0 / (fit.scale * fit.width),
                1.0 / (fit.scale * fit.height),
            ),
            origin: (fit.pad_x, fit.pad_y),
        };
        // Верхний левый угол страницы в квадрате: слева 0, сверху 160 пикселей поля.
        let (x, y) = to_fraction.of(0.0, 160.0);
        assert!((x - 0.0).abs() < 1e-6);
        assert!((y - 0.0).abs() < 1e-6);
        // Нижний правый угол страницы: содержимое 640×320, поля сверху 160.
        let (x, y) = to_fraction.of(640.0, 480.0);
        assert!((x - 1.0).abs() < 1e-6, "x: {x}");
        assert!((y - 1.0).abs() < 1e-6, "y: {y}");
    }

    /// Квадратный лист поля не получает вовсе.
    #[test]
    fn a_square_page_has_no_margins() {
        let buffer = image::RgbImage::from_pixel(500, 500, image::Rgb([10u8, 20, 30]));
        let image = DynamicImage::ImageRgb8(buffer);
        let (_, _, fit) = prepare(&image, 640).expect("подготовка");
        assert!(fit.pad_x.abs() < 1e-4);
        assert!(fit.pad_y.abs() < 1e-4);
        assert!((fit.scale - 1.28).abs() < 1e-4);
    }

    /// Без файла модели разметки нет — и это не ошибка.
    #[test]
    fn a_missing_model_gives_no_layout_and_no_error() {
        let path = std::env::temp_dir().join("marinpdf-layout-ai-missing.pdf");
        assert!(regions_of_page(&path, None, 1).is_none());
    }
}
