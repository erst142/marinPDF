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

use image::{DynamicImage, GrayImage, Luma, Rgb, RgbImage, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Режимы
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ScanFilter {
    /// Подобрать фильтр по содержимому страницы.
    ///
    /// Решение принимает ядро: по доле цветных элементов, по плотности
    /// текста и по яркости бумаги. Человек выбрал «само» — и получает то,
    /// что подошло этой странице, а не то, что подошло всем остальным.
    Auto,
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
            ScanFilter::Auto => "Авто",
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

/// Результат фильтрации: картинка и фильтр, которым она обработана.
pub struct Filtered {
    /// Картинка после фильтра.
    pub image: DynamicImage,
    /// Фильтр, которым обработана страница.
    ///
    /// Для «Авто» — тот, что выбрался. По нему решается, упаковывать ли
    /// страницу одним битом на пиксель, и решать это надо по факту, а не по
    /// пожеланию человека.
    pub filter: ScanFilter,
}

/// Применяет выбранный фильтр и говорит, какой именно применился.
pub fn apply_filtered(image: &DynamicImage, options: &EnhanceOptions) -> Filtered {
    match options.filter {
        ScanFilter::Original => Filtered {
            image: image.clone(),
            filter: ScanFilter::Original,
        },
        ScanFilter::BlackAndWhite => Filtered {
            image: DynamicImage::ImageLuma8(sauvola(
                &image.to_luma8(),
                options.binarization_strength,
            )),
            filter: ScanFilter::BlackAndWhite,
        },
        ScanFilter::Grayscale => Filtered {
            image: DynamicImage::ImageLuma8(normalize_gray(&image.to_luma8())),
            filter: ScanFilter::Grayscale,
        },
        ScanFilter::MagicColor => {
            let rgb = image.to_rgb8();
            let field = PaperField::estimate(&rgb);
            Filtered {
                image: DynamicImage::ImageRgb8(magic_color_with_field(&rgb, options, &field)),
                filter: ScanFilter::MagicColor,
            }
        }
        ScanFilter::Auto => {
            let rgb = image.to_rgb8();
            let field = PaperField::estimate(&rgb);
            match choose_filter(&field) {
                ScanFilter::MagicColor => Filtered {
                    image: DynamicImage::ImageRgb8(magic_color_with_field(&rgb, options, &field)),
                    filter: ScanFilter::MagicColor,
                },
                ScanFilter::BlackAndWhite => Filtered {
                    image: DynamicImage::ImageLuma8(sauvola(
                        &image.to_luma8(),
                        options.binarization_strength,
                    )),
                    filter: ScanFilter::BlackAndWhite,
                },
                ScanFilter::Grayscale => Filtered {
                    image: DynamicImage::ImageLuma8(normalize_gray(&image.to_luma8())),
                    filter: ScanFilter::Grayscale,
                },
                // Выбиратель возвращает конкретный фильтр, «Авто» сюда не
                // доходит: остаётся подстраховка на случай нового режима.
                ScanFilter::Original | ScanFilter::Auto => Filtered {
                    image: image.clone(),
                    filter: ScanFilter::Original,
                },
            }
        }
    }
}

/// Применяет выбранный фильтр.
pub fn apply(image: &DynamicImage, options: &EnhanceOptions) -> DynamicImage {
    apply_filtered(image, options).image
}

// ---------------------------------------------------------------------------
// Оценка бумаги
// ---------------------------------------------------------------------------

/// Сторона уменьшенной копии, на которой оценивается бумага.
///
/// Поле освещения — крупная структура: тень от руки, перепад от окна и
/// виньетка меняются медленно, на сотнях пикселей. Считать его на полном
/// кадре незачем: на снимке в двенадцать мегапикселей это сотни миллионов
/// обращений к гистограммам, а результат от разрешения не зависит — на
/// уменьшенной копии то же поле, только сглаженное.
const FIELD_SIDE: u32 = 1200;

/// Сторона блока, в котором оценивается бумага, в пикселях уменьшенной копии.
const FIELD_BLOCK: usize = 16;

/// Процентиль, который считается бумагой.
///
/// Девяносто процентов: бумага — самая светлая часть блока, но иногда в
/// блоке есть что-то ещё белое — блеск или бумага поверх картинки.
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

/// Минимальный выигрыш, ради которого выравнивание вообще нужно.
///
/// Бумага светлее 243 уже считается белой: выигрыш в 1,05 раза — это шум.
const MIN_GAIN: f32 = 1.05;

/// Оценка уровня бумаги по сетке блоков.
///
/// Поле нужно нескольким потребителям, и смотрят они на разное:
///
/// * **выравнивание освещения** делит картинку на оценку бумаги: тень от
///   руки и перепад от окна уходят, а тон и цвет остаются;
/// * **«Цветной документ»** сверяется с оценкой *в каждом месте*: полутон
///   тогда не содержимое, а бумага, и отдельным цветом в палитре он не
///   становится;
/// * **«Авто»** решает по оценке, что за страница: текстовая, цветная или
///   тёмная.
///
/// Оценка считается на уменьшенной копии — поле крупное, а считать его на
/// полном кадре дорого. Применяется поле в полном разрешении.
pub struct PaperField {
    /// Уровень бумаги по каналам в каждом блоке.
    level: Vec<[f32; 3]>,
    /// Выигрыш по каналам в каждом блоке: во сколько раз пиксель светлеет.
    gain: Vec<[f32; 3]>,
    /// Уровень бумаги, годный для сравнения с содержимым.
    ///
    /// У блока, занятого сплошной краской, собственный уровень — это цвет
    /// самой краски, и по нему содержимое выглядит как бумага. Здесь у таких
    /// блоков бумага взята у соседей: там она настоящая.
    paper_ref: Vec<[f32; 3]>,
    /// Насыщенность бумаги всего листа.
    page_saturation: u8,
    blocks_x: usize,
    blocks_y: usize,
    /// Доля пикселей с цветом: печать, плашка, цветной текст.
    colored_ratio: f32,
    /// Доля пикселей заметно темнее бумаги: текст и рисунки.
    ink_ratio: f32,
    /// Средняя яркость бумаги.
    paper_luma: f32,
    /// Самая тёмная бумага: во сколько раз она темнее белой.
    max_gain: f32,
}

impl PaperField {
    /// Оценивает бумагу по картинке.
    pub fn estimate(rgb: &RgbImage) -> PaperField {
        let (width, height) = rgb.dimensions();
        // Уменьшенная копия: поле крупное, а считать его на полном кадре
        // дорого — на снимке в двенадцать мегапикселей это сотни миллионов
        // обращений к гистограммам.
        let working = if width.max(height) > FIELD_SIDE {
            let factor = FIELD_SIDE as f32 / width.max(height) as f32;
            image::imageops::resize(
                rgb,
                ((width as f32 * factor).round() as u32).max(1),
                ((height as f32 * factor).round() as u32).max(1),
                image::imageops::FilterType::Triangle,
            )
        } else {
            rgb.clone()
        };
        let (ww, wh) = working.dimensions();
        let blocks_x = (ww as usize).div_ceil(FIELD_BLOCK).max(1);
        let blocks_y = (wh as usize).div_ceil(FIELD_BLOCK).max(1);

        let mut level = vec![[255f32; 3]; blocks_x * blocks_y];
        let mut saturation = vec![0u8; blocks_x * blocks_y];

        for by in 0..blocks_y {
            for bx in 0..blocks_x {
                let x0 = bx * FIELD_BLOCK;
                let y0 = by * FIELD_BLOCK;
                let x1 = (x0 + FIELD_BLOCK).min(ww as usize);
                let y1 = (y0 + FIELD_BLOCK).min(wh as usize);

                let mut histograms = [[0u32; 256]; 3];
                let mut luma_histogram = [0u32; 256];
                for y in y0..y1 {
                    for x in x0..x1 {
                        let pixel = working.get_pixel(x as u32, y as u32);
                        for channel in 0..3 {
                            histograms[channel][pixel.0[channel] as usize] += 1;
                        }
                        luma_histogram[luma(&pixel.0) as usize] += 1;
                    }
                }
                let index = by * blocks_x + bx;
                for channel in 0..3 {
                    level[index][channel] =
                        percentile(&histograms[channel], PAPER_PERCENTILE) as f32;
                }
                // Насыщенность пикселей уровня бумаги: по ней видно, цветной
                // ли это блок или просто бумага.
                let paper = percentile(&luma_histogram, PAPER_PERCENTILE) as u32;
                let mut sum = 0u32;
                let mut count = 0u32;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let pixel = working.get_pixel(x as u32, y as u32);
                        if luma(&pixel.0) + 8 >= paper {
                            sum += saturation_of(&pixel.0);
                            count += 1;
                        }
                    }
                }
                saturation[index] = if count > 0 { (sum / count) as u8 } else { 0 };
            }
        }

        // Насыщенность бумаги всего листа: жёлтая бумага — тоже бумага, и её
        // тянут к белому. Отличить её от цветной плашки можно только по
        // тому, какой цвет преобладает на листе.
        let mut luma_histogram = [0u32; 256];
        for pixel in working.pixels() {
            luma_histogram[luma(&pixel.0) as usize] += 1;
        }
        let page_level = percentile(&luma_histogram, PAPER_PERCENTILE) as u32;
        let mut sum = 0u32;
        let mut count = 0u32;
        for pixel in working.pixels() {
            if luma(&pixel.0) + 8 >= page_level {
                sum += saturation_of(&pixel.0);
                count += 1;
            }
        }
        let page_saturation = if count > 0 { (sum / count) as u8 } else { 0 };

        // Цвет бумаги всего листа: им заполняются места, где бумаги видно
        // нет вовсе — например, внутри сплошной заливки краской.
        let mut rgb_sum = [0u64; 3];
        let mut rgb_count = 0u64;
        for pixel in working.pixels() {
            if luma(&pixel.0) + 8 >= page_level {
                for channel in 0..3 {
                    rgb_sum[channel] += pixel.0[channel] as u64;
                }
                rgb_count += 1;
            }
        }
        let page_paper = if rgb_count > 0 {
            [
                rgb_sum[0] as f32 / rgb_count as f32,
                rgb_sum[1] as f32 / rgb_count as f32,
                rgb_sum[2] as f32 / rgb_count as f32,
            ]
        } else {
            [255.0, 255.0, 255.0]
        };

        // Блок, целиком занятый чернилами, бумагу не показывает: подъём по
        // соседям его выправляет.
        lift_from_neighbours(&mut level, &saturation, page_saturation, blocks_x, blocks_y);
        // Поле освещения — гладкое. Медиана по соседним блокам убирает
        // остатки текста: блок с плотной строкой дал бы заниженный уровень,
        // и бумага рядом с ним сочлась бы содержимым.
        smooth_field(&mut level, &saturation, page_saturation, blocks_x, blocks_y);

        // Уровень бумаги, с которым сравнивается содержимое.
        //
        // У блока, занятого сплошной краской, собственный уровень — это цвет
        // краски, и по нему содержимое выглядит как бумага: печать считается
        // пустым местом и исчезает. Поэтому у таких блоков бумага берётся у
        // соседей, а если соседей нет — цвет бумаги всего листа.
        let mut paper_ref = level.clone();
        for by in 0..blocks_y {
            for bx in 0..blocks_x {
                let index = by * blocks_x + bx;
                if saturation[index] as u32 <= page_saturation as u32 + COLOR_MARGIN {
                    continue;
                }
                let mut neighbours: Vec<[f32; 3]> = Vec::new();
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let ny = by as i32 + dy;
                        let nx = bx as i32 + dx;
                        if ny < 0 || nx < 0 {
                            continue;
                        }
                        let (ny, nx) = (ny as usize, nx as usize);
                        if ny >= blocks_y || nx >= blocks_x {
                            continue;
                        }
                        let other = ny * blocks_x + nx;
                        if saturation[other] as u32 > page_saturation as u32 + COLOR_MARGIN {
                            continue;
                        }
                        neighbours.push(level[other]);
                    }
                }
                if neighbours.is_empty() {
                    paper_ref[index] = page_paper;
                    continue;
                }
                for channel in 0..3 {
                    let mut values: Vec<f32> =
                        neighbours.iter().map(|value| value[channel]).collect();
                    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    paper_ref[index][channel] = values[values.len() / 2];
                }
            }
        }

        // Выигрыш по каждому каналу: бумага в каждом канале доходит до белого.
        let mut gain = vec![[1.0f32; 3]; blocks_x * blocks_y];
        let mut max_gain = 1.0f32;
        for index in 0..blocks_x * blocks_y {
            // Цветной блок — это не бумага: его не трогаем.
            if saturation[index] as u32 > page_saturation as u32 + COLOR_MARGIN {
                continue;
            }
            for channel in 0..3 {
                let paper = level[index][channel].max(MIN_BACKGROUND as f32);
                let value = 255.0 / paper;
                gain[index][channel] = value;
                if value > max_gain {
                    max_gain = value;
                }
            }
        }

        // Доли, по которым «Авто» выбирает фильтр.
        let mut colored = 0u32;
        let mut ink = 0u32;
        let mut total = 0u32;
        for (index, pixel) in working.pixels().enumerate() {
            total += 1;
            if saturation_of(&pixel.0) > page_saturation as u32 + COLOR_MARGIN {
                colored += 1;
            }
            let x = index % ww as usize;
            let y = index / ww as usize;
            let bx = (x / FIELD_BLOCK).min(blocks_x - 1);
            let by = (y / FIELD_BLOCK).min(blocks_y - 1);
            let paper = level[by * blocks_x + bx];
            let paper_luma = luma(&[paper[0] as u8, paper[1] as u8, paper[2] as u8]);
            if luma(&pixel.0) + 8 < paper_luma {
                ink += 1;
            }
        }
        let total = total.max(1) as f32;
        let paper_luma = level
            .iter()
            .map(|block| luma(&[block[0] as u8, block[1] as u8, block[2] as u8]) as f32)
            .sum::<f32>()
            / (blocks_x * blocks_y).max(1) as f32;

        PaperField {
            level,
            gain,
            paper_ref,
            page_saturation,
            blocks_x,
            blocks_y,
            colored_ratio: colored as f32 / total,
            ink_ratio: ink as f32 / total,
            paper_luma,
            max_gain,
        }
    }

    /// Уровень бумаги в точке картинки.
    ///
    /// Оценка блока относится к его середине, поэтому и точка, где мы ищем
    /// уровень, считается от середины блока: иначе на границе блоков оценка
    /// съезжала бы на половину блока.
    pub fn paper_at(&self, x: u32, y: u32, width: u32, height: u32) -> [f32; 3] {
        self.sample(&self.level, x, y, width, height)
    }

    /// Уровень бумаги для сравнения с содержимым.
    ///
    /// Отличается от [`PaperField::paper_at`]: у блока, занятого сплошной
    /// краской, уровень взят у соседей, и содержимое на его фоне не
    /// выглядит пустым местом.
    pub fn paper_ref_at(&self, x: u32, y: u32, width: u32, height: u32) -> [f32; 3] {
        self.sample(&self.paper_ref, x, y, width, height)
    }

    /// Выигрыш в точке: соседние блоки интерполируются.
    fn gain_at(&self, x: u32, y: u32, width: u32, height: u32) -> [f32; 3] {
        self.sample(&self.gain, x, y, width, height)
    }

    /// Отбор значения поля в точке с интерполяцией по соседним блокам.
    fn sample(
        &self,
        field: &[[f32; 3]],
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    ) -> [f32; 3] {
        let fx = ((x as f32 + 0.5) / width.max(1) as f32 * self.blocks_x as f32 - 0.5).max(0.0);
        let fy = ((y as f32 + 0.5) / height.max(1) as f32 * self.blocks_y as f32 - 0.5).max(0.0);
        let x0 = (fx.floor() as usize).min(self.blocks_x - 1);
        let y0 = (fy.floor() as usize).min(self.blocks_y - 1);
        let x1 = (x0 + 1).min(self.blocks_x - 1);
        let y1 = (y0 + 1).min(self.blocks_y - 1);
        let tx = (fx - x0 as f32).clamp(0.0, 1.0);
        let ty = (fy - y0 as f32).clamp(0.0, 1.0);
        let mut value = [0f32; 3];
        for channel in 0..3 {
            let top = field[y0 * self.blocks_x + x0][channel] * (1.0 - tx)
                + field[y0 * self.blocks_x + x1][channel] * tx;
            let bottom = field[y1 * self.blocks_x + x0][channel] * (1.0 - tx)
                + field[y1 * self.blocks_x + x1][channel] * tx;
            value[channel] = top * (1.0 - ty) + bottom * ty;
        }
        value
    }

    /// Пиксель считается цветным элементом, когда он заметно насыщеннее бумаги.
    pub fn is_colored(&self, pixel: &[u8]) -> bool {
        saturation_of(pixel) > self.page_saturation as u32 + COLOR_MARGIN
    }

    /// Насыщенность бумаги всего листа.
    pub fn page_saturation(&self) -> u8 {
        self.page_saturation
    }
}

