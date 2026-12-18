//! Определение поворота листа.
//!
//! Снимок с телефона и лист из податчика приходят повёрнутыми чаще, чем
//! хочется: человек снимает альбомно, а протяжный сканер берёт бумагу так, как
//! её положили. Автоматика здесь экономит по нескольку нажатий на каждую
//! страницу пачки.
//!
//! ## Как это работает — и почему в два шага
//!
//! **Шаг первый, дешёвый: куда идут строки.** Если строки текста
//! горизонтальны, профиль «сколько тёмного в каждом ряду пикселей» выглядит
//! гребёнкой: высокие пики на строках, нули в просветах. У того же листа,
//! повёрнутого на четверть оборота, гребёнкой становится профиль по столбцам.
//! Сравнить разброс двух профилей — это два прохода по уменьшенной копии, и
//! он уверенно отличает портрет от альбома.
//!
//! Но различить поворот на 90 и на 270 градусов так нельзя: в обоих случаях
//! строки вертикальны. Ровно как нельзя отличить ровный лист от перевёрнутого
//! вверх ногами — профиль у них одинаковый.
//!
//! **Шаг второй: спросить у распознавания.** Из четырёх вариантов после
//! первого шага остаются два, различающиеся поворотом на 180 градусов. Их и
//! проверяем распознаванием: у правильно ориентированного текста слов
//! находится в разы больше. Двух проходов достаточно — перебирать все четыре
//! незачем.
//!
//! Распознавания в системе может не быть. Тогда честно возвращаем ответ
//! первого шага с пометкой «без уверенности»: перевернуть лист вверх ногами
//! хуже, чем не повернуть вовсе, поэтому в сомнительном случае выбирается
//! вариант с наименьшим поворотом.

use image::{DynamicImage, GrayImage};
use serde::Serialize;

use super::geometry::{self, downscale_gray, quick_binarize};
use super::orient_ai;

/// Сторона уменьшенной копии для оценки. Строки текста — структура крупная,
/// и большего разрешения задача не требует.
const WORKING_SIDE: u32 = 900;

/// Насколько один профиль должен превзойти другой, чтобы поворот считался
/// установленным. Полтора раза — с запасом от шума на пустых листах.
const CONFIDENCE_RATIO: f64 = 1.5;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Orientation {
    /// На сколько четвертей оборота по часовой стрелке повернуть лист.
    pub quarters: i32,
    /// Ответ подтверждён распознаванием, а не только формой профиля.
    pub confident: bool,
    /// Пояснение для интерфейса, когда уверенности нет.
    pub note: Option<String>,
}

impl Default for Orientation {
    fn default() -> Self {
        Orientation {
            quarters: 0,
            confident: false,
            note: None,
        }
    }
}

/// То же для файла на диске.
pub fn detect_for_path(path: &std::path::Path) -> crate::error::AppResult<Orientation> {
    // Через `open_photo`, а не `image::open`: снимок обязан прийти сюда уже
    // развёрнутым по метке камеры, иначе автоповорот будет исправлять то, что
    // и так записано в файле, — и промахиваться на четверть.
    let image = super::geometry::open_photo_cached(path)?;
    Ok(detect(&image))
}

/// Определяет, на сколько четвертей оборота повернуть лист.
///
/// Сначала модель, потом геометрия. Обе ветви доступны и по отдельности —
/// [`detect_by_model`] и [`detect_by_geometry`] — чтобы разницу между «с
/// нейросетью» и «без неё» можно было измерить числами, а не пересказать.
pub fn detect(image: &DynamicImage) -> Orientation {
    if let Some(answer) = detect_by_model(image) {
        return answer;
    }
    detect_by_geometry(image)
}

/// Ответ модели ориентации листа — без геометрии.
///
/// `None` — модели нет, нейросети выключены или она не уверена в ответе.
pub fn detect_by_model(image: &DynamicImage) -> Option<Orientation> {
    let quarters = orient_ai::detect(image)?;
    Some(Orientation {
        quarters,
        confident: true,
        note: None,
    })
}

/// Определяет поворот без нейросети — только по геометрии страницы.
///
/// Это ровно то, что приложение делало до появления модели: профиль строк,
/// а когда его не хватает — системное распознавание. Функция отдельная,
/// чтобы «без ИИ» можно было позвать и измерить, не выключая нейросети в
/// настройках и не портя этими настройками человека.
pub fn detect_by_geometry(image: &DynamicImage) -> Orientation {
    let working = downscale_gray(&image.to_luma8(), WORKING_SIDE);
    let binary = quick_binarize(&working);

    let rows = profile_variation(&binary, Axis::Rows);
    let columns = profile_variation(&binary, Axis::Columns);

    // Совсем пустой лист: разброс нулевой в обе стороны, поворачивать нечего.
    if rows <= f64::EPSILON && columns <= f64::EPSILON {
        return Orientation {
            quarters: 0,
            confident: false,
            note: Some("Лист пуст — поворот определить не по чему.".into()),
        };
    }

    let sideways = columns > rows * CONFIDENCE_RATIO;
    let upright = rows > columns * CONFIDENCE_RATIO;

    if !sideways && !upright {
        return Orientation {
            quarters: 0,
            confident: false,
            note: Some(
                "Направление строк неочевидно — проверьте поворот сами.".into(),
            ),
        };
    }

    // После первого шага остаются два варианта, отличающиеся на пол-оборота.
    let candidates = if sideways { [1, 3] } else { [0, 2] };

    match disambiguate(image, candidates) {
        Some(quarters) => Orientation {
            quarters,
            confident: true,
            note: None,
        },
        None => Orientation {
            // Из двух вариантов берём меньший поворот: перевернуть лист вверх
            // ногами заметно хуже, чем оставить как есть.
            quarters: candidates[0],
            confident: false,
            note: Some(
                "Распознавание недоступно, поэтому «вверх ногами» отличить не удалось — \
                 проверьте поворот."
                    .into(),
            ),
        },
    }
}

