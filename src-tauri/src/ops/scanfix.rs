//! Нормализация фона и выравнивание перекоса сканов.
//!
//! ## Фон
//!
//! Скан снимают или сканируют на серой бумаге, и от этого он жмётся хуже:
//! в кадре много полутонов, которые не несут ничего, — а JPEG на них тратит
//! биты. Нормализация оценивает местное освещение (то есть бумагу) и делит
//! картинку на него: бумага становится белой, а текст сохраняет контраст.
//!
//! Оценка идёт блоками: в блоке берётся высокий процентиль яркости, то есть
//! уровень бумаги, а не чернил. Блок, целиком занятый чернилами, оценку врёт,
//! и его выправляют соседи: бумага рядом всё равно есть.
//!
//! Цветные элементы — плашки, иллюстрации, цветной текст — не трогают:
//! бумага бывает и жёлтой, и её тянут к белому, а вот зелёную плашку с
//! белым текстом тянуть нельзя, иначе поедет её край и пропадёт текст.
//! Отличают одно от другого по насыщенности: бумага типична для всего
//! листа, а цветной элемент встречается на отдельных блоках.
//!
//! ## Перекос
//!
//! Лист, снятый или отсканированный чуть набок, жмётся хуже по той же
//! причине: строки размыты, и в один бит на пиксель такая страница не
//! проходит. Угол ищется по дисперсии горизонтального проекционного профиля
//! — тем же приёмом, что и в [`crate::scan::geometry`], и поворачивается
//! страница с заполнением углов белым.
//!
//! ## Осторожность
//!
//! Обе операции меняют **картинку**. Текстовый слой поверх неё (распознанный
//! или настоящий) при этом остаётся на месте: буквы в нём стоят там же, где
//! стояли. А вот поворот сдвигает картинку, и текстовый слой с неё сойдёт.
//! Поэтому страницу с текстом поворачивать нельзя, и вызывающий код такие
//! страницы пропускает.

use image::{DynamicImage, Pixel, Rgba, RgbaImage};

/// Сторона блока, в котором оценивается бумага, в пикселях.
///
/// Мелкий блок путает бумагу с крупными буквами, крупный — не видит тени от
/// руки и перегибы. Шестнадцать пикселей — середина: строка текста в
/// тридцати точках на дюйм занимает около десяти.
const BLOCK: usize = 16;

/// Процентиль, который считается бумагой.
///
/// Девяносто процентов: бумага — самая светлая часть блока, но иногда в
/// блоке есть что-то ещё белое — блеск, или бумага поверх картинки.
const PAPER_PERCENTILE: f32 = 0.90;

/// Ниже этого уровня фон не делят: слишком тёмный фон означает, что перед
/// нами не бумага, а снимок в темноте, и деление только разнесёт шум.
const MIN_BACKGROUND: u8 = 64;

/// Насколько насыщенный цвет считать «цветным элементом», а не бумагой.
///
/// Бумага бывает жёлтой — это не «цветной элемент», а бумага, и её тянут к
/// белому. А вот зелёная плашка с белым текстом — цветной элемент, и его
/// трогать нельзя: вместе с бумагой поедет и его край.
const COLOR_MARGIN: u32 = 40;

/// Минимальный выигрыш, ради которого нормализация вообще нужна.
///
/// Бумага светлее 243 уже считается белой: выигрыш в 1,05 раза — это шум.
const MIN_GAIN: f32 = 1.05;

/// Насколько картинка должна закрывать лист, чтобы страница считалась
/// сканом.
const PAGE_COVERAGE: f32 = 0.95;

/// Угол, меньше которого перекосом не занимаются.
///
/// Доли градуса — шум измерения, а не наклон листа.
const MIN_ANGLE: f32 = 0.25;

/// Наибольший угол, который вообще ищем.
const MAX_ANGLE: f32 = 5.0;

