//! Распознаватель строк: вырезание, пакетирование, подготовка входа.
//!
//! CTC-разбор выхода живёт в [`super::ctc`] — там чистая логика, которую можно
//! проверить тестами без модели. Здесь — всё, что касается картинки.
//!
//! ## Ловушки
//!
//! * **Добивка серым, а не чёрным.** Строки одной пачки разной ширины, и
//!   короткие добиваются справа до ширины самой длинной. Добивать надо **нулём
//!   после нормировки** — то есть серым 127, как `resize_norm_img` в
//!   PaddleOCR. Чёрный хвост (−1 после нормировки) сеть дочитывает как буквы,
//!   и в конце коротких строк вырастает мусор. Отказа нет — есть «иногда в
//!   конце строки лишние символы».
//! * **Вертикальная строка поворачивается.** Бокс выше полутора своих ширин —
//!   это строка, идущая сверху вниз (или повёрнутая страница). PaddleOCR
//!   поворачивает такой вырез на четверть против часовой; здесь то же самое
//!   делается перестановкой углов, без отдельного поворота картинки.
//! * **Страница переводится в RGB один раз.** `geometry::perspective_correct`
//!   делает это на каждый вызов, и на сорока строках страницы это сорок копий
//!   по 26 МБ.

use image::{DynamicImage, RgbImage};
use imageproc::geometric_transformations::{warp_into, Border, Interpolation, Projection};

/// Вырезанная строка, готовая к распознаванию.
pub struct Line {
    /// Вырез высотой `height` и шириной по пропорциям строки.
    pub image: RgbImage,
    /// Углы бокса в том порядке, в каком он вырезан: первая сторона — вдоль
    /// текста. По ним слова переводятся обратно в координаты страницы.
    pub corners: [(f32, f32); 4],
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Вырезает строку по боксу сразу в нужную высоту.
///
/// Ширина — по пропорциям бокса, но не больше `max_width`: строка во всю
/// ширину разворота при высоте 48 — это пара тысяч точек, и дальше растёт
/// только время, а не качество.
pub fn crop(page: &RgbImage, corners: [(f32, f32); 4], height: u32, max_width: u32) -> Option<Line> {
    let along = distance(corners[0], corners[1]);
    let across = distance(corners[1], corners[2]);
    let (corners, along, across) = if across >= along * 1.5 {
        // Поворот на четверть против часовой: правый верхний становится
        // левым верхним, и дальше по кругу.
        ([corners[1], corners[2], corners[3], corners[0]], across, along)
    } else {
        (corners, along, across)
    };
    if along < 2.0 || across < 2.0 {
        return None;
    }
    let width = ((height as f32 * along / across).round() as u32).clamp(8, max_width.max(8));

    let (w, h) = (width as f32, height as f32);
    let projection = Projection::from_control_points(corners, [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)])?;
    let mut canvas = RgbImage::new(width, height);
    warp_into(
        page,
        projection,
        Interpolation::Bilinear,
        Border::Constant(image::Rgb([255u8, 255, 255])),
        &mut canvas,
    );
    Some(Line { image: canvas, corners })
}

/// Наименьшая ширина входа: PaddleOCR добивает до 320 при высоте 48 даже
/// одиночную букву. Меньше — и на короткую строку приходится два-три кадра,
/// а CTC нужно хотя бы по кадру на символ и на пустоту между повторами.
pub fn min_width(height: u32) -> u32 {
    height * 320 / 48
}

/// Собирает пачку строк в тензор `[N, 3, H, W]`, добивая справа серым.
///
/// Каналы — BGR, нормировка `(x / 255 − 0,5) / 0,5`: так PaddleOCR готовит
/// вход распознавателю, и так он обучен.
pub fn batch(lines: &[&Line], height: u32) -> (Vec<i64>, Vec<f32>, u32) {
    let width = lines
        .iter()
        .map(|line| line.image.width())
        .max()
        .unwrap_or(0)
        .max(min_width(height));
    let plane = (width * height) as usize;
    // Ноль после нормировки — это серый: добивка им и заполнена заранее.
    let mut data = vec![0f32; lines.len() * 3 * plane];
    for (n, line) in lines.iter().enumerate() {
        let base = n * 3 * plane;
        for (x, y, pixel) in line.image.enumerate_pixels() {
            let at = (y * width + x) as usize;
            for (channel, source) in [2usize, 1, 0].into_iter().enumerate() {
                data[base + channel * plane + at] = (pixel[source] as f32 / 255.0 - 0.5) / 0.5;
            }
        }
    }
    (
        vec![lines.len() as i64, 3, height as i64, width as i64],
        data,
        width,
    )
}

