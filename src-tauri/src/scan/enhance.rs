//! Фильтры улучшения отсканированного документа.
//!
//! Три режима покрывают почти всё, ради чего люди сканируют бумагу:
//!
//! * **Цветной документ** — снимок с телефона, где нужно убрать серо-жёлтый фон
//!   стола и тени, но сохранить синюю подпись и круглую печать.
//! * **Чёрно-белый** — плотный текст, который должен быть контрастным и лёгким
//!   по объёму.
//! * **Оттенки серого** — фотографии и графики внутри документа, где важны
//!   полутона.
//!
//! ## Откуда взяты алгоритмы
//!
//! Очистка фона — портированная идея `mzucker/noteshrink`. Наивный подход
//! «всё светлее порога считаем белым» уничтожает бледную печать и подпись
//! шариковой ручкой вместе с фоном. Noteshrink рассуждает иначе: он находит
//! **самый частый цвет** снимка (это и есть бумага) и объявляет передним планом
//! всё, что отличается от него по яркости **или** по насыщенности. Второе
//! условие и спасает цветные элементы: у синей печати яркость может совпадать с
//! бумагой, а насыщенность — никогда.
//!
//! Бинаризация — метод Саувола, тот же, что в `scantailor-advanced`. Глобальный
//! порог (Оцу) на снимке с тенью от руки закрашивает половину страницы чёрным.
//! Саувола считает порог для каждого пикселя по локальным среднему и
//! стандартному отклонению, поэтому тень его не сбивает. Формула
//! `T = m · (1 + k · (s/R − 1))` дополнительно учитывает разброс: на пустой
//! бумаге разброс мал, порог опускается, и фон не «зашумляется» точками.

use std::collections::VecDeque;

use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Режимы
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ScanFilter {
    /// Ничего не менять.
    #[default]
    Original,
    /// Очистка фона с сохранением цветных элементов.
    MagicColor,
    /// Адаптивная бинаризация.
    BlackAndWhite,
    /// Полутона с растяжением контраста.
    Grayscale,
}

