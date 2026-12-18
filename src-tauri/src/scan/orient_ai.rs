//! Ориентация листа нейросетью.
//!
//! ## Что модель добавляет к геометрии
//!
//! Геометрия ([`super::orient`]) различает портрет и альбом по профилю строк
//! и догадывается о повороте на пол-оборота, спрашивая системное распознавание.
//! Два места у неё слабые:
//!
//! * пустой лист — профилю нечего сказать, поворот остаётся неопределённым;
//! * лист вверх ногами — профиль у него такой же, как у прямого, и отличить
//!   можно только распознаванием, а распознавания в системе может не быть.
//!
//! Классификатор PP-LCNet_x1_0_doc_ori смотрит на картинку целиком и отвечает
//! одним из четырёх углов. Заявленная точность — 99 %: для листа с текстом это
//! заметно надёжнее профиля строк.
//!
//! ## Что значит ответ
//!
//! Модель отвечает не «на сколько повернуть», а «на сколько уже повёрнут»:
//! официальный пример PaddleOCR — страница, перевёрнутая на 180 градусов, —
//! получает метку «180». Значит, чтобы поставить лист ровно, поворот
//! применяется противоположный: `четверти = (360 − угол) mod 4`.
//!
//! ## Когда модель молчит
//!
//! Модель — дополнение, а не основа. Её нет, человек выключил нейросети, она
//! сомневается или не совпала с контрактом — всё это значит одно: поворот
//! определяет геометрия, как и раньше. Отказа здесь быть не должно никогда:
//! человек не просил про нейросеть и не должен из-за неё терять автоповорот.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use image::{DynamicImage, imageops::FilterType};
use ort::session::Session;
use ort::value::Tensor;

use crate::ai::catalog::{self, Capability, CatalogEntry};
use crate::ai::contract::{Contract, OrientationContract, OrientationFit, Role};

/// Уверенность, ниже которой ответ модели не принимается.
///
/// Порог невысокий: модель уверена в своей правоте, но на листе без текста
/// (пустая страница, бланк) она всё равно что-то ответит. Ответ «повернуть на
/// 90°» на пустом листе хуже, чем честное «не знаю» и работа по геометрии.
const CONFIDENCE: f32 = 0.55;

/// Нормировка ImageNet — с ней обучен классификатор.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Скачанные модели определения ориентации листа.
pub fn installed_models() -> Vec<CatalogEntry> {
    catalog::installed(Capability::Orientation, |entry| {
        matches!(entry.contract, Contract::PageOrientation(_))
    })
}

/// Есть ли чем определять ориентацию.
pub fn is_installed() -> bool {
    !installed_models().is_empty()
}

/// Поднятые сессии живут до конца работы программы или до удаления модели.
fn cache() -> &'static Mutex<HashMap<String, Session>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Снимает модель с памяти — вызывается при её удалении.
pub fn unload(id: &str) {
    if let Ok(mut map) = cache().lock() {
        map.remove(id);
    }
}

/// На сколько четвертей оборота повернуть лист, чтобы он встал ровно.
///
/// `None` — модель не дала ответа: файла нет, нейросети выключены, уверенности
/// мало или модель не совпала с контрактом. Вызывающий тогда решает сам — обычно
/// по геометрии, как и раньше.
pub fn detect(image: &DynamicImage) -> Option<i32> {
    if !crate::ai::enabled() {
        return None;
    }
    let entry = installed_models().into_iter().next()?;
    let Contract::PageOrientation(contract) = &entry.contract else {
        return None;
    };
    let model = entry.title.as_str();
    let path = entry.file(Role::Model)?;

    let mut map = cache().lock().ok()?;
    if !map.contains_key(&entry.id) {
        let session = crate::ai::onnx::session(&path).ok()?;
        map.insert(entry.id.clone(), session);
    }
    let session = map.get_mut(&entry.id)?;

    let input = crate::ai::onnx::single_input(session, model).ok()?;
    let (shape, data) = prepare(image, contract);
    let tensor = Tensor::from_array((shape, data)).ok()?;
    let outputs = session.run(ort::inputs![input.name.as_str() => tensor]).ok()?;
    let (output_shape, values) = outputs[0].try_extract_tensor::<f32>().ok()?;

    let classes = *output_shape.last()? as usize;
    // Число классов и углов в контракте должны совпадать: иначе модель
    // отвечает не тем углам, что мы записали, и поворот получится чужой.
    if classes != contract.angles.len() || values.is_empty() {
        return None;
    }
    let probabilities = softmax(values);
    let (index, confidence) = argmax(&probabilities);
    if confidence < CONFIDENCE {
        return None;
    }
    let angle = contract.angles[index];
    Some(((360 - angle) % 360) as i32 / 90)
}

