//! Выпрямление изогнутого листа нейросетью.
//!
//! ## Что отдаёт модель
//!
//! Не картинку, а **сетку координат**: для каждой точки плоской страницы —
//! где в исходнике брать пиксель. По сетке страница переносится, и изогнутый
//! лист становится плоским. Само перенесение делает код, а не модель: сетка
//! маленькая (45 на 31 точка) и растягивается на всю страницу.
//!
//! ## Где это в конвейере
//!
//! После обрезки и поворота, до выравнивания строк: у изогнутого листа строки
//! идут дугой, и оценка наклона по горизонтальной проекции мечется между
//! ними. Сначала дуга выпрямляется, потом ищется наклон.
//!
//! ## Почему это улучшение, а не основа
//!
//! Основа — классический приём в модуле dewarp: он работает офлайн, без
//! моделей, и справляется с умеренным изгибом. Модель справляется с сильным,
//! но весит 32 МБ и требует загрузки, поэтому она — улучшение, а не
//! обязательный шаг.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use image::{DynamicImage, Rgb, RgbImage};
use ort::session::Session;
use ort::value::Tensor;

use crate::ai::catalog::{self, Capability, CatalogEntry};
use crate::ai::contract::{ChannelOrder, Contract, DewarpContract, Role, ValueRange};
use crate::error::{AppError, AppResult};

/// Скачанные модели выпрямления.
pub fn installed_models() -> Vec<CatalogEntry> {
    catalog::installed(Capability::Dewarp, |_| true)
}

/// Есть ли чем выпрямлять.
pub fn is_installed() -> bool {
    !installed_models().is_empty()
}