impl ScanFilter {
    pub fn label(self) -> &'static str {
        match self {
            ScanFilter::Original => "Оригинал",
            ScanFilter::MagicColor => "Цветной документ",
            ScanFilter::BlackAndWhite => "Чёрно-белый",
            ScanFilter::Grayscale => "Оттенки серого",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhanceOptions {
    #[serde(default)]
    pub filter: ScanFilter,
    /// Число цветов в палитре для режима «Цветной документ».
    #[serde(default = "default_palette_size")]
    pub palette_size: usize,
    /// Порог по яркости, доля 0…1: насколько пиксель должен отличаться от
    /// бумаги, чтобы считаться содержимым.
    #[serde(default = "default_value_threshold")]
    pub value_threshold: f32,
    /// Порог по насыщенности — он и спасает цветные печати.
    #[serde(default = "default_saturation_threshold")]
    pub saturation_threshold: f32,
    /// Поднимать насыщенность палитры: подпись и печать становятся сочнее.
    #[serde(default = "yes")]
    pub saturate: bool,
    /// Сила бинаризации: меньше — жирнее буквы, больше — тоньше и чище фон.
    #[serde(default = "default_sauvola_k")]
    pub binarization_strength: f32,
}

fn default_palette_size() -> usize {
    8
}
fn default_value_threshold() -> f32 {
    0.25
}
fn default_saturation_threshold() -> f32 {
    0.20
}
fn default_sauvola_k() -> f32 {
    0.20
}
fn yes() -> bool {
    true
}

/// Значения по умолчанию задаются явно: производный `Default` не читает
/// атрибуты `#[serde(default = "…")]` и обнулил бы пороги.
impl Default for EnhanceOptions {
    fn default() -> Self {
        EnhanceOptions {
            filter: ScanFilter::default(),
            palette_size: default_palette_size(),
            value_threshold: default_value_threshold(),
            saturation_threshold: default_saturation_threshold(),
            saturate: true,
            binarization_strength: default_sauvola_k(),
        }
    }
}

/// Применяет выбранный фильтр.
pub fn apply(image: &DynamicImage, options: &EnhanceOptions) -> DynamicImage {
    match options.filter {
        ScanFilter::Original => image.clone(),
        ScanFilter::MagicColor => DynamicImage::ImageRgb8(magic_color(&image.to_rgb8(), options)),
        ScanFilter::BlackAndWhite => {
            DynamicImage::ImageLuma8(sauvola(&image.to_luma8(), options.binarization_strength))
        }
        ScanFilter::Grayscale => DynamicImage::ImageLuma8(normalize_gray(&image.to_luma8())),
    }
}

// ---------------------------------------------------------------------------
// Цветовое пространство
// ---------------------------------------------------------------------------

/// Насыщенность и яркость по модели HSV, обе в диапазоне 0…1.
///
/// Полное преобразование в HSV не нужно: тон не участвует в решении «фон или
/// содержимое», а его вычисление — самая дорогая часть.
fn saturation_value(pixel: &Rgb<u8>) -> (f32, f32) {
    let r = pixel.0[0] as f32 / 255.0;
    let g = pixel.0[1] as f32 / 255.0;
    let b = pixel.0[2] as f32 / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);

    let value = max;
    let saturation = if max <= f32::EPSILON {
        0.0
    } else {
        (max - min) / max
    };
    (saturation, value)
}

// ---------------------------------------------------------------------------
// Очистка фона с сохранением цвета
// ---------------------------------------------------------------------------

/// Находит цвет бумаги.
///
/// Берём самый частый цвет, огрубив каждый канал до 6 бит. Без огрубления шум
/// матрицы размазал бы бумагу по тысячам чуть различающихся оттенков, и никакой
/// «самый частый» не выделился бы. Шести бит достаточно: 262 144 корзины при
/// сотнях тысяч пикселей дают устойчивый максимум.
fn background_colour(samples: &[Rgb<u8>]) -> Rgb<u8> {
    use std::collections::HashMap;

    let mut histogram: HashMap<u32, (u32, [u32; 3])> = HashMap::new();
    for pixel in samples {
        let key = ((pixel.0[0] as u32 >> 2) << 12)
            | ((pixel.0[1] as u32 >> 2) << 6)
            | (pixel.0[2] as u32 >> 2);
        let entry = histogram.entry(key).or_insert((0, [0, 0, 0]));
        entry.0 += 1;
        entry.1[0] += pixel.0[0] as u32;
        entry.1[1] += pixel.0[1] as u32;
        entry.1[2] += pixel.0[2] as u32;
    }

    match histogram.into_iter().max_by_key(|(_, (count, _))| *count) {
        // Возвращаем средний цвет корзины, а не её центр: так точнее.
        Some((_, (count, sums))) => Rgb([
            (sums[0] / count) as u8,
            (sums[1] / count) as u8,
            (sums[2] / count) as u8,
        ]),
        None => Rgb([255, 255, 255]),
    }
}

/// Берёт выборку пикселей с равномерным шагом.
///
/// Шаг, а не случайный выбор: результат становится воспроизводимым, а на
/// естественных изображениях равномерная решётка покрывает кадр не хуже
/// случайной.
fn sample_pixels(image: &RgbImage, target: usize) -> Vec<Rgb<u8>> {
    let total = (image.width() as usize) * (image.height() as usize);
    if total == 0 {
        return Vec::new();
    }
    let stride = (total / target.max(1)).max(1);
    image
        .pixels()
        .step_by(stride)
        .copied()
        .collect()
}

/// Кластеризация методом k-средних.
///
/// Начальные центры выбираются по принципу k-means++: каждый следующий берётся
/// тем вероятнее, чем дальше он от уже выбранных. Случайная инициализация на
/// документах регулярно схлопывала два центра в один оттенок чёрного, оставляя
/// цветные элементы без своего кластера.
fn kmeans(samples: &[Rgb<u8>], k: usize, iterations: usize) -> Vec<Rgb<u8>> {
    if samples.is_empty() || k == 0 {
        return Vec::new();
    }
    let k = k.min(samples.len());

    let distance = |a: &Rgb<u8>, b: &[f32; 3]| -> f32 {
        let dr = a.0[0] as f32 - b[0];
        let dg = a.0[1] as f32 - b[1];
        let db = a.0[2] as f32 - b[2];
        dr * dr + dg * dg + db * db
    };

    let mut centres: Vec<[f32; 3]> = Vec::with_capacity(k);
    centres.push([
        samples[0].0[0] as f32,
        samples[0].0[1] as f32,
        samples[0].0[2] as f32,
    ]);

    while centres.len() < k {
        // Следующий центр — точка, наиболее удалённая от всех уже выбранных.
        let mut best_index = 0;
        let mut best_distance = -1.0;
        for (i, sample) in samples.iter().enumerate() {
            let nearest = centres
                .iter()
                .map(|c| distance(sample, c))
                .fold(f32::MAX, f32::min);
            if nearest > best_distance {
                best_distance = nearest;
                best_index = i;
            }
        }
        if best_distance <= 0.0 {
            break; // все оставшиеся точки совпадают с уже выбранными
        }
        centres.push([
            samples[best_index].0[0] as f32,
            samples[best_index].0[1] as f32,
            samples[best_index].0[2] as f32,
        ]);
    }

    for _ in 0..iterations {
        let mut sums = vec![[0.0f64; 3]; centres.len()];
        let mut counts = vec![0u32; centres.len()];

        for sample in samples {
            let mut best = 0;
            let mut best_distance = f32::MAX;
            for (i, centre) in centres.iter().enumerate() {
                let d = distance(sample, centre);
                if d < best_distance {
                    best_distance = d;
                    best = i;
                }
            }
            counts[best] += 1;
            sums[best][0] += sample.0[0] as f64;
            sums[best][1] += sample.0[1] as f64;
            sums[best][2] += sample.0[2] as f64;
        }

        let mut moved = false;
        for i in 0..centres.len() {
            if counts[i] == 0 {
                continue; // пустой кластер оставляем на месте
            }
            let n = counts[i] as f64;
            let next = [
                (sums[i][0] / n) as f32,
                (sums[i][1] / n) as f32,
                (sums[i][2] / n) as f32,
            ];
            if (next[0] - centres[i][0]).abs() > 0.5
                || (next[1] - centres[i][1]).abs() > 0.5
                || (next[2] - centres[i][2]).abs() > 0.5
            {
                moved = true;
            }
            centres[i] = next;
        }
        // Центры перестали двигаться — дальше повторять нечего.
        if !moved {
            break;
        }
    }

    centres
        .into_iter()
        .map(|c| {
            Rgb([
                c[0].clamp(0.0, 255.0) as u8,
                c[1].clamp(0.0, 255.0) as u8,
                c[2].clamp(0.0, 255.0) as u8,
            ])
        })
        .collect()
}

/// Поднимает насыщенность палитры — **всей разом**, одним преобразованием.
///
/// Здесь была ошибка, из-за которой «Цветной документ» выдавал синий лист.
/// Каждый цвет растягивался по своим каналам отдельно: из цвета брались его
/// собственные минимум и максимум, и разброс раздвигался до полного диапазона.
/// Тон при этом не сохраняется вовсе. Почти серый текст `[40, 42, 60]`
/// превращался в `[0, 8, 255]` — чистый синий; а поскольку в палитре
/// документа преобладают тёмные, почти нейтральные тона с крошечным
/// перекосом, каждый из них выкручивался до предельной насыщенности этого
/// перекоса, и синел весь лист сразу.
///
/// В `noteshrink`, откуда взят приём, минимум и максимум считаются **по всей
/// палитре сразу**, по всем каналам всех цветов, и одно и то же линейное
/// преобразование применяется ко всем. Соотношения каналов внутри цвета не
/// меняются — меняется только общий размах, а вместе с ним насыщенность.
/// Серое остаётся серым, синее становится сочнее.
fn saturate_palette(palette: &mut [Rgb<u8>]) {
    let mut low = u8::MAX;
    let mut high = u8::MIN;
    for colour in palette.iter() {
        for channel in colour.0 {
            low = low.min(channel);
            high = high.max(channel);
        }
    }

    // Палитра в один оттенок: растягивать нечего, а делить пришлось бы на ноль.
    let span = high.saturating_sub(low);
    if span < 8 {
        return;
    }

    let scale = 255.0 / span as f32;
    for colour in palette.iter_mut() {
        for channel in colour.0.iter_mut() {
            *channel = (channel.saturating_sub(low) as f32 * scale).clamp(0.0, 255.0) as u8;
        }
    }
}

pub fn magic_color(image: &RgbImage, options: &EnhanceOptions) -> RgbImage {
    let samples = sample_pixels(image, 20_000);
    if samples.is_empty() {
        return image.clone();
    }

    let background = background_colour(&samples);
    let (bg_saturation, bg_value) = saturation_value(&background);

    // Передний план — всё, что отличается от бумаги по яркости ИЛИ по
    // насыщенности. Именно «или»: бледная синяя печать может совпадать с
    // бумагой по яркости и отличаться только цветом.
    let is_foreground = |pixel: &Rgb<u8>| {
        let (saturation, value) = saturation_value(pixel);
        (value - bg_value).abs() > options.value_threshold
            || (saturation - bg_saturation).abs() > options.saturation_threshold
    };

    let foreground: Vec<Rgb<u8>> = samples.iter().copied().filter(is_foreground).collect();

    // Нечего чистить — снимок и так однороден.
    if foreground.len() < 16 {
        return image.clone();
    }

    let palette_size = options.palette_size.clamp(2, 32);
    let mut palette = kmeans(&foreground, palette_size.saturating_sub(1), 32);
    if options.saturate {
        saturate_palette(&mut palette);
    }
    if palette.is_empty() {
        return image.clone();
    }

    let white = Rgb([255u8, 255, 255]);
    let mut out = RgbImage::new(image.width(), image.height());

    for (x, y, pixel) in image.enumerate_pixels() {
        if !is_foreground(pixel) {
            // Бумага становится идеально белой: именно за этим фильтр и нужен.
            out.put_pixel(x, y, white);
            continue;
        }
        let mut best = palette[0];
        let mut best_distance = i32::MAX;
        for candidate in &palette {
            let dr = pixel.0[0] as i32 - candidate.0[0] as i32;
            let dg = pixel.0[1] as i32 - candidate.0[1] as i32;
            let db = pixel.0[2] as i32 - candidate.0[2] as i32;
            let distance = dr * dr + dg * dg + db * db;
            if distance < best_distance {
                best_distance = distance;
                best = *candidate;
            }
        }
        out.put_pixel(x, y, best);
    }

    out
}

// ---------------------------------------------------------------------------
// Адаптивная бинаризация
// ---------------------------------------------------------------------------

/// Суммы в окне — скользящим окном, без интегральных карт.
///
/// Прежде считались две таблицы на весь кадр: суммы и суммы квадратов, обе по
/// `u64`. На снимке в 12 мегапикселей это 192 МБ — столько же, сколько весит
/// сам снимок, и бинаризация страницы съедала столько памяти, сколько её
/// обработка.
///
/// Теперь суммы считаются полосами: по строке — горизонтальная сумма в окне,
/// по столбцам — вертикальная. Накопление идёт по столбцам, а хранятся
/// только строки, попадающие в окно: при радиусе в шестьдесят пикселей это
/// сто двадцать одна строка вместо всех трёх тысяч.
///
/// Числа помещаются в `u32`: в окне не больше 14641 пикселя, значит сумма
/// квадратов в нём меньше миллиарда.
struct WindowSums<'a> {
    image: &'a GrayImage,
    radius: usize,
    /// Строки, попадающие в окно: номер и горизонтальные суммы в них.
    ring: VecDeque<(usize, Vec<u32>, Vec<u32>)>,
    /// Накопленные по столбцам вертикальные суммы.
    sum: Vec<u32>,
    squares: Vec<u32>,
    /// Следующая строка, которую ещё не считали.
    next_row: usize,
}