/// Выбирает фильтр для страницы, когда человек сказал «Авто».
///
/// Решение принимается по трём числам, которые видно на странице:
///
/// * **доля цветного** — печать, плашка, цветной текст; при заметной доле
///   «Цветной документ» сохраняет цвет, а «Чёрно-белый» его бы выбросил;
/// * **плотность текста** — сколько тёмного на странице;
/// * **яркость бумаги** — на тёмном снимке бинаризация шумит, и полутон
///   безопаснее.
pub fn choose_filter(field: &PaperField) -> ScanFilter {
    if field.colored_ratio >= 0.003 {
        return ScanFilter::MagicColor;
    }
    if field.paper_luma >= 140.0 && field.ink_ratio >= 0.004 {
        return ScanFilter::BlackAndWhite;
    }
    ScanFilter::Grayscale
}

/// Выравнивает освещение: бумага становится белой, тон и цвет остаются.
///
/// Тень от руки и перепад света от окна — это умножение яркости на
/// неизвестный коэффициент. Оценка бумаги даёт этот коэффициент, и деление
/// на него возвращает бумагу к белому, не трогая ни тон, ни цвет печати.
///
/// Оценка берётся по блокам, а не по одному «самому частому» цвету снимка:
/// у листа под тенью бумага темнее, чем у листа на свету, и общий уровень
/// выбелил бы одну половину и оставил другую серой.
///
/// None — выравнивать нечего: бумага и так белая.
pub fn normalize_illumination(image: &DynamicImage) -> Option<DynamicImage> {
    let rgb = image.to_rgb8();
    let field = PaperField::estimate(&rgb);
    if field.max_gain < MIN_GAIN {
        return None;
    }
    let (width, height) = rgb.dimensions();
    let mut out = RgbImage::new(width, height);
    for (x, y, pixel) in rgb.enumerate_pixels() {
        if field.is_colored(&pixel.0) {
            // Цветной элемент остаётся как был: иначе вместе с бумагой поедет
            // и его край, а с ним и белый текст по плашке.
            out.put_pixel(x, y, *pixel);
            continue;
        }
        let gain = field.gain_at(x, y, width, height);
        out.put_pixel(
            x,
            y,
            Rgb([
                (pixel.0[0] as f32 * gain[0]).min(255.0) as u8,
                (pixel.0[1] as f32 * gain[1]).min(255.0) as u8,
                (pixel.0[2] as f32 * gain[2]).min(255.0) as u8,
            ]),
        );
    }

    // Прозрачность сохраняется: прозрачные места должны остаться
    // прозрачными, а не стать чёрными.
    match image {
        DynamicImage::ImageRgba8(_) => {
            let rgba = image.to_rgba8();
            let mut with_alpha = RgbaImage::new(width, height);
            for (x, y, pixel) in rgba.enumerate_pixels() {
                let colour = out.get_pixel(x, y);
                with_alpha.put_pixel(x, y, Rgba([colour[0], colour[1], colour[2], pixel[3]]));
            }
            Some(DynamicImage::ImageRgba8(with_alpha))
        }
        _ => Some(DynamicImage::ImageRgb8(out)),
    }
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
    level: &mut [[f32; 3]],
    saturation: &[u8],
    page_saturation: u8,
    blocks_x: usize,
    blocks_y: usize,
) {
    let source = level.to_vec();
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let index = by * blocks_x + bx;
            if saturation[index] as u32 > page_saturation as u32 + COLOR_MARGIN {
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
                if own * 100.0 < best * 70.0 {
                    level[index][channel] = best;
                }
            }
        }
    }
}

