//! Выпрямление изогнутого листа.
//!
//! ## Что это чинит
//!
//! Лист, снятый с телефона или вынутый из книги, часто изогнут: уголки
//! приподняты, середина лежит ниже. Перспективу такое искажение не убирает —
//! гомография выпрямляет только плоскость, — и строки на странице идут дугой.
//! Для распознавания это почти то же самое, что перекос: движок, ищущий
//! прямые строки, на дуге находит меньше перепадов и читает хуже.
//!
//! ## Как изгиб ищется
//!
//! Классический приём — положение базовой линии строки текста. У прямой строки
//! базовая линия прямая; у изогнутой она прогибается. Изгиб и есть отклонение
//! базовой линии от её собственной хорды.
//!
//! Слева направо строка делится на блоки, и в каждом блоке берётся медиана
//! положения чернил: медиана, а не среднее, потому что выносные элементы
//! букв (й, ц, щ) тянут среднее вниз, а базовая линия у всех букв одна.
//! По блокам строится прямая наименьших квадратов, и разность «наблюдённое
//! минус прямая» и есть прогиб этой строки. Прогибы всех строк усредняются:
//! у листа, загнутого одинаково, они совпадают, а шум отдельных строк гасится.
//!
//! Второй компонент — поворот листа вокруг вертикальной оси: строки, стоящие
//! выше, сдвинуты вбок относительно нижних. Он ищется по центру масс строк:
//! центр каждой строки сравнивается с общей прямой, и отклонение от неё и есть
//! сдвиг. Этот компонент включается только если он заметен, — иначе шум
//! превратит прямые строки в кривые.
//!
//! ## Почему это не нейросеть
//!
//! Нейросетевое выпрямление точнее на тяжёлых изгибах, но требует модели.
//! Здесь всё считается само: метод работает офлайн, без загрузок, и потому
//! остаётся основным. Модель выпрямления — необязательное улучшение
//! (см. [`crate::ai::contract::Contract::Dewarp`]), а не условие работы.
//!
//! ## Чего модуль не делает
//!
//! Он не выпрямляет перспективу и не ищет край листа — этим занимаются
//! [`super::detect`] и [`super::geometry`]. Он только снимает прогиб уже
//! найденного и обрезанного листа.

use image::{DynamicImage, GrayImage, Rgb, RgbImage};

use super::geometry::downscale_gray;

/// Сторона уменьшенной копии, на которой ищется изгиб.
///
/// 1200 пикселей хватает с запасом: прогиб базовой линии — медленная
/// величина, её характерный масштаб — десятки пикселей, а не единицы.
const WORKING_SIDE: u32 = 1200;

/// Минимальный изгиб, ради которого выпрямлять вообще имеет смысл.
///
/// Доля высоты листа. Полпроцента — это примерно две строки текста на листе
/// A4. Изгиб такой величины глазом не виден, а выпрямление всё равно размывает
/// текст интерполяцией.
const MIN_CURVATURE: f32 = 0.005;

/// Блоков по ширине, в которых считается положение базовой линии.
const COLUMNS: usize = 24;

/// Минимальная доля чернил в строке, при которой строка считается текстовой.
const MIN_LINE_INK: f32 = 0.01;

/// Разрыв между полосами, который считается частью той же строки.
const LINE_GAP: f32 = 0.010;

/// Наибольшая высота полосы, при которой она ещё считается строкой текста.
///
/// Полоса выше — не строка, а абзац или картинка: медиана её чернил не
/// говорит ничего о базовой линии.
const MAX_LINE_HEIGHT: f32 = 0.08;

/// Минимальное число строк, без которых изгиб искать не по чему.
const MIN_LINES: usize = 3;

/// Что удалось понять про изгиб листа.
#[derive(Debug, Clone, Copy)]
pub struct DewarpReport {
    /// Максимальный вертикальный прогиб, доля высоты листа.
    pub vertical: f32,
    /// Максимальный горизонтальный сдвиг, доля ширины листа.
    pub horizontal: f32,
    /// Выпрямляли ли вообще.
    pub applied: bool,
}

/// Полоса текста: строки, слипшиеся в одну.
struct Line {
    top: usize,
    bottom: usize,
}