/// Ось, вдоль которой собирается профиль.
enum Axis {
    Rows,
    Columns,
}

/// Относительный разброс профиля.
///
/// Берём именно относительный (разброс, делённый на квадрат среднего): у
/// профиля по строкам и по столбцам разное число отсчётов и разная средняя
/// плотность, и сырые дисперсии сравнивать между собой нельзя.
fn profile_variation(binary: &GrayImage, axis: Axis) -> f64 {
    let (width, height) = binary.dimensions();
    let length = match axis {
        Axis::Rows => height,
        Axis::Columns => width,
    } as usize;
    if length == 0 {
        return 0.0;
    }

    let mut profile = vec![0u32; length];
    for y in 0..height {
        for x in 0..width {
            // Тёмное — это содержимое; бумага после бинаризации белая.
            if binary.get_pixel(x, y).0[0] != 0 {
                continue;
            }
            let index = match axis {
                Axis::Rows => y as usize,
                Axis::Columns => x as usize,
            };
            profile[index] += 1;
        }
    }

    let n = length as f64;
    let mean = profile.iter().map(|value| *value as f64).sum::<f64>() / n;
    if mean <= f64::EPSILON {
        return 0.0;
    }
    let variance = profile
        .iter()
        .map(|value| {
            let delta = *value as f64 - mean;
            delta * delta
        })
        .sum::<f64>()
        / n;
    variance / (mean * mean)
}

/// Выбирает между двумя вариантами, различающимися поворотом на пол-оборота.
///
/// Возвращает `None`, когда распознавания в системе нет или оно не нашло
/// достаточной разницы: выдумывать ответ в таком случае нельзя.
fn disambiguate(image: &DynamicImage, candidates: [i32; 2]) -> Option<i32> {
    if !crate::winocr::is_available() {
        return None;
    }

    // Распознаём на уменьшенной копии: нам нужно не содержимое, а сам факт,
    // что текст читается. На полном снимке это стоило бы секунд.
    let small = image.resize(
        WORKING_SIDE,
        WORKING_SIDE,
        image::imageops::FilterType::Triangle,
    );

    let score = |quarters: i32| -> usize {
        let rotated = geometry::rotate_quarter(&small, quarters);
        match crate::winocr::recognize(&rotated, None) {
            Ok(words) => words
                .iter()
                // Одиночные символы находятся и в шуме; слова от двух букв —
                // уже признак настоящего текста.
                .filter(|word| word.text.chars().count() > 1)
                .map(|word| word.text.chars().count())
                .sum(),
            Err(_) => 0,
        }
    };

    let first = score(candidates[0]);
    let second = score(candidates[1]);

    if first == 0 && second == 0 {
        return None;
    }
    // Требуем заметного перевеса: у перевёрнутого текста тоже кое-что
    // находится, и разница в пару символов ничего не значит.
    if first >= second * 2 {
        Some(candidates[0])
    } else if second >= first * 2 {
        Some(candidates[1])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    /// Рисует лист с горизонтальными «строками» текста.
    fn page_with_lines(width: u32, height: u32) -> DynamicImage {
        let mut canvas = RgbImage::from_pixel(width, height, Rgb([250u8, 250, 250]));
        let mut y = height / 10;
        while y < height - height / 10 {
            for row in y..(y + height / 40).min(height) {
                for x in width / 10..width - width / 10 {
                    canvas.put_pixel(x, row, Rgb([20u8, 20, 20]));
                }
            }
            y += height / 12;
        }
        DynamicImage::ImageRgb8(canvas)
    }

    #[test]
    fn horizontal_lines_mean_the_page_is_upright() {
        let page = page_with_lines(600, 800);
        let orientation = detect(&page);
        // Строки уже горизонтальны: либо ноль, либо пол-оборота — но никак не
        // четверть.
        assert!(
            orientation.quarters % 2 == 0,
            "лист со строками поперёк не должен разворачиваться набок: {orientation:?}"
        );
    }

    #[test]
    fn sideways_page_is_recognised() {
        // Тот же лист, повёрнутый набок: строки стали вертикальными.
        let page = geometry::rotate_quarter(&page_with_lines(600, 800), 1);
        let orientation = detect(&page);
        assert!(
            orientation.quarters % 2 == 1,
            "лист набок должен разворачиваться на четверть: {orientation:?}"
        );
    }

    #[test]
    fn blank_page_is_left_alone_and_says_why() {
        let blank = DynamicImage::ImageRgb8(RgbImage::from_pixel(
            300,
            400,
            Rgb([255u8, 255, 255]),
        ));
        let orientation = detect(&blank);
        assert_eq!(orientation.quarters, 0);
        assert!(!orientation.confident);
        assert!(orientation.note.is_some(), "молчать про неудачу нельзя");
    }
}