/// Нормализует фон: бумага становится белой.
///
/// `None` — фон и так белый: менять нечего, и лишний проход по картинке
/// только зря.
pub fn normalize_background(image: &DynamicImage) -> Option<DynamicImage> {
    // Работаем в RGBA: прозрачность картинки нужно донести до результата.
    // В RGB она бы пропала, и прозрачные места стали бы чёрными.
    let rgba = image.to_rgba8();
    let (width, height) = (rgba.width() as usize, rgba.height() as usize);
    if width < 2 * BLOCK || height < 2 * BLOCK {
        return None;
    }
    let blocks_x = width.div_ceil(BLOCK);
    let blocks_y = height.div_ceil(BLOCK);

    // Насыщенность бумаги всего листа: жёлтая бумага — тоже бумага, и её
    // тянут к белому. Отличать её от цветной плашки можно только по тому,
    // какой цвет преобладает на листе.
    let page_saturation = page_saturation(&rgba);

    // Уровень бумаги и насыщенность по блокам.
    let mut paper = vec![[255u8; 3]; blocks_x * blocks_y];
    let mut saturation = vec![0u8; blocks_x * blocks_y];
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let index = by * blocks_x + bx;
            let x0 = bx * BLOCK;
            let y0 = by * BLOCK;
            let x1 = (x0 + BLOCK).min(width);
            let y1 = (y0 + BLOCK).min(height);
            let mut histograms = [[0u32; 256]; 3];
            let mut luminance = [0u32; 256];
            for y in y0..y1 {
                for x in x0..x1 {
                    let pixel = rgba.get_pixel(x as u32, y as u32);
                    for channel in 0..3 {
                        histograms[channel][pixel[channel] as usize] += 1;
                    }
                    luminance[luma(pixel.channels()) as usize] += 1;
                }
            }
            for channel in 0..3 {
                paper[index][channel] = percentile(&histograms[channel], PAPER_PERCENTILE);
            }
            // Насыщенность пикселей уровня бумаги: по ней видно, цветной ли
            // это блок или просто бумага.
            let level = percentile(&luminance, PAPER_PERCENTILE) as u32;
            let mut sum = 0u32;
            let mut count = 0u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    let pixel = rgba.get_pixel(x as u32, y as u32);
                    if luma(pixel.channels()) + 8 >= level {
                        sum += saturation_of(pixel.channels());
                        count += 1;
                    }
                }
            }
            saturation[index] = if count > 0 {
                (sum / count) as u8
            } else {
                0
            };
        }
    }

    // Блок, целиком занятый чернилами, бумагу не показывает: подъём по
    // соседям его выправляет.
    lift_from_neighbours(&mut paper, &saturation, blocks_x, blocks_y);

    // Выигрыш по каждому каналу: бумага в каждом канале доходит до белого.
    let mut gains = vec![[1.0f32; 3]; blocks_x * blocks_y];
    let mut max_gain = 1.0f32;
    for index in 0..blocks_x * blocks_y {
        // Цветной блок — это не бумага: его не трогаем.
        if saturation[index] as u32 > page_saturation + COLOR_MARGIN {
            continue;
        }
        for channel in 0..3 {
            let level = paper[index][channel].max(MIN_BACKGROUND) as f32;
            let gain = 255.0 / level;
            gains[index][channel] = gain;
            if gain > max_gain {
                max_gain = gain;
            }
        }
    }
    // Бумага белая — работать не над чем.
    if max_gain < MIN_GAIN {
        return None;
    }

    let mut out = RgbaImage::new(rgba.width(), rgba.height());
    for y in 0..height {
        for x in 0..width {
            let pixel = rgba.get_pixel(x as u32, y as u32);
            // Цветной элемент остаётся как был: иначе вместе с бумагой поедет
            // и его край, а с ним и белый текст по плашке.
            if saturation_of(pixel.channels()) > page_saturation + COLOR_MARGIN {
                out.put_pixel(x as u32, y as u32, *pixel);
                continue;
            }
            let gain = sample(&gains, blocks_x, blocks_y, x, y);
            let mut corrected = [0u8; 3];
            for channel in 0..3 {
                corrected[channel] = (pixel[channel] as f32 * gain[channel]).min(255.0) as u8;
            }
            // Прозрачность сохраняется: прозрачные места должны остаться
            // прозрачными, а не стать чёрными.
            out.put_pixel(
                x as u32,
                y as u32,
                Rgba([corrected[0], corrected[1], corrected[2], pixel[3]]),
            );
        }
    }
    Some(DynamicImage::ImageRgba8(out))
}

