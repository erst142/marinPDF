//! Ориентация строки текста нейросетью.
//!
//! ## Задача
//!
//! Строка, повёрнутая вверх ногами, распознаётся мусором: буквы читаются
//! справа налево, и в невидимый текстовый слой попадает чепуха. Раньше с этим
//! не справлялся никто — движок режет строку и сразу отдаёт распознавателю.
//!
//! Классификатор PP-LCNet_x1_0_textline_ori отвечает на два вопроса: строка
//! лежит прямо или перевёрнута (0° или 180°). Повёрнутая строка разворачивается
//! **до** распознавания, а её слова кладутся на страницу зеркально — иначе
//! текст оказался бы в зеркальном месте.
//!
//! ## Модель — дополнение
//!
//! Без модели движок ведёт себя как раньше: строки режутся и читаются как
//! пришли. Модель меняет только те строки, которые она уверенно назвала
//! перевёрнутыми; сомнительные остаются нетронутыми.
//!
//! ## Почему все строки страницы идут одним пакетом
//!
//! Модель мелкая (6,8 МБ), но подъём сессии дороже прогона. Держать её поднятой
//! и считать все строки одним пакетом — дешевле, чем поднимать её на каждую
//! строку отдельно.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use image::{RgbImage, imageops::FilterType};
use ort::session::Session;
use ort::value::Tensor;

use crate::ai::catalog::{self, Capability, CatalogEntry};
use crate::ai::contract::{Contract, OrientationContract, Role};

/// Уверенность, ниже которой строка считается прямой.
///
/// На две части порог выше, чем на половине: перевернуть строку наоборот —
/// хуже, чем оставить как есть. Поэтому лишний раз модель не решает.
const CONFIDENCE: f32 = 0.6;

/// Нормировка ImageNet — с ней обучен классификатор.
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

/// Скачанные модели определения ориентации строки.
pub fn installed_models() -> Vec<CatalogEntry> {
    catalog::installed(Capability::Orientation, |entry| {
        matches!(entry.contract, Contract::TextlineOrientation(_))
    })
}

/// Есть ли чем определять ориентацию строки.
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

/// Вердикт классификатора по строке: перевёрнута ли она и насколько уверенно.
///
/// Уверенность отдельна от ответа: переворот, в котором классификатор не
/// уверен, движок перепроверяет распознавателем — см. `ppocr::read_lines`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Verdict {
    /// Классификатор считает строку перевёрнутой.
    pub flipped: bool,
    /// Уверенность классификатора в своём ответе.
    pub confidence: f32,
}

impl Verdict {
    /// Прямая строка: классификатор о ней и не думал, уверенности нет.
    pub fn straight() -> Verdict {
        Verdict {
            flipped: false,
            confidence: 0.0,
        }
    }
}

/// Для каждой строки: перевёрнута ли она.
///
/// Ответы по порядку строк на входе. Если модели нет или она не ответила —
/// все строки считаются прямыми, и движок ведёт себя как раньше.
pub fn flipped(lines: &[&RgbImage]) -> Vec<Verdict> {
    let straight = vec![Verdict::straight(); lines.len()];
    if lines.is_empty() || !crate::ai::enabled() {
        return straight;
    }
    let Some(entry) = installed_models().into_iter().next() else {
        return straight;
    };
    let Contract::TextlineOrientation(contract) = &entry.contract else {
        return straight;
    };
    let model = entry.title.as_str();
    let Some(path) = entry.file(Role::Model) else {
        return straight;
    };

    let Ok(mut map) = cache().lock() else {
        return straight;
    };
    if !map.contains_key(&entry.id) {
        let Ok(session) = crate::ai::onnx::session(&path) else {
            return straight;
        };
        map.insert(entry.id.clone(), session);
    }
    let Some(session) = map.get_mut(&entry.id) else {
        return straight;
    };

    let Ok(input) = crate::ai::onnx::single_input(session, model) else {
        return straight;
    };
    let (shape, data) = prepare(lines, contract);
    let Ok(tensor) = Tensor::from_array((shape, data)) else {
        return straight;
    };
    let Ok(outputs) = session.run(ort::inputs![input.name.as_str() => tensor]) else {
        return straight;
    };
    let Ok((output_shape, values)) = outputs[0].try_extract_tensor::<f32>() else {
        return straight;
    };

    let Some(classes) = output_shape.last().copied() else {
        return straight;
    };
    let classes = classes as usize;
    if classes != contract.angles.len() || values.len() < lines.len() * classes {
        return straight;
    }
    let mut out = straight;
    for (index, slot) in out.iter_mut().enumerate() {
        let row = &values[index * classes..(index + 1) * classes];
        let probabilities = softmax(row);
        let (best, confidence) = argmax(&probabilities);
        // Углы из контракта: «0» — строка лежит прямо, всё остальное — перевёрнута.
        *slot = Verdict {
            flipped: confidence >= CONFIDENCE && contract.angles[best] != 0,
            confidence,
        };
    }
    out
}