/// Сглаживает поле медианой по соседним блокам.
///
/// Оценка блока шумная: блок с плотной строкой даёт заниженный уровень
/// бумаги, и рядом с ним чистая бумага сочлась бы содержимым. Медиана по
/// девяти соседям такой выброс убирает и почти не трогает настоящий перепад
/// света: он меняется плавно, и медиана его пропускает.
fn smooth_field(
    level: &mut [[f32; 3]],
    saturation: &[u8],
    page_saturation: u8,
    blocks_x: usize,
    blocks_y: usize,
) {
    let source = level.to_vec();
    let mut window = [0f32; 9];
    for by in 0..blocks_y {
        for bx in 0..blocks_x {
            let index = by * blocks_x + bx;
            if saturation[index] as u32 > page_saturation as u32 + COLOR_MARGIN {
                // Цветной блок: у него не бумага, а краска. Сглаживать его
                // нельзя — иначе краска расплывётся на соседей.
                continue;
            }
            for channel in 0..3 {
                let mut count = 0usize;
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
                        window[count] = source[ny * blocks_x + nx][channel];
                        count += 1;
                    }
                }
                if count == 0 {
                    continue;
                }
                let slice = &mut window[..count];
                slice.sort_unstable_by(|a, b| {
                    a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal)
                });
                level[index][channel] = slice[count / 2];
            }
        }
    }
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

