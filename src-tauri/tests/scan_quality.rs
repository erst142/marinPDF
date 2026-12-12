//! Качество обработки снимка на собственном корпусе.
//!
//! Публичные наборы с разметкой (`boundary_corpus`) проверяют поиск границ.
//! Здесь — то, что страдает сильнее: освещение, тени и фильтры.
//!
//! Снимки делаются по-настоящему: лист с текстом и печатью, снятый под
//! углом, на шероховатом столе, с тенью от руки и бликом. Истина известна —
//! она и есть разметка.
//!
//! Корпус свой, а не публичный, и вот почему: проверка «база не
//! деградирует» обязана идти в каждом прогоне, а публичные наборы лежат на
//! диске и в сборку не попадают. Синтетика даёт то же самое — известную
//! истину — и всегда под рукой.
//!
//! Запуск:
//!
//! ```text
//! cargo test --test scan_quality -- --nocapture
//! ```

use image::{Rgb, RgbImage};
use imageproc::geometric_transformations::{warp_into, Border, Interpolation, Projection};

use marinpdf_lib::scan::detect::detect_boundaries;
use marinpdf_lib::scan::enhance::{
    apply, magic_color, normalize_illumination, EnhanceOptions, ScanFilter,
};
use marinpdf_lib::scan::geometry::{perspective_correct, Point, Quad};

/// Сторона блока, по которому меряется ровность освещения.
const BLOCK: usize = 32;

/// Лист: белый, с текстом и синей печатью.
///
/// Мадженты в листе нет: этим цветом помечается «здесь не лист», и по нему
/// собирается фотография.
fn sheet(width: u32, height: u32) -> RgbImage {
    let mut image = RgbImage::from_pixel(width, height, Rgb([246, 244, 238]));
    // Строки текста.
    let mut y = 90;
    while y + 26 < height - 90 {
        let mut x = 70;
        while x + 60 < width - 70 {
            let word = ((x / 37) + (y / 31)) % 5 != 0;
            if word {
                for dy in 0..14 {
                    for dx in 0..22 {
                        let px = x + dx;
                        let py = y + dy;
                        if px < width && py < height {
                            image.put_pixel(px, py, Rgb([28, 26, 24]));
                        }
                    }
                }
            }
            x += 34;
        }
        y += 46;
    }
    // Печать: синий прямоугольник в правом нижнем углу.
    for py in height - 210..height - 120 {
        for px in width - 230..width - 90 {
            image.put_pixel(px, py, Rgb([40, 70, 190]));
        }
    }
    image
}

/// Детерминированный шум: одинаковый на каждом прогоне.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Значение в пределах ±`spread`.
    fn signed(&mut self, spread: i32) -> i32 {
        (self.next() % (2 * spread as u32 + 1)) as i32 - spread
    }
}

