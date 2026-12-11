//! Поиск границ листа нейросетями.
//!
//! Второй движок поиска границ. Первый — математический ([`super::detect`]) —
//! быстр и на контрастном фоне точен, но у него есть предел, упирающийся не в
//! настройку весов, а в саму постановку задачи: белый документ на белом столе
//! не отличается от фона ни яркостью, ни краями. Искать там нечего, и никакой
//! порог Кэнни этого не изменит.
//!
//! ## Два контракта — два разных вопроса
//!
//! Модели здесь не взаимозаменяемы, и потому у каждой свой код:
//!
//! * **Регрессия углов** (`corner-regression`, DocCornerNet) отвечает «где
//!   четыре угла». Ответ грубый — вход 224 пикселя, — и
//!   [`super::detect::snap_corner`] доводит каждый угол до настоящего края.
//! * **Маска документа** (`document-mask`, U-2-Net tiny) отвечает «какие
//!   пиксели — лист». Рамку даёт контур маски; маска прощает перекрытый угол,
//!   которого регрессии не видно.
//!
//! Третий контракт — карта краёв вместо Кэнни — был, но убран: встроенной
//! модели у него не нашлось (кандидаты не прошли проверку лицензии), а код без
//! модели — это код, который ни разу не запускали.
//!
//! ## Общие ловушки контрактов
//!
//! Каждая из них не даёт отказа, и потому названа здесь явно.
//!
//! * **Имя входа берётся у сессии.** У DocCornerNet карточка утверждает
//!   `image`, в файле — `input`.
//! * **Логит не вероятность.** Без сигмоиды порог уверенности молча съезжает:
//!   логит 2,0 — это 0,88, а не 2,0. У карт (краёв и масок) то же самое: в
//!   одних экспортах сигмоида входит в граф, в других нет, и различить это
//!   можно только по диапазону значений на выходе.
//! * **Раскладка осей.** DocCornerNet экспортирована `tf2onnx` и ждёт NHWC;
//!   U-2-Net — из PyTorch и ждёт NCHW. Перепутанные оси дают не отказ, а
//!   ответ похуже, и винить будут модель.
//!
//! DocCornerNet **не квантовать**: авторы замерили, что INT8 замедляет её вдвое
//! — голова SimCC обрастает операциями упаковки, и они съедают весь выигрыш.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use image::{DynamicImage, GrayImage};
use ort::session::Session;
use ort::value::Tensor;

use super::geometry::{Point, Quad};
use crate::ai::catalog::{self, Capability, CatalogEntry};
use crate::ai::contract::{Contract, CornerContract, Layout, MaskContract, Role};
use crate::error::{AppError, AppResult};

/// Скачанные модели поиска границ — рекомендованные первыми.
pub fn installed_models() -> Vec<CatalogEntry> {
    catalog::installed(Capability::PageDetection, |_| true)
}

/// Скачана ли хоть одна модель поиска границ.
pub fn is_installed() -> bool {
    !installed_models().is_empty()
}

/// Отказ «модели нет» — в тех словах, которые понимает окно сканера.
pub fn missing() -> AppError {
    AppError::ToolMissing(
        "модель поиска границ. Загрузите её на экране «Модели и службы ИИ» — \
         DocCornerNet весит меньше двух мегабайт."
            .into(),
    )
}

/// Четыре угла и уверенность сети в том, что документ в кадре вообще есть.
#[derive(Debug, Clone, Copy)]
pub struct Corners {
    pub quad: Quad,
    pub confidence: f32,
}

// ---------------------------------------------------------------------------
// Сессии
// ---------------------------------------------------------------------------

/// Поднятые сессии живут до конца работы программы или до удаления модели.
///
/// Причина та же, что у перевода: поднятие сессии стоит заметно дороже одного
/// прогона, а сканируют обычно пачками. Ключ — идентификатор модели в
/// каталоге: моделей одного назначения теперь несколько.
fn cache() -> &'static Mutex<HashMap<String, Session>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Снимает модель с памяти — вызывается при её удалении.
///
/// Без этого удалённая модель продолжала бы работать из памяти до перезапуска,
/// и человек, нажавший «Убрать», видел бы, что ничего не изменилось.
pub fn unload(id: &str) {
    if let Ok(mut map) = cache().lock() {
        map.remove(id);
    }
}