/// Яркость пикселя — как её считают в JPEG.
fn luma(pixel: &[u8]) -> u32 {
    (pixel[0] as u32 * 299 + pixel[1] as u32 * 587 + pixel[2] as u32 * 114) / 1000
}

/// Насыщенность пикселя: насколько он далёк от серого.
fn saturation_of(pixel: &[u8]) -> u32 {
    let max = pixel[0].max(pixel[1]).max(pixel[2]) as u32;
    let min = pixel[0].min(pixel[1].min(pixel[2])) as u32;
    max - min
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

/// Берёт выборку пикселей с равномерным шагом, вместе с координатами.
///
/// Шаг, а не случайный выбор: результат становится воспроизводимым, а на
/// естественных изображениях равномерная решётка покрывает кадр не хуже
/// случайной. Координаты нужны потому, что бумага оценивается по месту:
/// под тенью она темнее, чем на свету, и один общий уровень на весь кадр
/// одну половину выбелит, а другую оставит серой.
fn sample_points(image: &RgbImage, target: usize) -> Vec<(u32, u32, Rgb<u8>)> {
    let width = image.width() as usize;
    let height = image.height() as usize;
    let total = width * height;
    if total == 0 {
        return Vec::new();
    }
    let stride = (total / target.max(1)).max(1);
    let mut out = Vec::with_capacity(target.min(total));
    for (index, pixel) in image.pixels().enumerate() {
        if index % stride == 0 {
            out.push(((index % width) as u32, (index / width) as u32, *pixel));
        }
    }
    out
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
    let field = PaperField::estimate(image);
    magic_color_with_field(image, options, &field)
}

/// Тот же фильтр, но с готовой оценкой бумаги.
///
/// Оценка передаётся извне, чтобы «Авто» не считал её дважды: выбрать
/// фильтр и применить его — работа с одним и тем же полем.
fn magic_color_with_field(
    image: &RgbImage,
    options: &EnhanceOptions,
    field: &PaperField,
) -> RgbImage {
    let (width, height) = image.dimensions();
    let points = sample_points(image, 20_000);
    if points.is_empty() {
        return image.clone();
    }

    // Передний план — всё, что отличается от **местной** бумаги по яркости
    // ИЛИ по насыщенности. Именно «или»: бледная синяя печать может
    // совпадать с бумагой по яркости и отличаться только цветом.
    //
    // Местной — потому что бумага под тенью темнее бумаги на свету. С одним
    // общим уровнем на весь кадр полутон попадал в содержимое и получал
    // собственный цвет в палитре: тень становилась серым пятном на
    // «цветном документе».
    let is_foreground = |x: u32, y: u32, pixel: &Rgb<u8>| {
        let paper = field.paper_ref_at(x, y, width, height);
        let paper_colour = Rgb([
            paper[0].clamp(0.0, 255.0) as u8,
            paper[1].clamp(0.0, 255.0) as u8,
            paper[2].clamp(0.0, 255.0) as u8,
        ]);
        let (paper_saturation, paper_value) = saturation_value(&paper_colour);
        let (saturation, value) = saturation_value(pixel);
        (value - paper_value).abs() > options.value_threshold
            || (saturation - paper_saturation).abs() > options.saturation_threshold
    };

    let foreground: Vec<Rgb<u8>> = points
        .iter()
        .filter(|(x, y, pixel)| is_foreground(*x, *y, pixel))
        .map(|(_, _, pixel)| *pixel)
        .collect();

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
        if !is_foreground(x, y, &pixel) {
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
        let mut canvas = RgbImage::from_pixel(200, 200, Rgb([238u8, 234, 226]));
        for y in 50..150 {
            for x in 20..180 {
                canvas.put_pixel(x, y, Rgb([20u8, 20, 22]));
            }
        }

        let field = PaperField::estimate(&canvas);
        let level = field.level[0];
        assert!(
            level[0] > 200.0,
            "фоном должна стать бумага, а не текст: {level:?}"
        );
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