/// Собирает фотографию листа: перспектива, тень, блик, шум.
///
/// Возвращает снимок и настоящие углы листа на нём.
fn photograph(
    sheet: &RgbImage,
    photo_width: u32,
    photo_height: u32,
    quad: Quad,
) -> image::DynamicImage {
    let (sw, sh) = sheet.dimensions();
    let from = [
        (0.0f32, 0.0f32),
        (sw as f32, 0.0),
        (sw as f32, sh as f32),
        (0.0, sh as f32),
    ];
    let to = [
        (quad.top_left.x, quad.top_left.y),
        (quad.top_right.x, quad.top_right.y),
        (quad.bottom_right.x, quad.bottom_right.y),
        (quad.bottom_left.x, quad.bottom_left.y),
    ];
    let projection = Projection::from_control_points(from, to).expect("гомография строится");

    let marker = Rgb([255u8, 0, 255]);
    let mut warped = RgbImage::from_pixel(photo_width, photo_height, marker);
    warp_into(
        sheet,
        projection,
        Interpolation::Bicubic,
        Border::Constant(marker),
        &mut warped,
    );

    let mut noise = Noise(0x5eed_1234);
    let mut photo = RgbImage::new(photo_width, photo_height);
    for y in 0..photo_height {
        for x in 0..photo_width {
            let pixel = *warped.get_pixel(x, y);
            if pixel == marker {
                // Стол: тёплое серое дерево с шероховатостью.
                let grain = noise.signed(6);
                let base = 92 + grain + ((x / 7 + y / 5) % 3) as i32 * 3;
                photo.put_pixel(x, y, Rgb([base as u8, (base - 4) as u8, (base - 12) as u8]));
                continue;
            }
            // Освещение: справа светло, слева тень от руки с мягким краем.
            let shadow = shadow_factor(x, y, photo_width);
            let glare = glare_factor(x, y, photo_width, photo_height);
            let grain = noise.signed(3);
            let mut rgb = [0u8; 3];
            for channel in 0..3 {
                let lit = pixel.0[channel] as f32 * shadow + glare + grain as f32;
                rgb[channel] = lit.clamp(0.0, 255.0) as u8;
            }
            photo.put_pixel(x, y, Rgb(rgb));
        }
    }
    image::DynamicImage::ImageRgb8(photo)
}

/// Тень от руки: слева темнее, край мягкий.
fn shadow_factor(x: u32, y: u32, width: u32) -> f32 {
    let t = x as f32 / width as f32;
    // Основной перепад слева направо плюс округлая тень в нижней левой части.
    let gradient = 0.70 + 0.30 * t;
    let cx = width as f32 * 0.22;
    let cy = y as f32 * 0.78;
    let blob = (((x as f32 - cx) / (width as f32 * 0.28)).powi(2)
        + ((y as f32 - cy) / (width as f32 * 0.22)).powi(2))
        .sqrt();
    let round = 1.0 - 0.22 * (1.0 - blob.min(1.0));
    (gradient * round).clamp(0.35, 1.0)
}

/// Блик от лампы в правом верхнем углу.
fn glare_factor(x: u32, y: u32, width: u32, height: u32) -> f32 {
    let dx = (x as f32 - width as f32 * 0.82) / (width as f32 * 0.14);
    let dy = (y as f32 - height as f32 * 0.12) / (width as f32 * 0.14);
    let distance = (dx * dx + dy * dy).sqrt();
    if distance >= 1.0 {
        return 0.0;
    }
    46.0 * (1.0 - distance).powi(2)
}

/// Яркость по блокам: берётся процентиль, как его считает ядро.
fn paper_levels(image: &RgbImage) -> Vec<f32> {
    let (width, height) = image.dimensions();
    let mut levels = Vec::new();
    for by in (0..height as usize).step_by(BLOCK) {
        for bx in (0..width as usize).step_by(BLOCK) {
            let mut histogram = [0u32; 256];
            let mut count = 0u32;
            let mut saturation = 0u32;
            for y in by..(by + BLOCK).min(height as usize) {
                for x in bx..(bx + BLOCK).min(width as usize) {
                    let pixel = image.get_pixel(x as u32, y as u32);
                    let luma = (pixel[0] as u32 * 299
                        + pixel[1] as u32 * 587
                        + pixel[2] as u32 * 114)
                        / 1000;
                    histogram[luma as usize] += 1;
                    count += 1;
                    let max = pixel[0].max(pixel[1]).max(pixel[2]) as u32;
                    let min = pixel[0].min(pixel[1]).min(pixel[2]) as u32;
                    saturation = saturation.max(max - min);
                }
            }
            if count == 0 {
                continue;
            }
            // Цветной блок — это печать, а не бумага: мерять ровность по нему
            // бессмысленно, и без этой оговорки метрика измеряет не освещение,
            // а наличие печати на странице.
            if saturation > 60 {
                continue;
            }
            let target = (count as f64 * 0.9) as u32;
            let mut seen = 0u32;
            let mut value = 255u8;
            for (index, hits) in histogram.iter().enumerate() {
                seen += hits;
                if seen >= target {
                    value = index as u8;
                    break;
                }
            }
            levels.push(value as f32);
        }
    }
    levels
}