/// Выпрямляет изогнутый лист.
///
/// Возвращает `None`, когда изгиба нет или он слишком мал: трогать картинку
/// незачем, а лишняя интерполяция только размывает текст.
pub fn dewarp(image: &DynamicImage) -> Option<(DynamicImage, DewarpReport)> {
    let gray = image.to_luma8();
    let working = downscale_gray(&gray, WORKING_SIDE);
    let (width, height) = working.dimensions();
    if width < 64 || height < 64 {
        return None;
    }

    let ink = ink_mask(&working);
    // Число строк и поле прогиба считаются по полосам чернил в столбцах:
    // в проекции на строку изогнутые строки сливаются, и по ней их не
    // различить — страница выглядит сплошным блоком текста.
    let Some(vertical) = vertical_field(&ink, width) else {
        return None;
    };

    // Боковой сдвиг измеряется по полосам проекции: он отвечает за поворот
    // листа вокруг вертикальной оси, и строка здесь нужна целиком.
    let horizontal = horizontal_field(&ink, width, height, &text_lines(&ink, width, height));

    // Величины — в пикселях уменьшенной копии; в отчёт идут в долях листа,
    // чтобы оценивать прогиб независимо от разрешения снимка.
    let vertical_ratio = peak(&vertical) / height as f32;
    let horizontal_ratio = peak(&horizontal) / width as f32;

    let straight = vertical_ratio >= MIN_CURVATURE;
    let sideways = horizontal_ratio >= MIN_CURVATURE;
    if !straight && !sideways {
        return None;
    }

    // Пересчёт из уменьшенной копии в исходник: поля заданы в её пикселях.
    let source = image.to_rgb8();
    let (full_width, full_height) = source.dimensions();
    let sx = full_width as f32 / width as f32;
    let sy = full_height as f32 / height as f32;

    let vertical_full = if straight {
        Some(vertical.iter().map(|value| value * sy).collect::<Vec<f32>>())
    } else {
        None
    };
    let horizontal_full = if sideways {
        Some(horizontal.iter().map(|value| value * sx).collect::<Vec<f32>>())
    } else {
        None
    };

    let remapped = remap(
        &source,
        vertical_full.as_deref(),
        horizontal_full.as_deref(),
        sx,
        sy,
    );

    Some((
        DynamicImage::ImageRgb8(remapped),
        DewarpReport {
            vertical: vertical_ratio,
            horizontal: horizontal_ratio,
            applied: true,
        },
    ))
}

/// Наибольшее отклонение поля от нуля.
fn peak(field: &[f32]) -> f32 {
    field
        .iter()
        .fold(0.0f32, |acc, value| acc.max(value.abs()))
}

/// Маска чернил: пиксели темнее порога, отсчитанного от уровня бумаги.
///
/// Порог считается от квантилей яркости, а не от среднего: на странице с
/// фотографией среднее уводит порог в полутон, и половина снимка объявляется
/// текстом.
fn ink_mask(gray: &GrayImage) -> Vec<bool> {
    let mut values: Vec<u8> = gray.pixels().map(|pixel| pixel.0[0]).collect();
    values.sort_unstable();
    let quantile = |q: f32| -> f32 {
        let index = ((values.len() - 1) as f32 * q).round() as usize;
        values[index] as f32
    };
    let paper = quantile(0.90);
    let black = quantile(0.05);
    // Чернило — это всё, что заметно темнее бумаги. Шесть десятых разрыва
    // между бумагой и чернилом отсекают тени и серые подложки.
    let threshold = paper - 0.6 * (paper - black);
    gray.pixels()
        .map(|pixel| (pixel.0[0] as f32) < threshold)
        .collect()
}

/// Полосы текста: строки, слипшиеся в одну.
fn text_lines(ink: &[bool], width: u32, height: u32) -> Vec<Line> {
    let width = width as usize;
    let height = height as usize;
    let threshold = ((width as f32) * MIN_LINE_INK).max(3.0) as usize;
    let gap = ((height as f32) * LINE_GAP).max(2.0) as usize;
    let max_height = ((height as f32) * MAX_LINE_HEIGHT).max(4.0) as usize;

    let mut rows = vec![0usize; height];
    for y in 0..height {
        let mut count = 0usize;
        for x in 0..width {
            if ink[y * width + x] {
                count += 1;
            }
        }
        rows[y] = count;
    }

    let mut lines = Vec::new();
    let mut start: Option<usize> = None;
    let mut last = 0usize;
    for y in 0..height {
        if rows[y] >= threshold {
            if start.is_none() {
                start = Some(y);
            }
            last = y;
        } else if let Some(begin) = start {
            if y - last > gap {
                push_line(&mut lines, begin, last + 1, max_height);
                start = None;
            }
        }
    }
    if let Some(begin) = start {
        push_line(&mut lines, begin, last + 1, max_height);
    }
    lines
}