impl<'a> WindowSums<'a> {
    fn new(image: &'a GrayImage, radius: usize) -> WindowSums<'a> {
        let width = image.width() as usize;
        WindowSums {
            image,
            radius,
            ring: VecDeque::new(),
            sum: vec![0u32; width],
            squares: vec![0u32; width],
            next_row: 0,
        }
    }

    /// Горизонтальные суммы в окне одной строки.
    ///
    /// Окно у края кадра обрезается: слева и справа столько пикселей, сколько
    /// есть, — иначе на полях страницы среднее считалось бы по другой
    /// площади, чем в середине.
    fn row_sums(&self, y: usize) -> (Vec<u32>, Vec<u32>) {
        let width = self.image.width() as usize;
        let radius = self.radius;
        // Буфер картинки упакован: строки идут подряд, без выравнивания.
        let raw = self.image.as_raw();
        let row = &raw[y * width..(y + 1) * width];
        let mut sums = vec![0u32; width];
        let mut squares = vec![0u32; width];

        let mut running = 0u32;
        let mut running_squares = 0u32;
        for index in 0..=radius.min(width.saturating_sub(1)) {
            let value = row[index] as u32;
            running += value;
            running_squares += value * value;
        }
        for x in 0..width {
            if x > 0 {
                let add = x + radius;
                if add < width {
                    let value = row[add] as u32;
                    running += value;
                    running_squares += value * value;
                }
                if x > radius {
                    let remove = x - radius - 1;
                    let value = row[remove] as u32;
                    running -= value;
                    running_squares -= value * value;
                }
            }
            sums[x] = running;
            squares[x] = running_squares;
        }
        (sums, squares)
    }

    fn push_row(&mut self, y: usize) {
        let (sums, squares) = self.row_sums(y);
        for x in 0..self.sum.len() {
            self.sum[x] += sums[x];
            self.squares[x] += squares[x];
        }
        self.ring.push_back((y, sums, squares));
    }

    fn remove_row(&mut self) {
        if let Some((_, sums, squares)) = self.ring.pop_front() {
            for x in 0..self.sum.len() {
                self.sum[x] -= sums[x];
                self.squares[x] -= squares[x];
            }
        }
    }

    /// Готовит накопленные суммы для строки `y`.
    fn prepare(&mut self, y: usize) {
        let height = self.image.height() as usize;
        let bottom = (y + self.radius).min(height.saturating_sub(1));
        while self.next_row <= bottom {
            self.push_row(self.next_row);
            self.next_row += 1;
        }
        let top = y.saturating_sub(self.radius);
        while self.ring.front().is_some_and(|(index, _, _)| *index < top) {
            self.remove_row();
        }
    }

    /// Сумма и сумма квадратов в окне, центрированном на (`x`, `y`).
    ///
    /// Окно у края обрезается по кадру — так же, как в integral-карте.
    fn window(&self, x: usize, y: usize) -> (u32, u32, u32) {
        let width = self.image.width() as usize;
        let height = self.image.height() as usize;
        let x0 = x.saturating_sub(self.radius);
        let x1 = (x + self.radius).min(width.saturating_sub(1));
        let y0 = y.saturating_sub(self.radius);
        let y1 = (y + self.radius).min(height.saturating_sub(1));
        let area = ((x1 - x0 + 1) * (y1 - y0 + 1)) as u32;
        (self.sum[x], self.squares[x], area.max(1))
    }
}

/// Бинаризация методом Саувола.
///
/// Порог для каждого пикселя: `T = m · (1 + k · (s / R − 1))`, где `m` и `s` —
/// среднее и стандартное отклонение в окне, `R = 128` — половина диапазона
/// яркостей. На однородном участке (пустая бумага) `s` близко к нулю, порог
/// уходит ниже среднего, и фон остаётся чистым. Там, где есть текст, разброс
/// велик, порог поднимается — буквы уверенно уходят в чёрное.
pub fn sauvola(image: &GrayImage, k: f32) -> GrayImage {
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return image.clone();
    }