/// Размах значений вокруг среднего.
fn spread(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f32>()
        / values.len() as f32;
    variance.sqrt()
}

/// Пересечение двух выпуклых многоугольников.
fn intersection_area(subject: &[Point], clip: &[Point]) -> f32 {
    let mut output: Vec<Point> = subject.to_vec();
    for index in 0..clip.len() {
        if output.is_empty() {
            return 0.0;
        }
        let a = clip[index];
        let b = clip[(index + 1) % clip.len()];
        let side = |p: &Point| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        let input = output.clone();
        output.clear();
        for (position, current) in input.iter().enumerate() {
            let previous = input[(position + input.len() - 1) % input.len()];
            let current_inside = side(current) >= 0.0;
            let previous_inside = side(&previous) >= 0.0;
            if current_inside {
                if !previous_inside {
                    output.push(intersection(previous, *current, a, b));
                }
                output.push(*current);
            } else if previous_inside {
                output.push(intersection(previous, *current, a, b));
            }
        }
    }
    polygon_area(&output)
}

/// Точка пересечения двух отрезков.
fn intersection(p: Point, q: Point, a: Point, b: Point) -> Point {
    let r = Point::new(q.x - p.x, q.y - p.y);
    let s = Point::new(b.x - a.x, b.y - a.y);
    let denominator = r.x * s.y - r.y * s.x;
    if denominator.abs() < 1e-6 {
        return p;
    }
    let t = ((a.x - p.x) * s.y - (a.y - p.y) * s.x) / denominator;
    Point::new(p.x + t * r.x, p.y + t * r.y)
}

/// Площадь многоугольника по формуле шнуровки.
fn polygon_area(points: &[Point]) -> f32 {
    if points.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0f32;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        sum += a.x * b.y - b.x * a.y;
    }
    (sum.abs() / 2.0).max(0.0)
}

/// Углы листа настоящими четырьмя точками.
fn quad_points(quad: &Quad) -> [Point; 4] {
    [
        quad.top_left,
        quad.top_right,
        quad.bottom_right,
        quad.bottom_left,
    ]
}

/// Лист снят под углом: углы настоящие, и они же — разметка.
fn scene() -> (image::DynamicImage, Quad) {
    let sheet = sheet(760, 1040);
    let quad = Quad {
        top_left: Point::new(126.0, 84.0),
        top_right: Point::new(742.0, 138.0),
        bottom_right: Point::new(706.0, 1076.0),
        bottom_left: Point::new(88.0, 1004.0),
    };
    let photo = photograph(&sheet, 880, 1180, quad);
    (photo, quad)
}

/// Тень уходит: бумага становится ровной и белой.
#[test]
fn тень_уходит_после_выравнивания_освещения() {
    let (photo, quad) = scene();
    let flat = perspective_correct(&photo, quad, None).expect("выпрямление");
    let before = paper_levels(&flat.to_rgb8());
    let spread_before = spread(&before);

    let lit = normalize_illumination(&flat).expect("выравнивание должно что-то сделать");
    let after = paper_levels(&lit.to_rgb8());
    let spread_after = spread(&after);

    assert!(
        spread_before > 12.0,
        "тест без тени ничего не проверяет: размах {spread_before}"
    );
    assert!(
        spread_after < spread_before * 0.5,
        "размах освещения должен упасть как минимум вдвое: было {spread_before}, стало {spread_after}"
    );
    assert!(
        spread_after < 8.0,
        "бумага после выравнивания обязана быть ровной, размах {spread_after}"
    );
    let mean = after.iter().sum::<f32>() / after.len() as f32;
    assert!(
        mean > 235.0,
        "бумага после выравнивания обязана быть белой, средняя {mean}"
    );

    // И то же самое, но в одном месте: нижний левый угол листа — самая тёмная
    // часть, там тень от руки.
    let rgb = lit.to_rgb8();
    let (_, height) = rgb.dimensions();
    let mut sum = 0u32;
    let mut count = 0u32;
    for y in (height - 120)..(height - 40) {
        for x in 20..90 {
            let pixel = rgb.get_pixel(x, y);
            sum += pixel[0] as u32 + pixel[1] as u32 + pixel[2] as u32;
            count += 3;
        }
    }
    let shadow_mean = sum as f32 / count.max(1) as f32;
    assert!(
        shadow_mean > 235.0,
        "тень от руки обязана уйти, её средняя {shadow_mean}"
    );
}