/// Точка на строке по долям: `along` — вдоль текста, `across` — поперёк.
///
/// Билинейная интерполяция между углами бокса. У прямоугольника это точная
/// формула, у слегка перекошенного бокса — хорошее приближение; слово дальше
/// всё равно ложится охватывающим прямоугольником.
pub fn point_on(corners: &[(f32, f32); 4], along: f32, across: f32) -> (f32, f32) {
    let lerp = |a: (f32, f32), b: (f32, f32), t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
    let top = lerp(corners[0], corners[1], along);
    let bottom = lerp(corners[3], corners[2], along);
    lerp(top, bottom, across)
}

/// Страница — один раз в RGB.
pub fn page_rgb(image: &DynamicImage) -> RgbImage {
    image.to_rgb8()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> RgbImage {
        // Белая страница с чёрной полосой 200×20 в точке (50, 40).
        let mut page = RgbImage::from_pixel(400, 200, image::Rgb([255, 255, 255]));
        for y in 40..60 {
            for x in 50..250 {
                page.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
        page
    }

    #[test]
    fn a_line_is_cut_straight_into_the_target_height() {
        let line = crop(&page(), [(50.0, 40.0), (250.0, 40.0), (250.0, 60.0), (50.0, 60.0)], 48, 1600)
            .expect("строка вырезается");
        assert_eq!(line.image.height(), 48);
        // 200×20 при высоте 48 — это 480 в ширину.
        assert_eq!(line.image.width(), 480);
        // Середина выреза — чёрная полоса.
        assert!(line.image.get_pixel(240, 24)[0] < 30);
    }

    #[test]
    fn a_tall_box_is_turned_so_the_text_runs_along_the_first_side() {
        let tall = [(10.0, 10.0), (30.0, 10.0), (30.0, 110.0), (10.0, 110.0)];
        let line = crop(&page(), tall, 48, 1600).expect("строка вырезается");
        assert!(line.image.width() > line.image.height());
        // Первый угол выреза — правый верхний угол бокса.
        assert_eq!(line.corners[0], (30.0, 10.0));
    }

    #[test]
    fn padding_is_grey_after_normalisation() {
        let short = crop(&page(), [(50.0, 40.0), (90.0, 40.0), (90.0, 60.0), (50.0, 60.0)], 48, 1600).unwrap();
        let long = crop(&page(), [(50.0, 40.0), (250.0, 40.0), (250.0, 60.0), (50.0, 60.0)], 48, 1600).unwrap();
        let (shape, data, width) = batch(&[&short, &long], 48);
        assert_eq!(shape, vec![2, 3, 48, width as i64]);
        assert_eq!(width, 480);
        // Правее короткой строки у первой пачки — ровно ноль, то есть серый.
        let x = short.image.width() + 10;
        assert_eq!(data[(24 * width + x) as usize], 0.0);
    }

    #[test]
    fn a_single_letter_is_padded_to_the_minimum_width() {
        let letter = crop(&page(), [(50.0, 40.0), (60.0, 40.0), (60.0, 60.0), (50.0, 60.0)], 48, 1600).unwrap();
        let (_, _, width) = batch(&[&letter], 48);
        assert_eq!(width, 320);
    }

    #[test]
    fn points_along_the_line_map_back_to_the_page() {
        let corners = [(100.0, 50.0), (300.0, 50.0), (300.0, 70.0), (100.0, 70.0)];
        assert_eq!(point_on(&corners, 0.5, 0.0), (200.0, 50.0));
        assert_eq!(point_on(&corners, 0.25, 1.0), (150.0, 70.0));
    }
}