/// Яркость пикселя — как её считают в JPEG.
///
/// Пиксель берётся каналами: у картинки с прозрачностью их четыре, и лишний
/// канал на яркость не влияет.
fn luma(pixel: &[u8]) -> u32 {
    (pixel[0] as u32 * 299 + pixel[1] as u32 * 587 + pixel[2] as u32 * 114) / 1000
}

/// Насыщенность пикселя: насколько он далёк от серого.
fn saturation_of(pixel: &[u8]) -> u32 {
    let max = pixel[0].max(pixel[1]).max(pixel[2]) as u32;
    let min = pixel[0].min(pixel[1].min(pixel[2])) as u32;
    max - min
}

/// Насыщенность бумаги всего листа.
///
/// Бумага бывает жёлтой — это не «цветной элемент», а бумага, и её тянут к
/// белому. Отличить одно от другого можно только по тому, какой цвет
/// преобладает на листе: жёлтая бумага встречается на каждой странице, а
/// цветная плашка — на отдельных.
fn page_saturation(rgba: &RgbaImage) -> u32 {
    let mut luminance = [0u32; 256];
    for pixel in rgba.pixels() {
        luminance[luma(pixel.channels()) as usize] += 1;
    }
    let level = percentile(&luminance, PAPER_PERCENTILE) as u32;
    let mut sum = 0u32;
    let mut count = 0u32;
    for pixel in rgba.pixels() {
        if luma(pixel.channels()) + 8 >= level {
            sum += saturation_of(pixel.channels());
            count += 1;
        }
    }
    if count == 0 {
        0
    } else {
        sum / count
    }
}

/// Выравнивает перекос страницы.
///
/// Возвращает картинку и применённый угол в градусах. Угол нулевой — значит
/// страница была ровной и картинка осталась прежней.
///
/// Размер картинки не меняется: поворот идёт вокруг центра, а открывшиеся
/// углы заливаются белым. Иначе картинка после поворота не совпала бы с
/// прежним местом на листе, и страница поехала бы.
pub fn deskew(image: &DynamicImage) -> (DynamicImage, f32) {
    let gray = image.to_luma8();
    let angle = crate::scan::geometry::estimate_skew(&gray, MAX_ANGLE);
    if angle.abs() < MIN_ANGLE {
        return (image.clone(), 0.0);
    }
    // Знак совпадает с оценкой: `estimate_skew` отвечает на вопрос «на сколько
    // повернуть страницу, чтобы она стала ровной».
    (crate::scan::geometry::rotate(image, angle), angle)
}

/// Процентиль по гистограмме.
fn percentile(histogram: &[u32; 256], fraction: f32) -> u8 {
    let total: u32 = histogram.iter().sum();
    if total == 0 {
        return 255;
    }
    let target = ((total as f64 * fraction as f64) as u32).max(1);
    let mut seen = 0u32;
    for value in 0..256 {
        seen += histogram[value];
        if seen >= target {
            return value as u8;
        }
    }
    255
}

/// Подъём оценки по соседям: блок, который темнее соседей, берёт их уровень.
///
/// Берётся не максимум соседей, а сосед, заметно более светлый: блок, в
/// котором бумаги нет вовсе (весь в чернилах), оценку врёт, и её надо
/// заменить. А блок с обычной бумагой оставляем как есть: у бумаги с
/// градиентом соседний блок светлее, и подъём по максимуму завышал бы оценку
/// — бумага осталась бы серой.
///
/// Цветные блоки не поднимаем: у них своя бумага, и соседняя им не нужна.
fn lift_from_neighbours(
    field: &mut [[u8; 3]],
    saturation: &[u8],
    blocks_x: usize,
    blocks_y: usize,
) {
    let source = field.to_vec();
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let index = by * blocks_x + bx;
            if saturation[index] > 0 {
                // Цветной блок: у него не бумага, а краска.
                continue;
            }
            for channel in 0..3 {
                let own = source[index][channel];
                let mut best = own;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let ny = by as i32 + dy;
                        let nx = bx as i32 + dx;
                        if ny < 0 || nx < 0 {
                            continue;
                        }
                        let (ny, nx) = (ny as usize, nx as usize);
                        if ny >= blocks_y || nx >= blocks_x {
                            continue;
                        }
                        best = best.max(source[ny * blocks_x + nx][channel]);
                    }
                }
                // Сосед заметно светлее — значит, этот блок бумагу не показал.
                if (own as u32) * 100 < (best as u32) * 70 {
                    field[index][channel] = best;
                }
            }
        }
    }
}