/// Готовит вход: каждая строка растягивается на вход и раскладывается в NCHW.
fn prepare(lines: &[&RgbImage], contract: &OrientationContract) -> (Vec<i64>, Vec<f32>) {
    let height = contract.height.max(1);
    let width = contract.width.max(1);
    let plane = (width * height) as usize;
    let mut data = vec![0f32; lines.len() * 3 * plane];
    for (number, line) in lines.iter().enumerate() {
        let small = image::imageops::resize(*line, width, height, FilterType::Triangle);
        let base = number * 3 * plane;
        for (index, pixel) in small.pixels().enumerate() {
            for channel in 0..3 {
                let value = (pixel[channel] as f32 / 255.0 - MEAN[channel]) / STD[channel];
                data[base + channel * plane + index] = value;
            }
        }
    }
    (
        vec![lines.len() as i64, 3, height as i64, width as i64],
        data,
    )
}

/// Приводит выход к вероятностям.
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

    /// Строка из штрихов разной высоты — «буквы» с выносными элементами.
    ///
    /// Отличия обязательны: ровная полоса симметрична относительно поворота
    /// на пол-оборота, и модель отвечала бы наугад. У настоящего текста есть
    /// высота строки, поднятые и опущенные элементы — заготовка повторяет их.
    fn line(width: u32, height: u32) -> RgbImage {
        let mut canvas = RgbImage::from_pixel(width, height, Rgb([255u8, 255, 255]));
        let ink = Rgb([15u8, 15, 15]);
        let baseline = height * 2 / 3;
        let step = (width / 34).max(2);
        let stroke = (width / 60).max(1);
        let mut x = width / 12;
        let mut index = 0u32;
        while x < width - width / 8 {
            let (top, bottom) = match index % 4 {
                0 => (height / 4, baseline),
                1 => (height / 3, baseline),
                2 => (height / 3, (baseline + height / 5).min(height)),
                _ => (height / 5, (baseline + height / 5).min(height)),
            };
            for row in top..bottom {
                for column in x..(x + stroke).min(width) {
                    canvas.put_pixel(column, row, ink);
                }
            }
            x += step;
            index += 1;
        }
        canvas
    }

    #[test]
    fn the_input_is_prepared_as_declared() {
        let contract = OrientationContract {
            height: 80,
            width: 160,
            fit: crate::ai::contract::OrientationFit::Stretch,
            short_side: 0,
            angles: vec![0, 180],
        };
        let owned = vec![line(600, 60), line(400, 60)];
        let lines: Vec<&RgbImage> = owned.iter().collect();
        let (shape, data) = prepare(&lines, &contract);
        assert_eq!(shape, vec![2, 3, 80, 160]);
        assert_eq!(data.len(), 2 * 3 * 80 * 160);
    }

    #[test]
    fn without_a_model_every_line_stays_straight() {
        if !is_installed() {
            let straight = line(600, 60);
            let lines = vec![&straight];
            assert_eq!(flipped(&lines), vec![Verdict::straight()]);
        }
    }

    /// Живая проверка на настоящих весах.
    ///
    /// `#[ignore]`: модель весит 6,8 МБ и должна быть скачана.
    /// Запуск: `cargo test --lib -- --ignored line_ori`.
    #[test]
    #[ignore]
    fn live_the_model_tells_an_upside_down_line() {
        if !is_installed() {
            panic!("модель ориентации строки не скачана");
        }
        let straight = line(600, 60);
        let turned = image::imageops::rotate180(&straight);
        let answers = flipped(&[&straight, &turned]);
        let verdicts: Vec<bool> = answers.iter().map(|verdict| verdict.flipped).collect();
        assert_eq!(verdicts, vec![false, true], "прямая строка и перевёрнутая");
    }
}