/// Добавляет полосу, если она похожа на строку текста.
fn push_line(lines: &mut Vec<Line>, top: usize, bottom: usize, max_height: usize) {
    if bottom <= top || bottom - top > max_height {
        return;
    }
    lines.push(Line { top, bottom });
}


/// Отклонения точек от прямой наименьших квадратов — прогиб строки.
fn residuals(samples: &[(f32, f32)]) -> Vec<f32> {
    let count = samples.len() as f32;
    if count < 2.0 {
        return Vec::new();
    }
    let mean_x = samples.iter().map(|s| s.0).sum::<f32>() / count;
    let mean_y = samples.iter().map(|s| s.1).sum::<f32>() / count;
    let mut numerator = 0.0f32;
    let mut denominator = 0.0f32;
    for (x, y) in samples {
        numerator += (x - mean_x) * (y - mean_y);
        denominator += (x - mean_x) * (x - mean_x);
    }
    let slope = if denominator > 1e-6 {
        numerator / denominator
    } else {
        0.0
    };
    let offset = mean_y - slope * mean_x;
    samples
        .iter()
        .map(|(x, y)| y - (slope * x + offset))
        .collect()
}

/// Положение базовых линий в одном блоке столбцов.
///
/// В блоке ищутся полосы чернил — подряд идущие строки, где есть чернило, —
/// и для каждой полосы считается положение базовой линии.
///
/// Полосы ищутся **по вертикали**, а не по горизонтали, и в этом весь смысл:
/// строка, идущая дугой, в проекции на всю высоту страницы сливается с
/// соседними, и строки в ней не различить. В одном столбце дуга остаётся
/// узкой полосой, и видно каждую строку.
fn column_baselines(ink: &[bool], width: usize, left: usize, right: usize) -> Vec<f32> {
    let height = ink.len() / width.max(1);
    let mut counts = vec![0u32; height];
    for y in 0..height {
        let mut count = 0u32;
        for x in left..right {
            if ink[y * width + x] {
                count += 1;
            }
        }
        counts[y] = count;
    }

    let mut baselines = Vec::new();
    let mut start: Option<usize> = None;
    let mut last = 0usize;
    for y in 0..height {
        if counts[y] > 0 {
            if start.is_none() {
                start = Some(y);
            }
            last = y;
        } else if let Some(begin) = start {
            baselines.push(baseline_of(&counts, begin, last + 1));
            start = None;
        }
    }
    if let Some(begin) = start {
        baselines.push(baseline_of(&counts, begin, last + 1));
    }
    baselines
}

/// Положение базовой линии полосы: середина чернил, а не середина полосы.
///
/// Медиана вместо среднего: у букв с выносными элементами (й, ц, щ, р) самая
/// нижняя точка ниже базовой линии, и среднее по строке плывёт вниз тем
/// сильнее, чем больше таких букв в полосе.
fn baseline_of(counts: &[u32], top: usize, bottom: usize) -> f32 {
    let total: u32 = counts[top..bottom].iter().sum();
    if total == 0 {
        return (top + bottom) as f32 / 2.0;
    }
    let mut accumulated = 0u32;
    for (index, count) in counts[top..bottom].iter().enumerate() {
        accumulated += count;
        if accumulated * 2 >= total {
            return (top + index) as f32;
        }
    }
    bottom as f32 - 1.0
}