/// Готовит вход: вписывает картинку и раскладывает в NCHW.
fn prepare(image: &DynamicImage, contract: &OrientationContract) -> (Vec<i64>, Vec<f32>) {
    let height = contract.height.max(1);
    let width = contract.width.max(1);
    let small = match contract.fit {
        // Короткая сторона — 256, из неё вырезается середина 224×224.
        OrientationFit::Crop => {
            let (source_width, source_height) = (image.width().max(1), image.height().max(1));
            let short = contract.short_side.max(1) as f32;
            let scale = short / source_width.min(source_height) as f32;
            let scaled_width = ((source_width as f32 * scale).round() as u32).max(width);
            let scaled_height = ((source_height as f32 * scale).round() as u32).max(height);
            let resized = image
                .resize_exact(scaled_width, scaled_height, FilterType::Triangle)
                .to_rgb8();
            let left = (scaled_width.saturating_sub(width)) / 2;
            let top = (scaled_height.saturating_sub(height)) / 2;
            image::imageops::crop_imm(&resized, left, top, width, height).to_image()
        }
        // Растянуть на весь вход: так ждёт классификатор строки.
        OrientationFit::Stretch => image
            .resize_exact(width, height, FilterType::Triangle)
            .to_rgb8(),
    };

    let plane = (width * height) as usize;
    let mut data = vec![0f32; plane * 3];
    for (index, pixel) in small.pixels().enumerate() {
        for channel in 0..3 {
            let value = (pixel[channel] as f32 / 255.0 - MEAN[channel]) / STD[channel];
            data[channel * plane + index] = value;
        }
    }
    (vec![1, 3, height as i64, width as i64], data)
}

/// Приводит выход к вероятностям.
///
/// Модель уже отдаёт softmax, но полагаться на это нельзя: сменится экспорт —
/// и значения станут логитами, а порог уверенности молча съедет. Поэтому
/// готовые вероятности оставляем как есть, а всё остальное разворачиваем.
fn softmax(values: &[f32]) -> Vec<f32> {
    let plausible = values.iter().all(|value| *value >= 0.0 && *value <= 1.0);
    let sum: f32 = values.iter().sum();
    if plausible && (sum - 1.0).abs() < 0.05 {
        return values.to_vec();
    }
    let max = values.iter().copied().fold(f32::MIN, f32::max);
    let exps: Vec<f32> = values.iter().map(|value| (value - max).exp()).collect();
    let total: f32 = exps.iter().sum();
    if total <= 0.0 {
        return values.to_vec();
    }
    exps.into_iter().map(|value| value / total).collect()
}