/// Прогоняет модель под замком кэша, подняв её при первом обращении.
///
/// `check` сверяет контракт сразу после подъёма — до первого прогона, а не
/// после: указать человек может любой файл, а непохожая модель обязана
/// отлетать с объяснением, а не возвращать правдоподобные числа не о том.
fn with_session<T>(
    entry: &CatalogEntry,
    check: impl FnOnce(&Session) -> AppResult<()>,
    run: impl FnOnce(&mut Session) -> AppResult<T>,
) -> AppResult<T> {
    if !entry.is_installed() {
        return Err(missing());
    }
    let mut map = cache()
        .lock()
        .map_err(|_| AppError::msg("Движок поиска границ занят другим потоком"))?;
    if !map.contains_key(&entry.id) {
        let path = entry
            .file(Role::Model)
            .ok_or_else(|| AppError::msg(format!("{}: в записи каталога нет файла модели", entry.title)))?;
        let session = crate::ai::onnx::session(&path)?;
        check(&session)?;
        map.insert(entry.id.clone(), session);
    }
    let session = map.get_mut(&entry.id).expect("сессия только что поднята");
    run(session)
}

fn runtime(model: &str) -> impl Fn(ort::Error) -> AppError + '_ {
    move |error| AppError::msg(format!("{model}: сбой вычисления — {error}"))
}

// ---------------------------------------------------------------------------
// Подготовка картинки
// ---------------------------------------------------------------------------

/// Картинка в тензор заданного размера: растяжение, нормировка, раскладка.
///
/// Треугольный фильтр, а не Lanczos: у обучающих конвейеров этих моделей было
/// обычное билинейное уменьшение, и подсовывать сети более резкую картинку,
/// чем та, на которой она училась, — не улучшение, а расхождение с обучением.
pub(crate) fn tensor_of(
    image: &DynamicImage,
    width: u32,
    height: u32,
    layout: Layout,
    mean: [f32; 3],
    std: [f32; 3],
) -> (Vec<i64>, Vec<f32>) {
    let small = image
        .resize_exact(width, height, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let plane = (width * height) as usize;
    let mut out = vec![0f32; plane * 3];
    for (index, pixel) in small.pixels().enumerate() {
        for channel in 0..3 {
            let value = (pixel[channel] as f32 / 255.0 - mean[channel]) / std[channel];
            // Порядок записи и задаёт раскладку. NHWC — пиксель за пикселем,
            // внутри пикселя каналы; NCHW — три плоскости подряд.
            let at = match layout {
                Layout::Nhwc => index * 3 + channel,
                Layout::Nchw => channel * plane + index,
            };
            out[at] = value;
        }
    }
    let shape = match layout {
        Layout::Nhwc => vec![1, height as i64, width as i64, 3],
        Layout::Nchw => vec![1, 3, height as i64, width as i64],
    };
    (shape, out)
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Карта из выхода сети — в полутоновую картинку 0…255.
///
/// Логит от вероятности отличается диапазоном: хоть одно значение вне `[0, 1]`
/// — и перед нами логиты. Зашить догадку нельзя: сравнение с порогом отработает
/// при любом соглашении и вернёт правдоподобную карту — в одном случае пустую,
/// в другом залитую целиком.
fn map_to_gray(values: &[f32], width: u32, height: u32, stretch: bool) -> GrayImage {
    let logits = values.iter().any(|v| *v < -1e-3 || *v > 1.0 + 1e-3);
    let probabilities: Vec<f32> = if logits {
        values.iter().map(|v| sigmoid(*v)).collect()
    } else {
        values.to_vec()
    };
    // Растяжение на полный диапазон — приём rembg для масок U-2-Net: сеть
    // уверенно различает лист и фон, но абсолютная величина её ответа
    // гуляет от снимка к снимку.
    let (low, high) = if stretch {
        probabilities
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)))
    } else {
        (0.0, 1.0)
    };
    let span = (high - low).max(1e-6);
    GrayImage::from_fn(width, height, |x, y| {
        let v = probabilities[(y * width + x) as usize];
        image::Luma([(((v - low) / span).clamp(0.0, 1.0) * 255.0).round() as u8])
    })
}