/// Вертикальный прогиб: смещение строк по высоте в зависимости от столбца.
///
/// Поле задано в пикселях уменьшенной копии и раскрыто на каждый столбец:
/// прогиб меняется медленно, а межблочные переходы лучше сгладить.
///
/// `None` — строк не нашлось: искать прогиб не по чему.
fn vertical_field(ink: &[bool], width: u32) -> Option<Vec<f32>> {
    let width = width as usize;
    let block = (width + COLUMNS - 1) / COLUMNS;

    // Полосы чернил в каждом блоке столбцов.
    let mut per_block: Vec<Vec<f32>> = Vec::with_capacity(COLUMNS);
    for column in 0..COLUMNS {
        let left = column * block;
        let right = ((column + 1) * block).min(width);
        per_block.push(column_baselines(ink, width, left, right));
    }

    // Сколько строк на странице: берём то число полос, которое встречается
    // чаще всего. У блока, где строк больше или меньше (заголовок, картинка,
    // слипшиеся строки), свой счёт, и такой блок в расчёт не идёт.
    let mut counts: Vec<usize> = per_block
        .iter()
        .map(|baselines| baselines.len())
        .filter(|count| *count >= MIN_LINES)
        .collect();
    if counts.is_empty() {
        return None;
    }
    counts.sort_unstable();
    let mut lines = counts[0];
    let mut best_seen = 0usize;
    let mut index = 0usize;
    while index < counts.len() {
        let mut end = index;
        while end < counts.len() && counts[end] == counts[index] {
            end += 1;
        }
        if end - index > best_seen {
            best_seen = end - index;
            lines = counts[index];
        }
        index = end;
    }
    if lines < MIN_LINES {
        return None;
    }

    let mut sums = vec![0.0f32; COLUMNS];
    let mut hits = vec![0u32; COLUMNS];
    for line in 0..lines {
        // Строка — это k-я полоса сверху в каждом блоке: порядок полос
        // сохраняется, даже когда сама строка изогнута.
        let samples: Vec<(f32, f32)> = per_block
            .iter()
            .enumerate()
            .filter(|(_, baselines)| baselines.len() == lines)
            .map(|(column, baselines)| (column as f32, baselines[line]))
            .collect();
        if samples.len() < 4 {
            continue;
        }
        let deviations = residuals(&samples);
        for (index, deviation) in deviations.iter().enumerate() {
            let column = samples[index].0 as usize;
            sums[column] += *deviation;
            hits[column] += 1;
        }
    }

    let mut block_values: Vec<Option<f32>> = sums
        .iter()
        .zip(hits.iter())
        .map(|(sum, hit)| {
            if *hit > 0 {
                Some(sum / *hit as f32)
            } else {
                None
            }
        })
        .collect();
    fill_gaps(&mut block_values);
    let mut blocks: Vec<f32> = block_values
        .iter()
        .map(|value| value.unwrap_or(0.0))
        .collect();
    smooth(&mut blocks, 5);

    let count = width.max(1);
    Some(expand(&blocks, COLUMNS, count))
}

/// Горизонтальный сдвиг: строки, стоящие выше, уехали вбок.
///
/// Оценивается по центру масс строк: центр каждой строки сравнивается с общей
/// прямой, проведённой через центры всех строк, и отклонение от неё есть
/// сдвиг этой строки.
fn horizontal_field(ink: &[bool], width: u32, height: u32, lines: &[Line]) -> Vec<f32> {
    let width = width as usize;
    let height = height as usize;
    let mut centres: Vec<(f32, f32)> = Vec::new();
    let mut sums = vec![0.0f32; height];
    let mut counts = vec![0u32; height];

    for line in lines {
        let mut sum_x = 0.0f64;
        let mut count = 0u64;
        for y in line.top..line.bottom {
            for x in 0..width {
                if ink[y * width + x] {
                    sum_x += x as f64;
                    count += 1;
                }
            }
        }
        if count < 8 {
            continue;
        }
        let centre = (sum_x / count as f64) as f32;
        let middle = (line.top + line.bottom) as f32 / 2.0;
        centres.push((middle, centre));
        let row = (middle as usize).min(height - 1);
        sums[row] += centre;
        counts[row] += 1;
    }

    if centres.len() < MIN_LINES {
        return vec![0.0f32; height];
    }

    // Общая прямая через центры строк: что было бы, если бы лист не был
    // перекручен.
    let deviations = residuals(&centres);
    let mut field = vec![0.0f32; height];
    for (index, deviation) in deviations.iter().enumerate() {
        let row = centres[index].0 as usize;
        field[row.min(height - 1)] = *deviation;
    }

    // Строки не идут подряд, поэтому поле разрежено: сдвиг меняется медленно,
    // и пустые промежутки между строками заполняются соседями.
    fill_gaps_rows(&mut field);
    smooth(&mut field, (height / 40).max(3));
    field
}

/// Заполняет пропуски между известными значениями.
fn fill_gaps(values: &mut [Option<f32>]) {
    let known: Vec<usize> = (0..values.len())
        .filter(|index| values[*index].is_some())
        .collect();
    if known.is_empty() {
        for value in values.iter_mut() {
            *value = Some(0.0);
        }
        return;
    }
    for position in 0..values.len() {
        if values[position].is_some() {
            continue;
        }
        let previous = known.iter().rev().find(|index| **index < position);
        let next = known.iter().find(|index| **index > position);
        let value = match (previous, next) {
            (Some(left), Some(right)) => {
                let left_value = values[*left].unwrap_or(0.0);
                let right_value = values[*right].unwrap_or(0.0);
                let span = (*right - *left).max(1) as f32;
                left_value + (right_value - left_value) * (position - *left) as f32 / span
            }
            (Some(left), None) => values[*left].unwrap_or(0.0),
            (None, Some(right)) => values[*right].unwrap_or(0.0),
            (None, None) => 0.0,
        };
        values[position] = Some(value);
    }
}