/// «Цветной документ» не оставляет тень серым пятном.
#[test]
fn цветной_документ_убирает_тень_и_берегает_печать() {
    let (photo, quad) = scene();
    let flat = perspective_correct(&photo, quad, None).expect("выпрямление");
    let result = magic_color(&flat.to_rgb8(), &EnhanceOptions::default());
    let (width, height) = result.dimensions();

    // Нижний левый угол листа — самая тёмная часть, там тень от руки.
    let mut sum = 0u32;
    let mut count = 0u32;
    for y in (height - 120)..(height - 40) {
        for x in 20..90 {
            let pixel = result.get_pixel(x, y);
            sum += pixel[0] as u32 + pixel[1] as u32 + pixel[2] as u32;
            count += 3;
        }
    }
    let mean = sum as f32 / count.max(1) as f32;
    assert!(
        mean > 235.0,
        "тень должна стать белой, а её средняя {mean}"
    );

    // Печать сохраняет синий: её нельзя выбелить вместе с бумагой.
    let mut blue = 0u32;
    let mut count = 0u32;
    for y in (height - 200)..(height - 130) {
        for x in (width - 220)..(width - 100) {
            let pixel = result.get_pixel(x, y);
            blue += pixel[2] as u32;
            count += 1;
        }
    }
    let mean_blue = blue as f32 / count.max(1) as f32;
    assert!(
        mean_blue > 120.0,
        "печать должна остаться синей, средняя синего {mean_blue}"
    );
}

/// «Авто» выбирает фильтр по содержимому страницы.
#[test]
fn авто_выбирает_фильтр_по_странице() {
    let (photo, quad) = scene();
    let flat = perspective_correct(&photo, quad, None).expect("выпрямление");

    let options = EnhanceOptions {
        filter: ScanFilter::Auto,
        ..EnhanceOptions::default()
    };
    let filtered = apply(&flat, &options);
    // На странице есть печать — «Цветной документ».
    assert!(
        matches!(filtered, image::DynamicImage::ImageRgb8(_)),
        "на странице с печатью нужен цветной фильтр"
    );

    // Пустая страница без цвета и без текста — полутон.
    let blank = RgbImage::from_pixel(400, 500, Rgb([250, 249, 246]));
    let filtered = apply(
        &image::DynamicImage::ImageRgb8(blank),
        &EnhanceOptions {
            filter: ScanFilter::Auto,
            ..EnhanceOptions::default()
        },
    );
    assert!(
        matches!(filtered, image::DynamicImage::ImageLuma8(_)),
        "на пустой странице полутон безопаснее бинаризации"
    );
}

/// Границы листа на снимке находятся близко к истине.
#[test]
fn границы_листа_находятся() {
    let (photo, quad) = scene();
    let found = detect_boundaries(&photo);
    assert!(found.detected, "лист должен найтись: {:?}", found.note);

    let truth = quad_points(&quad);
    let area = intersection_area(&quad_points(&found.quad), &truth);
    let union = polygon_area(&truth) + polygon_area(&quad_points(&found.quad)) - area;
    let iou = area / union.max(1.0);
    assert!(
        iou > 0.85,
        "рамка должна совпадать с настоящей, IoU {iou}"
    );
}