    // Окно должно охватывать несколько строк текста, иначе метод примет
    // внутренность толстой буквы за фон и выест её середину.
    //
    // Радиус ограничен шестьюдесятью: от него зависит, помещаются ли суммы
    // в `u32` (см. [`WindowSums`]).
    let radius = ((width.min(height) / 24).max(7).min(60)) as usize;
    let k = k.clamp(0.02, 0.6);
    const R: f32 = 128.0;

    let mut sums = WindowSums::new(image, radius);
    let mut out = GrayImage::new(width, height);

    for y in 0..height as usize {
        sums.prepare(y);
        for x in 0..width as usize {
            let (sum, squares, area) = sums.window(x, y);
            let mean = sum as f32 / area as f32;
            let variance = (squares as f32 / area as f32) - mean * mean;
            let deviation = variance.max(0.0).sqrt();

            let threshold = mean * (1.0 + k * (deviation / R - 1.0));
            let value = image.get_pixel(x as u32, y as u32).0[0] as f32;
            out.put_pixel(
                x as u32,
                y as u32,
                Luma([if value > threshold { 255 } else { 0 }]),
            );
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Полутона
// ---------------------------------------------------------------------------

/// Растягивает контраст полутонового изображения.
///
/// Границы диапазона берутся не по крайним пикселям, а по процентилям:
/// единственная чёрная пылинка или блик от лампы иначе задали бы границы, и
/// растяжение не дало бы ничего.
pub fn normalize_gray(image: &GrayImage) -> GrayImage {
    let mut histogram = [0u32; 256];
    for pixel in image.pixels() {
        histogram[pixel.0[0] as usize] += 1;
    }

    let total: u32 = histogram.iter().sum();
    if total == 0 {
        return image.clone();
    }
    let cut = (total as f32 * 0.005) as u32;

    let mut accumulated = 0;
    let mut low = 0u8;
    for (value, count) in histogram.iter().enumerate() {
        accumulated += count;
        if accumulated > cut {
            low = value as u8;
            break;
        }
    }

    accumulated = 0;
    let mut high = 255u8;
    for (value, count) in histogram.iter().enumerate().rev() {
        accumulated += count;
        if accumulated > cut {
            high = value as u8;
            break;
        }
    }

    if high <= low + 4 {
        return image.clone(); // растягивать нечего
    }

    let span = (high - low) as f32;
    let mut out = GrayImage::new(image.width(), image.height());
    for (x, y, pixel) in image.enumerate_pixels() {
        let value = (pixel.0[0].saturating_sub(low)) as f32 / span * 255.0;
        out.put_pixel(x, y, Luma([value.clamp(0.0, 255.0) as u8]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_detection_finds_the_paper() {
        // Бумага цвета слоновой кости плюс немного тёмного текста.
        let mut samples = vec![Rgb([238u8, 234, 226]); 900];
        samples.extend(vec![Rgb([20u8, 20, 22]); 100]);

        let background = background_colour(&samples);
        assert!(background.0[0] > 200, "фоном должна стать бумага: {background:?}");
    }

    #[test]
    fn magic_color_whitens_paper_and_keeps_a_blue_stamp() {
        let mut canvas = RgbImage::from_pixel(200, 200, Rgb([226u8, 220, 205])); // сероватая бумага
        // Синяя печать: по яркости близка к бумаге, отличается насыщенностью.
        for y in 60..140 {
            for x in 60..140 {
                canvas.put_pixel(x, y, Rgb([40u8, 70, 190]));
            }
        }
        // Чёрный текст.
        for y in 20..30 {
            for x in 20..180 {
                canvas.put_pixel(x, y, Rgb([25u8, 25, 25]));
            }
        }

        let result = magic_color(&canvas, &EnhanceOptions::default());

        // Фон обязан стать белым.
        let paper = result.get_pixel(180, 180);
        assert_eq!(paper.0, [255, 255, 255], "бумага должна побелеть");

        // Печать обязана остаться синей, а не исчезнуть вместе с фоном.
        let stamp = result.get_pixel(100, 100);
        assert!(
            stamp.0[2] > stamp.0[0] && stamp.0[2] > 100,
            "синяя печать должна сохраниться, получили {stamp:?}"
        );

        // Текст обязан остаться тёмным.
        let text = result.get_pixel(100, 25);
        assert!(text.0[0] < 120, "текст должен остаться тёмным, получили {text:?}");

        // …и остаться **серым**. Ровно этой проверки не хватало, когда фильтр
        // синил весь лист: прежний тест смотрел только на печать и на яркость
        // текста, а перекос каналов на почти нейтральном цвете не ловил никто.
        let spread = text.0.iter().max().unwrap() - text.0.iter().min().unwrap();
        assert!(
            spread < 40,
            "текст обязан остаться нейтральным, получили {text:?} с разбросом {spread}"
        );
    }

    /// Палитра насыщается целиком, а не каждый цвет сам по себе.
    #[test]
    fn saturation_keeps_neutral_colours_neutral() {
        // Тёмный текст с еле заметным холодным отливом и сочная синяя печать —
        // типичная пара из настоящего снимка.
        let mut palette = vec![Rgb([40u8, 42, 60]), Rgb([30u8, 60, 200]), Rgb([210u8, 205, 195])];
        saturate_palette(&mut palette);

        let text = palette[0];
        let spread = text.0.iter().max().unwrap() - text.0.iter().min().unwrap();
        assert!(
            spread < 40,
            "почти серый цвет не должен становиться цветным, получили {text:?}"
        );

        let stamp = palette[1];
        assert!(
            stamp.0[2] > stamp.0[0] + 60,
            "синева печати должна сохраниться, получили {stamp:?}"
        );
    }

    /// Суммы в окне должны совпадать с прямым счётом: иначе на полях страницы,
    /// где окно обрезается краем кадра, среднее считалось бы не по той
    /// площади, что в середине, и порог на полях уезжал бы.
    #[test]
    fn the_window_sums_match_a_direct_count() {
        let mut page = GrayImage::new(37, 29);
        for y in 0..29u32 {
            for x in 0..37u32 {
                page.put_pixel(x, y, Luma([((x * 7 + y * 13) % 256) as u8]));
            }
        }
        let radius = 5;
        let mut sums = WindowSums::new(&page, radius);
        for y in 0..29usize {
            sums.prepare(y);
            for x in 0..37usize {
                let (sum, squares, area) = sums.window(x, y);
                let x0 = x.saturating_sub(radius);
                let x1 = (x + radius).min(36);
                let y0 = y.saturating_sub(radius);
                let y1 = (y + radius).min(28);
                let mut expected = 0u32;
                let mut expected_squares = 0u32;
                for yy in y0..=y1 {
                    for xx in x0..=x1 {
                        let value = page.get_pixel(xx as u32, yy as u32).0[0] as u32;
                        expected += value;
                        expected_squares += value * value;
                    }
                }
                assert_eq!(sum, expected, "сумма в ({x}, {y})");
                assert_eq!(squares, expected_squares, "сумма квадратов в ({x}, {y})");
                assert_eq!(area, ((x1 - x0 + 1) * (y1 - y0 + 1)) as u32, "площадь");
            }
        }
    }

    #[test]
    fn sauvola_survives_a_shadow_across_the_page() {
        // Страница с плавным затемнением слева направо и тёмными штрихами.
        let mut page = GrayImage::new(300, 300);
        for y in 0..300 {
            for x in 0..300 {
                // Тень: слева 90, справа 250.
                let background = 90 + (x as u32 * 160 / 300);
                page.put_pixel(x, y, Luma([background as u8]));
            }
        }
        // Штрихи «текста»: заметно темнее локального фона.
        for y in (40..260).step_by(30) {
            for x in 20..280 {
                let background = 90 + (x as u32 * 160 / 300);
                let ink = background.saturating_sub(70);
                page.put_pixel(x, y, Luma([ink as u8]));
                page.put_pixel(x, y + 1, Luma([ink as u8]));
            }
        }

        let binary = sauvola(&page, 0.2);

        // Фон должен остаться белым по обе стороны тени — глобальный порог
        // здесь закрасил бы левую половину целиком.
        assert_eq!(binary.get_pixel(10, 10).0[0], 255, "светлый угол");
        assert_eq!(binary.get_pixel(290, 290).0[0], 255, "тёмный угол");

        // Штрихи должны стать чёрными и слева, и справа.
        assert_eq!(binary.get_pixel(30, 40).0[0], 0, "штрих в тени");
        assert_eq!(binary.get_pixel(270, 40).0[0], 0, "штрих на свету");
    }

    #[test]
    fn grayscale_normalisation_stretches_the_range() {
        // Вялый снимок: весь диапазон зажат между 100 и 150.
        let mut flat = GrayImage::new(100, 100);
        for (x, _y, pixel) in flat.enumerate_pixels_mut() {
            *pixel = Luma([(100 + x / 2) as u8]);
        }

        let result = normalize_gray(&flat);
        let values: Vec<u8> = result.pixels().map(|p| p.0[0]).collect();
        let min = *values.iter().min().unwrap();
        let max = *values.iter().max().unwrap();

        assert!(min < 20, "тёмный край должен уйти к нулю, получили {min}");
        assert!(max > 235, "светлый край должен уйти к 255, получили {max}");
    }

    #[test]
    fn kmeans_separates_distinct_colours() {
        let mut samples = vec![Rgb([250u8, 20, 20]); 100];
        samples.extend(vec![Rgb([20u8, 250, 20]); 100]);
        samples.extend(vec![Rgb([20u8, 20, 250]); 100]);

        let palette = kmeans(&samples, 3, 20);
        assert_eq!(palette.len(), 3);

        // Каждый исходный цвет должен найти близкий центр.
        for target in [Rgb([250u8, 20, 20]), Rgb([20u8, 250, 20]), Rgb([20u8, 20, 250])] {
            let nearest = palette
                .iter()
                .map(|c| {
                    (c.0[0] as i32 - target.0[0] as i32).pow(2)
                        + (c.0[1] as i32 - target.0[1] as i32).pow(2)
                        + (c.0[2] as i32 - target.0[2] as i32).pow(2)
                })
                .min()
                .unwrap();
            assert!(nearest < 900, "цвет {target:?} не нашёл своего центра");
        }
    }
}