/// Класс с наибольшей вероятностью и сама вероятность.
fn argmax(probabilities: &[f32]) -> (usize, f32) {
    let mut best = 0;
    let mut value = f32::MIN;
    for (index, probability) in probabilities.iter().enumerate() {
        if *probability > value {
            value = *probability;
            best = index;
        }
    }
    (best, value.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// Лист, похожий на страницу: заголовок, строки разной длины и номер
    /// страницы внизу справа.
    ///
    /// Отличия обязательны: лист из одинаковых полос симметричен относительно
    /// поворота на пол-оборота, и модель не смогла бы отличить прямой лист от
    /// перевёрнутого — а отличать должна. Настоящая страница отличается
    /// заголовком и номером, вот и заготовка повторяет их.
    fn page(width: u32, height: u32) -> DynamicImage {
        let mut canvas = RgbImage::from_pixel(width, height, Rgb([250u8, 250, 250]));
        let ink = Rgb([20u8, 20, 20]);
        let fill = |canvas: &mut RgbImage, x0: u32, y0: u32, x1: u32, y1: u32| {
            for row in y0..y1.min(height) {
                for x in x0..x1.min(width) {
                    canvas.put_pixel(x, row, ink);
                }
            }
        };
        // Заголовок — широкая полоса сверху.
        fill(
            &mut canvas,
            width / 10,
            height / 20,
            width / 2,
            height / 20 + height / 25,
        );
        // Строки тела — разной длины.
        let mut y = height / 5;
        let mut index = 0u32;
        while y < height - height / 8 {
            let length = width / 2 + (index % 3) * width / 12;
            fill(
                &mut canvas,
                width / 10,
                y,
                (width / 10 + length).min(width),
                y + height / 40,
            );
            y += height / 12;
            index += 1;
        }
        // Номер страницы внизу справа — «низ» листа виден сразу.
        fill(
            &mut canvas,
            width - width / 6,
            height - height / 12,
            width - width / 10,
            height - height / 12 + height / 40,
        );
        DynamicImage::ImageRgb8(canvas)
    }

    #[test]
    fn the_input_is_prepared_as_declared() {
        let contract = OrientationContract::default();
        let (shape, data) = prepare(&page(600, 800), &contract);
        assert_eq!(shape, vec![1, 3, 224, 224]);
        assert_eq!(data.len(), 3 * 224 * 224);
        // Нормировка ImageNet: среднее не проверяем — у почти белой страницы
        // оно и не должно быть нулевым (нормировка центрирует на 0,485, то
        // есть на сером). Проверяем сами константы: самый светлый пиксель и
        // самый тёмный должны дать ровно свои значения.
        let red = &data[..224 * 224];
        let brightest = red.iter().copied().fold(f32::MIN, f32::max);
        let darkest = red.iter().copied().fold(f32::MAX, f32::min);
        let expected_bright = (250.0 / 255.0 - MEAN[0]) / STD[0];
        let expected_dark = (20.0 / 255.0 - MEAN[0]) / STD[0];
        assert!(
            (brightest - expected_bright).abs() < 0.02,
            "светлый пиксель дал {brightest}, а ждали {expected_bright}"
        );
        assert!(
            (darkest - expected_dark).abs() < 0.02,
            "тёмный пиксель дал {darkest}, а ждали {expected_dark}"
        );
    }

    #[test]
    fn the_turn_is_the_opposite_of_the_reported_angle() {
        // Модель отвечает «на сколько уже повёрнут», а поворачивать надо
        // наоборот: лист, повёрнутый на 90°, надо повернуть на 270°.
        for (angle, quarters) in [(0u32, 0i32), (90, 3), (180, 2), (270, 1)] {
            assert_eq!(((360 - angle) % 360) as i32 / 90, quarters);
        }
    }

    #[test]
    fn ready_probabilities_are_left_alone() {
        let values = [0.7f32, 0.2, 0.1];
        let probabilities = softmax(&values);
        assert!((probabilities[0] - 0.7).abs() < 1e-5);
    }

    #[test]
    fn logits_are_turned_into_probabilities() {
        let values = [2.0f32, 1.0, 0.0];
        let probabilities = softmax(&values);
        let sum: f32 = probabilities.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5, "сумма {sum}");
        assert!(probabilities[0] > probabilities[1]);
    }

    #[test]
    fn without_a_model_the_answer_is_nothing() {
        // Модели нет — значит, и ответа нет: решает геометрия.
        if !is_installed() {
            assert!(detect(&page(600, 800)).is_none());
        }
    }

    /// Живая проверка на настоящих весах и на настоящей странице.
    ///
    /// Фикстура — демонстрационная страница PaddleOCR (`tests/fixtures/`).
    /// Нарисованный лист не годится: он симметричен относительно поворота на
    /// пол-оборота, и модель на нём отвечает наугад — а проверять надо не
    /// заготовку, а модель.
    ///
    /// `#[ignore]`: модель весит 6,8 МБ и должна быть скачана.
    /// Запуск: `cargo test --lib -- --ignored orient_ai`.
    #[test]
    #[ignore]
    fn live_the_model_names_the_turn_of_the_page() {
        if !is_installed() {
            panic!("модель ориентации не скачана");
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/orientation/page_upside_down.jpg");
        let page = image::open(&path).expect("фикстура ориентации на месте");
        for quarters in 0..4 {
            let turned = super::super::geometry::rotate_quarter(&page, quarters);
            let answer = detect(&turned).expect("модель должна ответить");
            // Фикстура перевёрнута на пол-оборота — в этом весь её смысл:
            // она взята из демонстрационного набора PaddleOCR как «страница
            // вверх ногами». Дальше её крутят на четверти, и верный ответ
            // считается от её настоящего положения, а не от нуля.
            let label = (180 + 90 * quarters) % 360;
            let expected = ((360 - label) % 360) as i32 / 90;
            assert_eq!(answer, expected, "лист повёрнут на {quarters} четверти");
        }
    }
}
