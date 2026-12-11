//! Детектор строк: постобработка карты вероятностей DB.
//!
//! DB (Differentiable Binarization) отдаёт карту той же формы, что вход: в
//! каждой точке — вероятность того, что здесь «ядро» строки. Ядро намеренно
//! уже самой строки — так соседние строки не слипаются, — и поэтому найденный
//! контур потом **расширяется** обратно.
//!
//! Из геометрии своими руками здесь написаны только оценка бокса и
//! расширение. Обход границ (Suzuki–Abe), выпуклая оболочка и описанный
//! прямоугольник наименьшей площади — из `imageproc`, проверено по исходникам
//! 0.27: `contours::find_contours_with_threshold`, `geometry::min_area_rect`.
//!
//! ## Расширение без Clipper
//!
//! PaddleOCR расширяет полигон через `pyclipper` (алгоритм Vatti), потому что
//! поддерживает режим `poly` для изогнутого текста. Строки документа прямые,
//! и бокс здесь — прямоугольник наименьшей площади, то есть **выпуклый**
//! многоугольник. Сдвиг выпуклого многоугольника наружу — это сдвиг каждой
//! стороны по внешней нормали и пересечение соседних прямых (соединение «под
//! скос»), и результат совпадает с Vatti точно: у выпуклой фигуры нет ни
//! самопересечений, ни распада на части, ради которых Vatti и написан. У
//! Paddle соединение круглое, но затем от расширенного полигона снова берётся
//! описанный прямоугольник — а он у круглого и у скошенного соединения один и
//! тот же. Полноценный Vatti понадобился бы только вместе с режимом `poly`.
//!
//! ## Ловушки
//!
//! * **Рамка в один пиксель вокруг карты.** `imageproc` начинает внешнюю
//!   границу только в точке с `x > 0`, у которой слева фон (`contours.rs`,
//!   условие `x > 0 && image_values[at(x - 1, y)] == 0`). Область, касающаяся
//!   **левого** края, внешней границей не начинается вовсе — в лучшем случае
//!   её подберут с правого конца как «дыру», а отбор по `Outer` выбросит.
//!   Строка у левого поля страницы пропала бы без следа.
//! * **Масштаб по осям разный.** Вход округляется до кратного 32 по каждой
//!   оси отдельно, и обратный пересчёт тоже раздельный. Один общий множитель
//!   сдвигал бы боксы тем сильнее, чем дальше от левого верхнего угла.
//! * **BGR, а не RGB.** PaddleOCR читает картинки через OpenCV, то есть в
//!   порядке BGR, и нормировку ImageNet применяет к каналам **в этом**
//!   порядке. Модель обучалась так — так ей и подаём.

use image::{DynamicImage, GrayImage, Luma};
use imageproc::point::Point as IPoint;

use crate::ai::contract::DetContract;

/// Бокс строки: четыре угла в координатах страницы, по часовой стрелке от
/// левого верхнего, и средняя вероятность внутри.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextBox {
    pub corners: [(f32, f32); 4],
    pub score: f32,
}

/// Вход детектора и всё, что нужно для обратного пересчёта.
pub struct Prepared {
    pub shape: Vec<i64>,
    pub data: Vec<f32>,
    pub width: u32,
    pub height: u32,
    /// Отношение размера входа к размеру страницы — по каждой оси своё.
    pub ratio_x: f32,
    pub ratio_y: f32,
}

/// Нормировка ImageNet в порядке каналов BGR — так учили модель.
const MEAN_BGR: [f32; 3] = [0.485, 0.456, 0.406];
const STD_BGR: [f32; 3] = [0.229, 0.224, 0.225];