/// Размеры карты из формы выхода: `[1,1,H,W]`, `[1,H,W]` или `[H,W]`.
fn map_dims(shape: &[i64], expected: usize) -> AppResult<(u32, u32)> {
    let dims: Vec<i64> = shape.iter().copied().filter(|d| *d != 1).collect();
    match dims.as_slice() {
        [h, w] if (*h * *w) as usize == expected => Ok((*w as u32, *h as u32)),
        // Квадратная карта со схлопнувшейся единицей — например, 1×320.
        [] | [_] => Err(AppError::msg(format!("Карта модели имеет форму {shape:?}"))),
        _ => Err(AppError::msg(format!(
            "Карта модели имеет форму {shape:?}, а ожидалась [1, 1, H, W]"
        ))),
    }
}

// ---------------------------------------------------------------------------
// Регрессия углов
// ---------------------------------------------------------------------------

/// Углы документа самой подходящей из скачанных моделей регрессии.
pub fn detect_corners(image: &DynamicImage) -> AppResult<Corners> {
    let entry = catalog::installed(Capability::PageDetection, |entry| {
        matches!(entry.contract, Contract::CornerRegression(_))
    })
    .into_iter()
    .next()
    .ok_or_else(missing)?;
    detect_corners_with(&entry, image)
}

/// Углы документа заданной моделью регрессии.
pub fn detect_corners_with(entry: &CatalogEntry, image: &DynamicImage) -> AppResult<Corners> {
    let Contract::CornerRegression(contract) = &entry.contract else {
        return Err(AppError::msg(format!("{}: это не регрессия углов", entry.title)));
    };
    let model = entry.title.as_str();
    let side = contract.side;

    with_session(
        entry,
        |session| check_corners(session, contract, model),
        |session| {
            let input = crate::ai::onnx::single_input(session, model)?.name;
            let (shape, pixels) =
                tensor_of(image, side, side, contract.layout, contract.mean, contract.std);
            let tensor = Tensor::from_array((shape, pixels)).map_err(runtime(model))?;
            let outputs = session
                .run(ort::inputs![input.as_str() => tensor])
                .map_err(runtime(model))?;

            let (_, coords) = outputs[contract.coords.as_str()]
                .try_extract_tensor::<f32>()
                .map_err(runtime(model))?;
            if coords.len() < 8 {
                return Err(AppError::msg(format!(
                    "{model}: модель вернула {} координат вместо восьми.",
                    coords.len()
                )));
            }
            let confidence = match contract.score.as_deref() {
                Some(name) => {
                    let (_, score) = outputs[name]
                        .try_extract_tensor::<f32>()
                        .map_err(runtime(model))?;
                    let raw = *score.first().unwrap_or(&0.0);
                    if contract.score_is_logit {
                        sigmoid(raw)
                    } else {
                        raw
                    }
                }
                // Модель без уверенности: считаем, что документ она видит, —
                // проверку правдоподобия рамки это всё равно не отменяет.
                None => 1.0,
            };

            // Координаты нормированы по размеру входа, а вход — это весь кадр,
            // растянутый до квадрата. Поэтому обратный пересчёт — простое
            // умножение на стороны оригинала: искажение пропорций при
            // растяжении и при обратном умножении сокращается само.
            let (width, height) = (image.width() as f32, image.height() as f32);
            let corner = |i: usize| Point::new(coords[i * 2] * width, coords[i * 2 + 1] * height);
            Ok(Corners {
                // Порядок выходов — TL, TR, BR, BL — совпадает с порядком
                // обхода `Quad`. Перепутанные углы дали бы вывернутое
                // наизнанку выпрямление, поэтому совпадение проверено.
                quad: Quad {
                    top_left: corner(0),
                    top_right: corner(1),
                    bottom_right: corner(2),
                    bottom_left: corner(3),
                },
                confidence,
            })
        },
    )
}