/// Выигрыш в точке: соседние блоки интерполируются.
///
/// Оценка блока относится к его середине, поэтому и точка, где мы ищем
/// уровень, считается от середины блока: иначе на границе блоков оценка
/// съезжала бы на половину блока.
fn sample(
    field: &[[f32; 3]],
    blocks_x: usize,
    blocks_y: usize,
    x: usize,
    y: usize,
) -> [f32; 3] {
    let fx = ((x as f32 + 0.5) / BLOCK as f32 - 0.5).max(0.0);
    let fy = ((y as f32 + 0.5) / BLOCK as f32 - 0.5).max(0.0);
    let x0 = (fx.floor() as usize).min(blocks_x - 1);
    let y0 = (fy.floor() as usize).min(blocks_y - 1);
    let x1 = (x0 + 1).min(blocks_x - 1);
    let y1 = (y0 + 1).min(blocks_y - 1);
    let tx = (fx - x0 as f32).clamp(0.0, 1.0);
    let ty = (fy - y0 as f32).clamp(0.0, 1.0);
    let mut level = [0f32; 3];
    for channel in 0..3 {
        let top = field[y0 * blocks_x + x0][channel] * (1.0 - tx)
            + field[y0 * blocks_x + x1][channel] * tx;
        let bottom = field[y1 * blocks_x + x0][channel] * (1.0 - tx)
            + field[y1 * blocks_x + x1][channel] * tx;
        level[channel] = top * (1.0 - ty) + bottom * ty;
    }
    level
}