/// Отказ «модели нет» — теми же словами, что и у поиска границ.
pub fn missing() -> AppError {
    AppError::ToolMissing(
        "модель выпрямления листа. Загрузите её на экране «Модели и службы ИИ» — UVDoc весит около 32 МБ.".into(),
    )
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

/// Выпрямляет изогнутый лист по сетке координат.
pub fn dewarp(image: &DynamicImage) -> AppResult<DynamicImage> {
    if !crate::ai::enabled() {
        return Err(crate::ai::disabled());
    }
    let entry = installed_models().into_iter().next().ok_or_else(missing)?;
    let Contract::Dewarp(contract) = &entry.contract else {
        return Err(AppError::msg(format!(
            "{}: это не сетка выпрямления",
            entry.title
        )));
    };
    let model = entry.title.as_str();

    // Модели обучены на книжных страницах. Альбомную лист приводить к книжной
    // пропорциями — значит исказить её до неузнаваемости, поэтому такую
    // страницу пропускаем: справится классический приём.
    if image.width() > image.height() {
        return Err(AppError::msg(
            "Модель выпрямления рассчитана на книжные страницы.",
        ));
    }

    let mut map = cache()
        .lock()
        .map_err(|_| AppError::msg("Движок выпрямления занят другим потоком"))?;
    if !map.contains_key(&entry.id) {
        let path = entry.file(Role::Model).ok_or_else(|| {
            AppError::msg(format!(
                "{}: в записи каталога нет файла модели",
                entry.title
            ))
        })?;
        map.insert(entry.id.clone(), crate::ai::onnx::session(&path)?);
    }
    let session = map.get_mut(&entry.id).expect("сессия только что поднята");

    let port = crate::ai::onnx::single_input(session, model)?;
    crate::ai::onnx::expect_shape(&port, &[-1, 3, -1, -1], model)?;
    let input = port.name;

    let (shape, pixels) = prepare(image, contract);
    let tensor = Tensor::from_array((shape, pixels))
        .map_err(|error| AppError::msg(format!("{model}: сбой вычисления — {error}")))?;
    // Имя выхода узнаём **до** прогона: результат прогона держит сессию
    // взаймно, и посмотреть в неё после уже нельзя.
    let name = crate::ai::onnx::outputs(session)
        .first()
        .map(|port| port.name.clone())
        .ok_or_else(|| AppError::msg(format!("{model}: у модели нет выходов")))?;

    let outputs = session
        .run(ort::inputs![input.as_str() => tensor])
        .map_err(|error| AppError::msg(format!("{model}: сбой вычисления — {error}")))?;

    let (out_shape, values) = outputs[name.as_str()]
        .try_extract_tensor::<f32>()
        .map_err(|error| AppError::msg(format!("{model}: сбой вычисления — {error}")))?;

    let dims: Vec<i64> = out_shape.iter().copied().collect();
    let (rows, cols) = match dims.as_slice() {
        [1, 2, h, w] => (*h as usize, *w as usize),
        [2, h, w] => (*h as usize, *w as usize),
        other => {
            return Err(AppError::msg(format!(
                "{model}: сетка имеет форму {other:?}, а ожидалась [1, 2, H, W]"
            )))
        }
    };
    if values.len() < rows * cols * 2 {
        return Err(AppError::msg(format!(
            "{model}: сетка короче, чем объявлено: {} значений при {rows} на {cols}",
            values.len()
        )));
    }

    Ok(remap(
        image,
        &values[..rows * cols],
        &values[rows * cols..rows * cols * 2],
        rows,
        cols,
        contract,
    ))
}

/// Готовит картинку на вход модели.
///
/// Порядок каналов и диапазон значений — из контракта: у разных моделей они
/// разные, и перепутать их — значит получить правдоподобный мусор.
fn prepare(image: &DynamicImage, contract: &DewarpContract) -> (Vec<i64>, Vec<f32>) {
    let small = image
        .resize_exact(
            contract.width,
            contract.height,
            image::imageops::FilterType::Triangle,
        )
        .to_rgb8();
    let plane = (contract.width * contract.height) as usize;
    let mut out = vec![0f32; plane * 3];
    for (index, pixel) in small.pixels().enumerate() {
        for channel in 0..3 {
            let value = pixel[channel] as f32 / 255.0;
            let value = match contract.value_range {
                ValueRange::ZeroOne => value,
                ValueRange::MinusOneOne => value * 2.0 - 1.0,
            };
            let source = match contract.order {
                ChannelOrder::Rgb => channel,
                ChannelOrder::Bgr => 2 - channel,
            };
            out[source * plane + index] = value;
        }
    }
    (
        vec![1, 3, contract.height as i64, contract.width as i64],
        out,
    )
}

/// Переносит страницу по сетке координат.
///
/// Сетка задана узлами: строка сетки — не пиксель страницы, а точка решётки.
/// Поэтому между узлами значение берётся интерполяцией, а положение узла на
/// странице считается по краям включительно: крайний узел приходится на
/// крайний пиксель.
fn remap(
    image: &DynamicImage,
    grid_x: &[f32],
    grid_y: &[f32],
    rows: usize,
    cols: usize,
    contract: &DewarpContract,
) -> DynamicImage {
    let (width, height) = (image.width(), image.height());
    let source = image.to_rgb8();
    let mut out = RgbImage::new(width, height);

    for y in 0..height {
        let v = y as f32 * contract.height as f32 / height.max(1) as f32;
        let row = v * (rows as f32 - 1.0) / (contract.height as f32 - 1.0).max(1.0);
        for x in 0..width {
            let u = x as f32 * contract.width as f32 / width.max(1) as f32;
            let column = u * (cols as f32 - 1.0) / (contract.width as f32 - 1.0).max(1.0);
            let gx = grid_at(grid_x, rows, cols, row, column);
            let gy = grid_at(grid_y, rows, cols, row, column);
            // Нормализованные координаты: от минус единицы до единицы.
            let sx = (gx + 1.0) * 0.5 * (contract.width as f32 - 1.0);
            let sy = (gy + 1.0) * 0.5 * (contract.height as f32 - 1.0);
            let px = sx * width as f32 / contract.width as f32;
            let py = sy * height as f32 / contract.height as f32;
            out.put_pixel(x, y, sample(&source, px, py));
        }
    }
    DynamicImage::ImageRgb8(out)
}

/// Значение сетки в точке: билинейно по четырём соседям.
fn grid_at(grid: &[f32], rows: usize, cols: usize, row: f32, column: f32) -> f32 {
    if rows < 2 || cols < 2 {
        return 0.0;
    }
    let r0 = row.floor().clamp(0.0, (rows - 1) as f32) as usize;
    let c0 = column.floor().clamp(0.0, (cols - 1) as f32) as usize;
    let r1 = (r0 + 1).min(rows - 1);
    let c1 = (c0 + 1).min(cols - 1);
    let tr = (row - r0 as f32).clamp(0.0, 1.0);
    let tc = (column - c0 as f32).clamp(0.0, 1.0);
    let top = grid[r0 * cols + c0] * (1.0 - tc) + grid[r0 * cols + c1] * tc;
    let bottom = grid[r1 * cols + c0] * (1.0 - tc) + grid[r1 * cols + c1] * tc;
    top * (1.0 - tr) + bottom * tr
}

/// Цвет в точке, с билинейной интерполяцией.
fn sample(source: &RgbImage, x: f32, y: f32) -> Rgb<u8> {
    let (width, height) = source.dimensions();
    let x = x.clamp(0.0, (width - 1) as f32);
    let y = y.clamp(0.0, (height - 1) as f32);
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;

    let top_left = source.get_pixel(x0, y0).0;
    let top_right = source.get_pixel(x1, y0).0;
    let bottom_left = source.get_pixel(x0, y1).0;
    let bottom_right = source.get_pixel(x1, y1).0;

    let mut out = [0u8; 3];
    for channel in 0..3 {
        let top = top_left[channel] as f32 * (1.0 - fx) + top_right[channel] as f32 * fx;
        let bottom =
            bottom_left[channel] as f32 * (1.0 - fx) + bottom_right[channel] as f32 * fx;
        out[channel] = (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u8;
    }
    Rgb(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Плоская страница после выпрямления остаётся плоской.
    ///
    /// Тождественная сетка — это «взять пиксель из себя». По ней страница
    /// обязана остаться прежней.
    #[test]
    fn an_identity_grid_changes_nothing() {
        let mut source = RgbImage::from_pixel(64, 96, image::Rgb([200u8, 200, 195]));
        for y in 10..80 {
            for x in 5..60 {
                source.put_pixel(x, y, image::Rgb([40u8, 40, 45]));
            }
        }
        let contract = DewarpContract {
            height: 96,
            width: 64,
            ..DewarpContract::default()
        };

        // Сетка 3 на 3: углы на углах, середина — в середине.
        let mut grid_x = vec![0.0f32; 9];
        let mut grid_y = vec![0.0f32; 9];
        for row in 0..3 {
            for column in 0..3 {
                let index = row * 3 + column;
                grid_x[index] = column as f32 - 1.0;
                grid_y[index] = row as f32 - 1.0;
            }
        }

        let result = remap(
            &DynamicImage::ImageRgb8(source.clone()),
            &grid_x,
            &grid_y,
            3,
            3,
            &contract,
        );
        let before = source.clone();
        let after = result.to_rgb8();

        // Сравниваем по нескольким точкам: полное равенство не обязательно
        // из-за интерполяции, но отличия должны быть в пределах шага.
        for (x, y) in [(0u32, 0u32), (32, 48), (63, 95), (10, 20)] {
            let a = before.get_pixel(x, y).0;
            let b = after.get_pixel(x, y).0;
            for channel in 0..3 {
                assert!(
                    (a[channel] as i32 - b[channel] as i32).abs() <= 4,
                    "точка ({x}, {y}) поехала: {a:?} против {b:?}"
                );
            }
        }
    }
}