fn check_corners(session: &Session, contract: &CornerContract, model: &str) -> AppResult<()> {
    let side = contract.side as i64;
    let input = crate::ai::onnx::single_input(session, model)?;
    let expected = match contract.layout {
        Layout::Nhwc => [1, side, side, 3],
        Layout::Nchw => [1, 3, side, side],
    };
    crate::ai::onnx::expect_shape(&input, &expected, model)?;

    let coords = crate::ai::onnx::output(session, &contract.coords).ok_or_else(|| {
        AppError::msg(format!(
            "{model}: у модели нет выхода «{}». Похоже, это экспорт в режиме \
             `simcc_packed` — нужен обычный, с уже разобранными координатами.",
            contract.coords
        ))
    })?;
    crate::ai::onnx::expect_shape(&coords, &[1, 8], model)?;

    if let Some(name) = contract.score.as_deref() {
        let score = crate::ai::onnx::output(session, name)
            .ok_or_else(|| AppError::msg(format!("{model}: у модели нет выхода «{name}».")))?;
        crate::ai::onnx::expect_shape(&score, &[1, 1], model)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Маска документа
// ---------------------------------------------------------------------------

/// Маска листа: белое — документ. Размер — сторона входа модели.
pub fn document_mask(entry: &CatalogEntry, image: &DynamicImage) -> AppResult<GrayImage> {
    let Contract::DocumentMask(contract) = &entry.contract else {
        return Err(AppError::msg(format!("{}: это не маска документа", entry.title)));
    };
    let model = entry.title.as_str();
    let side = contract.side;

    let map = with_session(
        entry,
        |session| check_square_input(session, side, contract.layout, model),
        |session| run_map(session, image, side, side, contract, model),
    )?;
    let level = (contract.threshold.clamp(0.05, 0.95) * 255.0) as u8;
    Ok(imageproc::contrast::threshold(
        &map,
        level,
        imageproc::contrast::ThresholdType::Binary,
    ))
}

/// Общий прогон для карт: вход, выход, растяжение.
trait MapContract {
    fn layout(&self) -> Layout;
    fn mean(&self) -> [f32; 3];
    fn std(&self) -> [f32; 3];
    fn output(&self) -> Option<&str>;
    /// Брать первый выход, если имя не задано (иначе — последний).
    fn first_by_default(&self) -> bool;
    fn stretch(&self) -> bool;
}

impl MapContract for MaskContract {
    fn layout(&self) -> Layout {
        self.layout
    }
    fn mean(&self) -> [f32; 3] {
        self.mean
    }
    fn std(&self) -> [f32; 3] {
        self.std
    }
    fn output(&self) -> Option<&str> {
        self.output.as_deref()
    }
    fn first_by_default(&self) -> bool {
        true
    }
    fn stretch(&self) -> bool {
        true
    }
}

fn run_map(
    session: &mut Session,
    image: &DynamicImage,
    width: u32,
    height: u32,
    contract: &impl MapContract,
    model: &str,
) -> AppResult<GrayImage> {
    let input = crate::ai::onnx::single_input(session, model)?.name;
    let name = match contract.output() {
        Some(name) => name.to_string(),
        None => {
            let outputs = crate::ai::onnx::outputs(session);
            let pick = if contract.first_by_default() {
                outputs.first()
            } else {
                outputs.last()
            };
            pick.map(|port| port.name.clone())
                .ok_or_else(|| AppError::msg(format!("{model}: у модели нет выходов")))?
        }
    };
    let (shape, pixels) = tensor_of(image, width, height, contract.layout(), contract.mean(), contract.std());
    let tensor = Tensor::from_array((shape, pixels)).map_err(runtime(model))?;
    let outputs = session
        .run(ort::inputs![input.as_str() => tensor])
        .map_err(runtime(model))?;
    let (shape, values) = outputs[name.as_str()]
        .try_extract_tensor::<f32>()
        .map_err(runtime(model))?;
    let shape: Vec<i64> = shape.iter().copied().collect();
    let (w, h) = map_dims(&shape, values.len())?;
    Ok(map_to_gray(values, w, h, contract.stretch()))
}

fn check_square_input(session: &Session, side: u32, layout: Layout, model: &str) -> AppResult<()> {
    let input = crate::ai::onnx::single_input(session, model)?;
    let side = side as i64;
    let expected = match layout {
        Layout::Nhwc => [1, side, side, 3],
        Layout::Nchw => [1, 3, side, side],
    };
    crate::ai::onnx::expect_shape(&input, &expected, model)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::contract::{IMAGENET_MEAN, IMAGENET_STD};

    #[test]
    fn a_logit_turns_into_a_probability() {
        // Ноль — это ровно половина, и это тот случай, на котором ошибку
        // «забыли сигмоиду» видно сразу: без неё было бы 0,0.
        assert!((sigmoid(0.0) - 0.5).abs() < 1e-6);
        // А двойка — это 0,88, а не 2,0. Порог уверенности, сравнивающий
        // логит напрямую, отработал бы и был бы неверен.
        assert!((sigmoid(2.0) - 0.880_797).abs() < 1e-5);
        assert!(sigmoid(-4.0) < 0.02);
    }

    fn red() -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(32, 32, image::Rgb([255, 0, 0])))
    }

    #[test]
    fn nhwc_lays_the_pixels_out_channel_last() {
        // Красный кадр: в раскладке NHWC первые три числа — это каналы
        // одного пикселя, то есть «красный, зелёный, синий». В NCHW первыми
        // шли бы 224×224 красных подряд, и проверка ниже провалилась бы.
        let (shape, data) = tensor_of(&red(), 224, 224, Layout::Nhwc, IMAGENET_MEAN, IMAGENET_STD);
        assert_eq!(shape, vec![1, 224, 224, 3]);
        let r = (1.0 - IMAGENET_MEAN[0]) / IMAGENET_STD[0];
        let g = (0.0 - IMAGENET_MEAN[1]) / IMAGENET_STD[1];
        assert!((data[0] - r).abs() < 1e-4, "первый канал обязан быть красным");
        assert!((data[1] - g).abs() < 1e-4);
        // И у второго пикселя то же самое — значит идём по каналам, а не по
        // плоскостям.
        assert!((data[3] - r).abs() < 1e-4);
    }

    #[test]
    fn nchw_lays_the_pixels_out_in_planes() {
        let (shape, data) = tensor_of(&red(), 8, 8, Layout::Nchw, IMAGENET_MEAN, IMAGENET_STD);
        assert_eq!(shape, vec![1, 3, 8, 8]);
        let r = (1.0 - IMAGENET_MEAN[0]) / IMAGENET_STD[0];
        let g = (0.0 - IMAGENET_MEAN[1]) / IMAGENET_STD[1];
        // Первые 64 числа — красная плоскость, следующие 64 — зелёная.
        assert!(data[..64].iter().all(|v| (v - r).abs() < 1e-4));
        assert!(data[64..128].iter().all(|v| (v - g).abs() < 1e-4));
    }

    #[test]
    fn a_map_of_logits_is_recognised_by_its_range() {
        // Логиты −4 и +4: без сигмоиды порог 0,5 разрезал бы их по нулю
        // случайно верно, а −0,5 и +0,5 — уже нет. С сигмоидой оба случая
        // дают тёмное и светлое.
        let gray = map_to_gray(&[-4.0, 4.0, -0.5, 0.5], 2, 2, false);
        assert!(gray.get_pixel(0, 0).0[0] < 10);
        assert!(gray.get_pixel(1, 0).0[0] > 245);
        assert!(gray.get_pixel(0, 1).0[0] < 128);
        assert!(gray.get_pixel(1, 1).0[0] > 128);
    }

    #[test]
    fn a_mask_is_stretched_to_the_full_range() {
        // Сеть уверена в разнице, но не в абсолютной величине: 0,2 против 0,4.
        let gray = map_to_gray(&[0.2, 0.4, 0.2, 0.4], 2, 2, true);
        assert_eq!(gray.get_pixel(0, 0).0[0], 0);
        assert_eq!(gray.get_pixel(1, 0).0[0], 255);
    }

    #[test]
    fn map_dimensions_read_from_any_usual_shape() {
        assert_eq!(map_dims(&[1, 1, 20, 30], 600).unwrap(), (30, 20));
        assert_eq!(map_dims(&[1, 20, 30], 600).unwrap(), (30, 20));
        assert!(map_dims(&[1, 3, 20, 30], 1800).is_err());
    }
}