/// Готовит вход: уменьшает до `limit_side` по большей стороне, округляет
/// стороны до кратного 32 и раскладывает в NCHW.
pub fn prepare(image: &DynamicImage, contract: &DetContract) -> Prepared {
    let (width, height) = (image.width().max(1), image.height().max(1));
    let limit = contract.limit_side.max(32) as f32;
    let ratio = (limit / width.max(height) as f32).min(1.0);
    let round32 = |value: u32| (((value as f32 * ratio) / 32.0).round() as u32 * 32).max(32);
    let (w, h) = (round32(width), round32(height));

    let rgb = image
        .resize_exact(w, h, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let plane = (w * h) as usize;
    let mut data = vec![0f32; plane * 3];
    for (index, pixel) in rgb.pixels().enumerate() {
        // Канал входа 0 — синий, 1 — зелёный, 2 — красный.
        for (channel, source) in [2usize, 1, 0].into_iter().enumerate() {
            let value = pixel[source] as f32 / 255.0;
            data[channel * plane + index] = (value - MEAN_BGR[channel]) / STD_BGR[channel];
        }
    }
    Prepared {
        shape: vec![1, 3, h as i64, w as i64],
        data,
        width: w,
        height: h,
        ratio_x: w as f32 / width as f32,
        ratio_y: h as f32 / height as f32,
    }
}

/// Предел числа кандидатов — как у PaddleOCR. Страница с тысячей строк — это
/// уже не документ, а шум, и разбирать его целиком незачем.
const MAX_CANDIDATES: usize = 1000;

/// Меньшая сторона бокса на карте, ниже которой это не строка.
const MIN_SIDE: f32 = 3.0;

/// Разбирает карту вероятностей размера `width × height` в боксы строк в
/// координатах страницы.
pub fn boxes(
    probabilities: &[f32],
    width: u32,
    height: u32,
    prepared: &Prepared,
    page: (u32, u32),
    contract: &DetContract,
) -> Vec<TextBox> {
    // Рамка в один пиксель — см. ловушки в заголовке модуля.
    let bitmap = GrayImage::from_fn(width + 2, height + 2, |x, y| {
        if x == 0 || y == 0 || x > width || y > height {
            return Luma([0]);
        }
        let value = probabilities[((y - 1) * width + (x - 1)) as usize];
        Luma([if value > contract.threshold { 255 } else { 0 }])
    });

    let mut found = Vec::new();
    for contour in imageproc::contours::find_contours::<i32>(&bitmap)
        .into_iter()
        .filter(|contour| contour.border_type == imageproc::contours::BorderType::Outer)
        .take(MAX_CANDIDATES)
    {
        if contour.points.len() < 4 {
            continue;
        }
        let points: Vec<IPoint<f32>> = contour
            .points
            .iter()
            .map(|p| IPoint::new(p.x as f32 - 1.0, p.y as f32 - 1.0))
            .collect();

        let core = order(imageproc::geometry::min_area_rect(&points));
        if shorter_side(&core) < MIN_SIDE {
            continue;
        }
        let score = box_score(probabilities, width, height, &core);
        if score < contract.box_threshold {
            continue;
        }

        // Расширение ядра обратно до строки: d = A · r / L.
        let area = polygon_area(&points).abs();
        let perimeter = imageproc::geometry::arc_length(&points, true) as f32;
        if perimeter <= 0.0 {
            continue;
        }
        let distance = area * contract.unclip_ratio / perimeter;
        let grown = offset_convex(&core, distance);
        let grown_points: Vec<IPoint<f32>> = grown.iter().map(|&(x, y)| IPoint::new(x, y)).collect();
        let expanded = order(imageproc::geometry::min_area_rect(&grown_points));
        if shorter_side(&expanded) < MIN_SIDE + 2.0 {
            continue;
        }

        let back = |(x, y): (f32, f32)| {
            (
                (x / prepared.ratio_x).clamp(0.0, page.0 as f32),
                (y / prepared.ratio_y).clamp(0.0, page.1 as f32),
            )
        };
        found.push(TextBox {
            corners: [back(expanded[0]), back(expanded[1]), back(expanded[2]), back(expanded[3])],
            score,
        });
    }
    found
}

/// Упорядочивает четыре угла: левый верхний, правый верхний, правый нижний,
/// левый нижний — как `get_mini_boxes` в PaddleOCR.
///
/// Сначала по X делим на левую и правую пары, внутри пары — по Y. У почти
/// горизонтальной строки это даёт углы на своих местах при любом порядке,
/// в каком их вернул rotating calipers.
fn order(points: [IPoint<f32>; 4]) -> [(f32, f32); 4] {
    let mut p: Vec<(f32, f32)> = points.iter().map(|q| (q.x, q.y)).collect();
    p.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let (left, right) = p.split_at(2);
    let (tl, bl) = if left[0].1 <= left[1].1 {
        (left[0], left[1])
    } else {
        (left[1], left[0])
    };
    let (tr, br) = if right[0].1 <= right[1].1 {
        (right[0], right[1])
    } else {
        (right[1], right[0])
    };
    [tl, tr, br, bl]
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn shorter_side(corners: &[(f32, f32); 4]) -> f32 {
    distance(corners[0], corners[1]).min(distance(corners[1], corners[2]))
}

fn polygon_area(points: &[IPoint<f32>]) -> f32 {
    let mut sum = 0.0;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    sum / 2.0
}

/// Сдвигает выпуклый многоугольник наружу на `distance` — соединение «под
/// скос» с ограничением длины скоса.
///
/// Вершина уходит по биссектрисе на `d / cos(θ/2)`, где θ — угол между
/// нормалями соседних сторон. Формула `d · (n₁ + n₂) / (1 + n₁·n₂)` — то же
/// самое без тригонометрии. У очень острого угла знаменатель стремится к нулю,
/// и вершина улетела бы на полстраницы; предел скоса — вчетверо от `d`, как
/// у обычного `miter limit` в графике.
pub fn offset_convex(points: &[(f32, f32)], distance: f32) -> Vec<(f32, f32)> {
    let n = points.len();
    if n < 3 || distance == 0.0 {
        return points.to_vec();
    }
    // Направление обхода: у многоугольника по часовой стрелке (при оси Y вниз)
    // внешняя нормаль стороны (dx, dy) — это (dy, −dx); у обратного — наоборот.
    let signed: f32 = (0..n)
        .map(|i| {
            let a = points[i];
            let b = points[(i + 1) % n];
            a.0 * b.1 - b.0 * a.1
        })
        .sum();
    let flip = if signed > 0.0 { 1.0 } else { -1.0 };
    let normal = |a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = (dx * dx + dy * dy).sqrt().max(1e-6);
        (flip * dy / length, -flip * dx / length)
    };

    (0..n)
        .map(|i| {
            let previous = points[(i + n - 1) % n];
            let current = points[i];
            let next = points[(i + 1) % n];
            let n1 = normal(previous, current);
            let n2 = normal(current, next);
            let denominator = (1.0 + n1.0 * n2.0 + n1.1 * n2.1).max(1e-6);
            let mut shift = ((n1.0 + n2.0) / denominator, (n1.1 + n2.1) / denominator);
            let length = (shift.0 * shift.0 + shift.1 * shift.1).sqrt();
            const MITER_LIMIT: f32 = 4.0;
            if length > MITER_LIMIT {
                shift = (shift.0 / length * MITER_LIMIT, shift.1 / length * MITER_LIMIT);
            }
            (current.0 + shift.0 * distance, current.1 + shift.1 * distance)
        })
        .collect()
}

/// Средняя вероятность внутри бокса — `box_score_fast` у PaddleOCR.
///
/// Считается по выпуклому четырёхугольнику, а не по его описанному
/// прямоугольнику: у наклонной строки углы описанного прямоугольника ловили бы
/// фон и занижали оценку.
fn box_score(probabilities: &[f32], width: u32, height: u32, corners: &[(f32, f32); 4]) -> f32 {
    let xs = corners.iter().map(|c| c.0);
    let ys = corners.iter().map(|c| c.1);
    let x0 = xs.clone().fold(f32::MAX, f32::min).floor().max(0.0) as u32;
    let x1 = (xs.fold(f32::MIN, f32::max).ceil() as u32).min(width.saturating_sub(1));
    let y0 = ys.clone().fold(f32::MAX, f32::min).floor().max(0.0) as u32;
    let y1 = (ys.fold(f32::MIN, f32::max).ceil() as u32).min(height.saturating_sub(1));

    let (mut sum, mut count) = (0.0f32, 0u32);
    for y in y0..=y1 {
        for x in x0..=x1 {
            if inside(corners, (x as f32, y as f32)) {
                sum += probabilities[(y * width + x) as usize];
                count += 1;
            }
        }
    }
    if count == 0 {
        0.0
    } else {
        sum / count as f32
    }
}

/// Точка внутри выпуклого четырёхугольника или на его стороне.
fn inside(corners: &[(f32, f32); 4], point: (f32, f32)) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        let cross = (b.0 - a.0) * (point.1 - a.1) - (b.1 - a.1) * (point.0 - a.0);
        if cross.abs() < 1e-3 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(width: u32, height: u32) -> Prepared {
        Prepared {
            shape: vec![1, 3, height as i64, width as i64],
            data: Vec::new(),
            width,
            height,
            ratio_x: 1.0,
            ratio_y: 1.0,
        }
    }

    /// Карта с прямоугольными «ядрами» строк.
    fn map(width: u32, height: u32, cores: &[(u32, u32, u32, u32)]) -> Vec<f32> {
        let mut out = vec![0.02; (width * height) as usize];
        for &(x0, y0, x1, y1) in cores {
            for y in y0..y1 {
                for x in x0..x1 {
                    out[(y * width + x) as usize] = 0.95;
                }
            }
        }
        out
    }

    #[test]
    fn two_cores_become_two_boxes_grown_past_the_core() {
        let probabilities = map(200, 100, &[(20, 20, 180, 30), (20, 60, 120, 70)]);
        let found = boxes(&probabilities, 200, 100, &identity(200, 100), (200, 100), &DetContract::default());
        assert_eq!(found.len(), 2, "{found:?}");
        let first = found.iter().find(|b| b.corners[0].1 < 40.0).unwrap();
        // Ядро 160×10; d = A·1,5/L = 1600·1,5/340 ≈ 7 — бокс шире ядра со
        // всех сторон.
        assert!(first.corners[0].0 < 20.0 && first.corners[0].1 < 20.0, "{first:?}");
        assert!(first.corners[2].0 > 179.0 && first.corners[2].1 > 29.0, "{first:?}");
        let height = first.corners[3].1 - first.corners[0].1;
        assert!(height > 20.0 && height < 32.0, "высота бокса {height}");
        assert!(first.score > 0.9);
    }

    #[test]
    fn a_line_touching_the_edge_keeps_its_full_box() {
        // Ядро от самого левого края карты: без рамки в пиксель контур у края
        // прослеживался бы иначе, и бокс терял бы кусок.
        let probabilities = map(100, 40, &[(0, 10, 60, 20)]);
        let found = boxes(&probabilities, 100, 40, &identity(100, 40), (100, 40), &DetContract::default());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].corners[0].0, 0.0, "левый край срезан: {:?}", found[0]);
        assert!(found[0].corners[1].0 >= 60.0);
    }

    #[test]
    fn weak_blobs_and_specks_are_dropped() {
        let mut probabilities = map(100, 40, &[(10, 10, 12, 12)]); // соринка 2×2
        for y in 25..35 {
            for x in 10..90 {
                probabilities[y * 100 + x] = 0.4; // выше порога, но слабое
            }
        }
        let found = boxes(&probabilities, 100, 40, &identity(100, 40), (100, 40), &DetContract::default());
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn boxes_scale_back_per_axis() {
        let probabilities = map(100, 50, &[(10, 10, 90, 20)]);
        let prepared = Prepared {
            ratio_x: 0.5,
            ratio_y: 0.25,
            ..identity(100, 50)
        };
        let found = boxes(&probabilities, 100, 50, &prepared, (200, 200), &DetContract::default());
        assert_eq!(found.len(), 1);
        let b = found[0];
        // По X масштаб ×2, по Y ×4.
        assert!(b.corners[1].0 > 170.0 && b.corners[1].0 <= 200.0, "{b:?}");
        assert!(b.corners[2].1 > 80.0 && b.corners[2].1 <= 120.0, "{b:?}");
    }

    #[test]
    fn offsetting_a_rectangle_moves_every_side_by_the_distance() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 4.0), (0.0, 4.0)];
        let grown = offset_convex(&square, 2.0);
        assert_eq!(grown, vec![(-2.0, -2.0), (12.0, -2.0), (12.0, 6.0), (-2.0, 6.0)]);
        // И в обратном обходе — тоже наружу, а не внутрь.
        let reversed: Vec<_> = square.iter().rev().copied().collect();
        let grown = offset_convex(&reversed, 2.0);
        assert!(grown.contains(&(-2.0, -2.0)) && grown.contains(&(12.0, 6.0)), "{grown:?}");
    }

    #[test]
    fn preparation_rounds_each_side_to_32_and_orders_channels_bgr() {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(1000, 700, image::Rgb([255, 0, 0])));
        let contract = DetContract {
            limit_side: 500,
            ..DetContract::default()
        };
        let prepared = prepare(&image, &contract);
        assert_eq!((prepared.width, prepared.height), (512, 352));
        assert!((prepared.ratio_x - 0.512).abs() < 1e-3);
        assert!((prepared.ratio_y - 352.0 / 700.0).abs() < 1e-3);
        // Красный пиксель: канал 0 (синий) — ноль, канал 2 (красный) — единица.
        let plane = (512 * 352) as usize;
        assert!((prepared.data[0] - (0.0 - MEAN_BGR[0]) / STD_BGR[0]).abs() < 1e-4);
        assert!((prepared.data[2 * plane] - (1.0 - MEAN_BGR[2]) / STD_BGR[2]).abs() < 1e-4);
    }
}