/// Заполняет пропуски в поле, заданном по строкам.
fn fill_gaps_rows(field: &mut [f32]) {
    let mut values: Vec<Option<f32>> = field.iter().map(|value| Some(*value)).collect();
    let zeros: Vec<usize> = (0..field.len())
        .filter(|index| field[*index] == 0.0)
        .collect();
    if zeros.is_empty() {
        return;
    }
    // Нули по краям — это не пропуск, а «здесь сдвига нет».
    for index in zeros {
        let is_edge = index == 0 || index + 1 == field.len();
        if is_edge {
            continue;
        }
        values[index] = None;
    }
    fill_gaps(&mut values);
    for (index, value) in values.iter().enumerate() {
        field[index] = value.unwrap_or(0.0);
    }
}

/// Сглаживает поле скользящим средним.
fn smooth(values: &mut [f32], window: usize) {
    let window = window.max(1);
    if values.len() < window || window < 2 {
        return;
    }
    let half = window / 2;
    let original = values.to_vec();
    for index in 0..values.len() {
        let start = index.saturating_sub(half);
        let end = (index + half + 1).min(original.len());
        let mean = original[start..end].iter().sum::<f32>() / (end - start) as f32;
        values[index] = mean;
    }
}

/// Раскладывает значения по блокам на всю ширину со сглаженным переходом.
fn expand(blocks: &[f32], count_of_blocks: usize, count: usize) -> Vec<f32> {
    if blocks.is_empty() || count == 0 {
        return vec![0.0f32; count];
    }
    let step = count as f32 / count_of_blocks as f32;
    let last = (count_of_blocks - 1) as f32;
    let mut out = vec![0.0f32; count];
    for index in 0..count {
        let centre = (index as f32 + 0.5) / step - 0.5;
        let low = centre.floor().clamp(0.0, last);
        let high = centre.ceil().clamp(0.0, last);
        let weight = centre - low;
        let low_value = blocks[low as usize];
        let high_value = blocks[high as usize];
        out[index] = low_value + (high_value - low_value) * weight;
    }
    out
}