/// Закрывает ли картинка весь лист.
///
/// `drawn` — размер картинки на бумаге в пунктах, `page` — размер листа.
pub fn covers_page(drawn: (f32, f32), page: (f32, f32)) -> bool {
    if page.0 <= 0.0 || page.1 <= 0.0 {
        return false;
    }
    drawn.0 >= page.0 * PAGE_COVERAGE && drawn.1 >= page.1 * PAGE_COVERAGE
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Luma, Rgb, RgbImage};

    /// Скан: бумага серо-жёлтая, на ней чёрный текст.
    ///
    /// По краям листа — чистая бумага: так видно, что фон выровнялся, а текст
    /// остался на месте.
    fn scan_sheet(width: u32, height: u32, paper: [u8; 3]) -> RgbImage {
        let mut image = RgbImage::new(width, height);
        for y in 0..height {
            for x in 0..width {
                let margin = x < 8 || x + 8 >= width || y < 8 || y + 8 >= height;
                let ink = !margin && (y / 7) % 3 == 0 && (x / 5) % 4 != 0;
                image.put_pixel(
                    x,
                    y,
                    if ink { Rgb([0, 0, 0]) } else { Rgb(paper) },
                );
            }
        }
        image
    }

    #[test]
    fn серая_бумага_становится_белой() {
        let image = DynamicImage::ImageRgb8(scan_sheet(200, 160, [196, 190, 168]));
        let normalized = normalize_background(&image).expect("фон надо нормализовать");
        let rgb = normalized.to_rgb8();
        // Углы страницы — бумага: после нормализации они белые.
        let corner = rgb.get_pixel(2, 2);
        assert!(
            corner[0] >= 250 && corner[1] >= 250 && corner[2] >= 250,
            "бумага должна стать белой, а стала {corner:?}"
        );
        // А чернила — остаться черными.
        let darkest = rgb.pixels().map(|pixel| pixel[0]).min().unwrap_or(0);
        assert!(darkest < 80, "чернила должны остаться черными, а стали {darkest}");
    }

    #[test]
    fn белая_бумага_не_трогается() {
        let image = DynamicImage::ImageRgb8(scan_sheet(200, 160, [255, 255, 255]));
        assert!(normalize_background(&image).is_none(), "белую бумагу трогать незачем");
    }

    /// Цветная плашка на серой бумаге: бумагу тянут к белому, а плашку с
    /// белым текстом — нет. Иначе край плашки поедет, а текст пропадёт.
    #[test]
    fn цветная_плашка_не_портится() {
        let mut image = scan_sheet(200, 160, [200, 196, 180]);
        // Плашка во всю ширину листа, посредине.
        let banner = Rgb([30, 150, 70]);
        for y in 60..90 {
            for x in 0..200 {
                image.put_pixel(x as u32, y as u32, banner);
            }
        }
        let normalized = normalize_background(&DynamicImage::ImageRgb8(image)).expect("нормализация");
        let rgb = normalized.to_rgb8();
        let middle = rgb.get_pixel(100, 75);
        assert_eq!(middle, &banner, "плашка должна остаться как была");
        // Бумага при этом побелела.
        let corner = rgb.get_pixel(2, 2);
        assert!(
            corner[0] >= 250 && corner[1] >= 250 && corner[2] >= 250,
            "бумага должна стать белой, а стала {corner:?}"
        );
    }

    /// Прозрачность картинки доезжает до результата: прозрачные места не
    /// должны никуда деваться.
    #[test]
    fn прозрачность_сохраняется() {
        let mut image = RgbaImage::new(200, 160);
        for y in 0..160 {
            for x in 0..200 {
                // Левая половина прозрачная, правая — нет.
                let alpha = if x < 100 { 0 } else { 255 };
                image.put_pixel(x, y, Rgba([196, 190, 168, alpha]));
            }
        }
        let normalized =
            normalize_background(&DynamicImage::ImageRgba8(image)).expect("фон надо нормализовать");
        let rgba = normalized.to_rgba8();
        assert_eq!(rgba.get_pixel(10, 10)[3], 0, "прозрачность должна остаться");
        assert_eq!(rgba.get_pixel(150, 10)[3], 255, "непрозрачность должна остаться");
        // Бумага побелела в обеих половинах: прозрачность на цвет не влияет.
        let прозрачная = rgba.get_pixel(10, 2);
        assert!(
            прозрачная[0] >= 250 && прозрачная[1] >= 250 && прозрачная[2] >= 250,
            "бумага под прозрачностью должна стать белой, а стала {прозрачная:?}"
        );
        let непрозрачная = rgba.get_pixel(150, 2);
        assert!(
            непрозрачная[0] >= 250 && непрозрачная[1] >= 250 && непрозрачная[2] >= 250,
            "бумага должна стать белой, а стала {непрозрачная:?}"
        );
    }

    #[test]
    fn наклон_определяется_с_точностью_до_трети_градуса() {
        // Лист с текстом, повёрнутый на 2,5 градуса.
        let mut sheet = GrayImage::new(600, 800);
        for y in 0..800 {
            for x in 0..600 {
                // Строки текста: горизонтальные полосы с разрывами.
                let row = (y / 40) % 3 == 0;
                let gap = (x / 13) % 5 != 0;
                sheet.put_pixel(x, y, Luma([if row && gap { 0 } else { 235 }]));
            }
        }
        let rotated = crate::scan::geometry::rotate(&DynamicImage::ImageLuma8(sheet), -2.5);
        let (straightened, angle) = deskew(&rotated);
        assert!(
            (angle - 2.5).abs() <= 0.3,
            "угол должен определиться как 2,5°, а определился как {angle}"
        );
        assert_ne!(straightened, rotated, "картинка должна быть повёрнута");
    }

    #[test]
    fn ровный_лист_не_поворачивается() {
        let mut sheet = GrayImage::new(400, 500);
        for y in 0..500 {
            for x in 0..400 {
                let row = (y / 30) % 2 == 0;
                sheet.put_pixel(x, y, Luma([if row { 0 } else { 240 }]));
            }
        }
        let (image, angle) = deskew(&DynamicImage::ImageLuma8(sheet));
        assert!(angle.abs() < 0.25, "ровный лист поворачивать нельзя, а угол {angle}");
        assert_eq!(image.width(), 400);
    }

    #[test]
    fn картинка_во_весь_лист_считается_сканом() {
        assert!(covers_page((595.0, 842.0), (595.0, 842.0)));
        assert!(!covers_page((300.0, 400.0), (595.0, 842.0)));
    }
}