/// Переносит картинку по полю смещений.
fn remap(
    source: &RgbImage,
    vertical: Option<&[f32]>,
    horizontal: Option<&[f32]>,
    scale_x: f32,
    scale_y: f32,
) -> RgbImage {
    let (width, height) = source.dimensions();
    let mut out = RgbImage::new(width, height);
    for y in 0..height {
        let shift_x = match horizontal {
            // Поле задано в столбцах уменьшенной копии, а сдвиг нужен в
            // пикселях исходника: координата переводится делением на
            // увеличение.
            Some(field) => {
                let index = (y as f32 / scale_y) as usize;
                field[index.min(field.len() - 1)]
            }
            None => 0.0,
        };
        for x in 0..width {
            let shift_y = match vertical {
                Some(field) => {
                    let index = (x as f32 / scale_x) as usize;
                    field[index.min(field.len() - 1)]
                }
                None => 0.0,
            };
            // Знак: поле — это отклонение содержимого от прямой, и оно
            // должно уменьшаться. Строка ниже прямой (отклонение вниз)
            // значит, что поднять её на столько-то, то есть брать выше.
            let pixel = sample(source, x as f32 + shift_x, y as f32 + shift_y);
            out.put_pixel(x, y, pixel);
        }
    }
    out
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

/// Сколько строк текста на странице — грубо, по чернильным полосам.
///
/// Грубая оценка, и ей это не мешает: она не знает, что именно написано, ей
/// и не надо. Она отвечает на вопрос «есть ли тут что читать», и полосы чернил
/// годятся для этого лучше, чем распознавание: работают мгновенно и без
/// моделей.
pub fn count_text_lines(gray: &GrayImage) -> usize {
    let (width, height) = gray.dimensions();
    if width < 32 || height < 32 {
        return 0;
    }
    let ink = ink_mask(gray);
    text_lines(&ink, width, height).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Лист с прямыми строками: выпрямлять нечего.
    ///
    /// Проверка на «не сломай то, что не гнуто»: модуль обязан вернуть
    /// `None`, а не перерисовывать страницу заново.
    #[test]
    fn a_straight_page_is_left_alone() {
        let image = straight_page(600, 800);
        assert!(
            dewarp(&DynamicImage::ImageRgb8(image)).is_none(),
            "прямой лист трогать нельзя"
        );
    }

    /// Изогнутый лист обязан стать прямее.
    ///
    /// Страница рисуется с прогибом базовых линий: строки идут дугой, как на
    /// настоящем листе, согнутом пополам. После выпрямления прогиб должен
    /// уменьшиться — иначе модуль делает вид, что работает.
    #[test]
    fn a_bent_page_becomes_straighter() {
        let image = bent_page(600, 800);
        let before = bow_depth(&image);
        let (straight, report) = dewarp(&DynamicImage::ImageRgb8(image)).expect("лист изогнут");
        let after = bow_depth(&straight.to_rgb8());

        assert!(
            after < before * 0.6,
            "прогиб не уменьшился: было {before:.1}, стало {after:.1}"
        );
        assert!(report.applied);
        assert!(report.vertical > 0.0, "вертикальный прогиб должен быть найден");
    }

    /// Страница без текста: изгиба нет, трогать нечего.
    ///
    /// Пустой лист — частый случай (обложка, пустая страница), и выпрямление
    /// не должно ни искать на нём строк, ни перерисовывать его заново.
    #[test]
    fn a_blank_page_is_left_alone() {
        let image = RgbImage::from_pixel(400, 600, image::Rgb([245u8, 243, 238]));
        assert!(dewarp(&DynamicImage::ImageRgb8(image)).is_none());
    }

    /// Прямые строки текста.
    fn straight_page(width: u32, height: u32) -> RgbImage {
        let mut image = RgbImage::from_pixel(width, height, image::Rgb([245u8, 243, 238]));
        for block in 0..14u32 {
            let top = 80 + block * 40;
            for x in 60..(width - 60) {
                for dy in 0..3 {
                    if top + dy < height {
                        image.put_pixel(x, top + dy, image::Rgb([30u8, 30, 35]));
                    }
                }
            }
        }
        image
    }

    /// Строки, прогибающиеся дугой: как лист, согнутый пополам.
    fn bent_page(width: u32, height: u32) -> RgbImage {
        let mut image = RgbImage::from_pixel(width, height, image::Rgb([245u8, 243, 238]));
        for block in 0..14u32 {
            let base = 80 + block * 40;
            for x in 60..(width - 60) {
                // Прогиб: середина страницы ниже краёв.
                let t = (x as f32 - 60.0) / (width as f32 - 120.0);
                let bow = (t * (1.0 - t) * 4.0 * 30.0) as i32;
                let top = base as i32 + bow;
                for dy in 0..3 {
                    let row = top + dy;
                    if row >= 0 && (row as u32) < height {
                        image.put_pixel(x, row as u32, image::Rgb([30u8, 30, 35]));
                    }
                }
            }
        }
        image
    }

    /// Насколько глубоко прогибаются строки: размах положения базовой линии
    /// по столбцам, усреднённый по строкам.
    fn bow_depth(image: &RgbImage) -> f32 {
        let gray = image::imageops::grayscale(image);
        let ink = ink_mask(&gray);
        let width = gray.width() as usize;
        let block = (width + COLUMNS - 1) / COLUMNS;
        let mut per_block: Vec<Vec<f32>> = Vec::new();
        for column in 0..COLUMNS {
            let left = column * block;
            let right = ((column + 1) * block).min(width);
            per_block.push(column_baselines(&ink, width, left, right));
        }
        // Размах базовой линии по столбцам: на прямой странице он нулевой,
        // на изогнутой — величина прогиба.
        let lines = per_block.iter().map(|baselines| baselines.len()).max().unwrap_or(0);
        let mut total = 0.0f32;
        let mut counted = 0usize;
        for line in 0..lines {
            let values: Vec<f32> = per_block
                .iter()
                .filter(|baselines| baselines.len() == lines)
                .map(|baselines| baselines[line])
                .collect();
            if values.len() < 2 {
                continue;
            }
            let low = values.iter().fold(f32::MAX, |acc, v| acc.min(*v));
            let high = values.iter().fold(f32::MIN, |acc, v| acc.max(*v));
            total += high - low;
            counted += 1;
        }
        if counted == 0 {
            return 0.0;
        }
        total / counted as f32
    }
}
