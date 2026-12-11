//! Сравнение двух версий документа.
//!
//! ## Два взгляда на «что изменилось»
//!
//! * **Текстовое сравнение** отвечает на вопрос «какие слова добавили, а какие
//!   убрали». Оно устойчиво к перевёрстке: если абзац сдвинулся на строку ниже,
//!   он не считается изменённым.
//! * **Попиксельное** отвечает на вопрос «что стало выглядеть иначе» и ловит
//!   то, чего в тексте нет вовсе: подвинутую печать, другой логотип, изменённый
//!   график, иной оттенок подписи.
//!
//! Оба считаются за один проход, потому что по отдельности каждый обманчив:
//! текстовое молчит о картинках, попиксельное поднимает тревогу из-за сдвига
//! всего документа на пункт.
//!
//! ## Почему `similar`
//!
//! Крейт реализует алгоритм Майерса — тот же, что в `git diff`. Важно, что он
//! работает по произвольным срезам, а не только по строкам: мы сравниваем
//! **последовательности слов**, поэтому правка внутри длинного абзаца
//! подсвечивается точечно, а не «весь абзац красный, весь абзац зелёный».

use base64::Engine as _;
use image::{DynamicImage, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use similar::{capture_diff_slices, Algorithm, DiffOp};

use crate::error::AppResult;
use crate::ops::info::{self, Word};
use crate::ops::{progress, BoxRect, SourceRef, Timer};
use crate::pdfdoc::Rect;
use crate::pdfium_engine;

// ---------------------------------------------------------------------------
// Модель результата
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PageStatus {
    /// Страница совпала полностью.
    Identical,
    /// Есть правки.
    Modified,
    /// Страница есть только во второй версии.
    Added,
    /// Страница была в первой версии и пропала.
    Removed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffMark {
    pub rect: BoxRect,
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageDiff {
    /// Номер страницы в исходной версии (если есть).
    pub old_page: Option<u32>,
    /// Номер страницы в новой версии (если есть).
    pub new_page: Option<u32>,
    pub status: PageStatus,
    /// Что появилось — координаты в новой версии.
    pub added: Vec<DiffMark>,
    /// Что исчезло — координаты в старой версии.
    pub removed: Vec<DiffMark>,
    /// Доля различающихся пикселей, 0…1.
    pub pixel_change_ratio: f32,
    /// Совпадение по словам, 0…1.
    pub text_similarity: f32,
    /// Прямоугольники, различающиеся визуально (в координатах новой версии).
    pub visual_regions: Vec<BoxRect>,
    /// Наложение для показа в интерфейсе: серый фон, зелёное добавленное,
    /// красное удалённое.
    pub overlay_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffReport {
    pub pages: Vec<PageDiff>,
    pub pages_identical: u32,
    pub pages_modified: u32,
    pub pages_added: u32,
    pub pages_removed: u32,
    pub words_added: u32,
    pub words_removed: u32,
    /// Общее совпадение документов, 0…1.
    pub overall_similarity: f32,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffOptions {
    /// Считать попиксельную разницу и готовить наложение.
    #[serde(default = "yes")]
    pub visual: bool,
    /// Разрешение для попиксельного сравнения.
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    /// Порог различия яркости, 0…255. Меньше — чувствительнее.
    #[serde(default = "default_threshold")]
    pub pixel_threshold: u8,
    /// Игнорировать разницу только в регистре букв.
    #[serde(default)]
    pub ignore_case: bool,
    /// Игнорировать различия в пробелах и знаках переноса.
    #[serde(default = "yes")]
    pub ignore_whitespace: bool,
    /// Формировать картинки наложения (тяжелее, но нагляднее).
    #[serde(default = "yes")]
    pub build_overlay: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for DiffOptions {
    fn default() -> Self {
        DiffOptions {
            visual: yes(),
            dpi: default_dpi(),
            pixel_threshold: default_threshold(),
            ignore_case: Default::default(),
            ignore_whitespace: yes(),
            build_overlay: yes(),
        }
    }
}

fn yes() -> bool {
    true
}
fn default_dpi() -> u32 {
    110
}
fn default_threshold() -> u8 {
    28
}

// ---------------------------------------------------------------------------
// Текстовое сравнение
// ---------------------------------------------------------------------------

fn normalize(text: &str, options: &DiffOptions) -> String {
    let mut out = text.to_string();
    if options.ignore_case {
        out = out.to_lowercase();
    }
    if options.ignore_whitespace {
        out = out.replace(['\u{00A0}', '\u{202F}', '\u{2009}'], " ");
        out = out.trim().to_string();
        // Мягкий перенос и дефис в конце строки — типографика, а не правка.
        out = out.replace('\u{00AD}', "");
    }
    out
}

struct PageWords {
    words: Vec<Word>,
    keys: Vec<String>,
}

fn page_words(page: &pdfium_render::prelude::PdfPage, options: &DiffOptions) -> AppResult<PageWords> {
    let lines = info::page_text_lines(page)?;
    let mut words = Vec::new();
    for line in lines {
        words.extend(line.words);
    }
    let keys = words.iter().map(|w| normalize(&w.text, options)).collect();
    Ok(PageWords { words, keys })
}

/// Схлопывает подряд идущие слова одной строки в один прямоугольник —
/// подсветка целой фразы читается лучше, чем гирлянда из отдельных слов.
fn merge_marks(words: &[&Word]) -> Vec<DiffMark> {
    let mut marks: Vec<DiffMark> = Vec::new();
    for word in words {
        let joined = marks.last_mut().and_then(|mark| {
            let previous: Rect = mark.rect.to_rect();
            let same_line = (previous.y0 - word.rect.y0).abs() < word.font_size.max(4.0) * 0.5;
            let close = word.rect.x0 - previous.x1 < word.font_size.max(4.0) * 1.2
                && word.rect.x0 >= previous.x0;
            if same_line && close {
                Some(mark)
            } else {
                None
            }
        });

        match joined {
            Some(mark) => {
                let previous = mark.rect.to_rect();
                mark.rect = BoxRect::from_rect(Rect::new(
                    previous.x0.min(word.rect.x0),
                    previous.y0.min(word.rect.y0),
                    previous.x1.max(word.rect.x1),
                    previous.y1.max(word.rect.y1),
                ));
                mark.text.push(' ');
                mark.text.push_str(&word.text);
            }
            None => marks.push(DiffMark {
                rect: BoxRect::from_rect(word.rect),
                text: word.text.clone(),
            }),
        }
    }
    marks
}

// ---------------------------------------------------------------------------
// Попиксельное сравнение
// ---------------------------------------------------------------------------

struct PixelDiff {
    ratio: f32,
    regions: Vec<(u32, u32, u32, u32)>,
    mask: Vec<bool>,
    cols: usize,
    rows: usize,
    cell: u32,
}

/// Считает различающиеся пиксели и группирует их в прямоугольники.
///
/// Разница ищется по яркости: разный цвет при одинаковой светлоте (например,
/// перекрашенный логотип) встречается редко, а вот шум субпиксельного
/// сглаживания текста — постоянно, и по яркости он отсеивается порогом.
///
/// Области собираются не поиском связных компонент, а разбиением на сетку
/// ячеек по 16 пикселей: это на порядок быстрее, а для подсветки «здесь
/// изменилось» точности хватает с запасом.
fn pixel_diff(a: &DynamicImage, b: &DynamicImage, threshold: u8) -> PixelDiff {
    let width = a.width().min(b.width());
    let height = a.height().min(b.height());
    let cell = 16u32;
    let cols = width.div_ceil(cell) as usize;
    let rows = height.div_ceil(cell) as usize;
    let mut mask = vec![false; cols * rows];

    let ga = a.to_luma8();
    let gb = b.to_luma8();
    let mut changed = 0u64;

    for y in 0..height {
        for x in 0..width {
            let pa = ga.get_pixel(x, y).0[0] as i16;
            let pb = gb.get_pixel(x, y).0[0] as i16;
            if (pa - pb).abs() > threshold as i16 {
                changed += 1;
                let index = (y / cell) as usize * cols + (x / cell) as usize;
                mask[index] = true;
            }
        }
    }

    // Разные размеры страниц — вся «лишняя» площадь считается изменённой.
    let extra = (a.width().max(b.width()) as u64 * a.height().max(b.height()) as u64)
        - (width as u64 * height as u64);
    let total = (a.width().max(b.width()) as u64 * a.height().max(b.height()) as u64).max(1);
    let ratio = (changed + extra) as f32 / total as f32;

    let regions = merge_mask(&mask, cols, rows, cell);
    PixelDiff {
        ratio,
        regions,
        mask,
        cols,
        rows,
        cell,
    }
}

/// Склеивает отмеченные ячейки в прямоугольники: сначала по горизонтали в
/// полосы, затем полосы одинаковой ширины — по вертикали.
fn merge_mask(mask: &[bool], cols: usize, rows: usize, cell: u32) -> Vec<(u32, u32, u32, u32)> {
    let mut strips: Vec<(usize, usize, usize)> = Vec::new(); // (row, from, to)
    for row in 0..rows {
        let mut start: Option<usize> = None;
        for col in 0..=cols {
            let filled = col < cols && mask[row * cols + col];
            match (filled, start) {
                (true, None) => start = Some(col),
                (false, Some(from)) => {
                    strips.push((row, from, col));
                    start = None;
                }
                _ => {}
            }
        }
    }

    let mut boxes: Vec<(usize, usize, usize, usize)> = Vec::new(); // (row0, row1, col0, col1)
    // Прямоугольники, кончающиеся на строке: продолжить полосу может только
    // тот, кто кончился строкой выше. Список идёт по номеру прямоугольника —
    // иначе выбрался бы не тот, что раньше.
    let mut ends_at: Vec<Vec<usize>> = vec![Vec::new(); rows + 1];
    for (row, from, to) in strips {
        let mut merged: Option<usize> = None;
        if row > 0 {
            for &index in &ends_at[row - 1] {
                let (_, _, c0, c1) = boxes[index];
                if c0 <= to && from <= c1 {
                    merged = Some(index);
                    break;
                }
            }
        }
        match merged {
            Some(index) => {
                // Прямоугольник вырос на строку: он кончается уже на ней.
                ends_at[row - 1].retain(|&other| other != index);
                let target = &mut boxes[index];
                target.1 = row;
                target.2 = target.2.min(from);
                target.3 = target.3.max(to);
                // В списке строки прямоугольники идут по номеру: выросший
                // старше новых и встаёт перед ними.
                let at = ends_at[row].partition_point(|&other| other < index);
                ends_at[row].insert(at, index);
            }
            None => {
                let index = boxes.len();
                boxes.push((row, row, from, to));
                ends_at[row].push(index);
            }
        }
    }

    boxes
        .into_iter()
        .map(|(r0, r1, c0, c1)| {
            (
                c0 as u32 * cell,
                r0 as u32 * cell,
                (c1 - c0) as u32 * cell,
                (r1 - r0 + 1) as u32 * cell,
            )
        })
        .collect()
}

/// Рисует наложение: обесцвеченная новая версия, поверх — цветные пометки.
fn build_overlay(base: &DynamicImage, diff: &PixelDiff) -> AppResult<String> {
    let gray = base.to_luma8();
    let mut canvas = RgbaImage::new(base.width(), base.height());

    for (x, y, pixel) in gray.enumerate_pixels() {
        // Осветляем фон, чтобы цветные пометки читались поверх текста.
        let value = 255 - ((255 - pixel.0[0]) as u16 * 45 / 100) as u8;
        canvas.put_pixel(x, y, Rgba([value, value, value, 255]));
    }

    for row in 0..diff.rows {
        for col in 0..diff.cols {
            if !diff.mask[row * diff.cols + col] {
                continue;
            }
            let x0 = col as u32 * diff.cell;
            let y0 = row as u32 * diff.cell;
            for y in y0..(y0 + diff.cell).min(canvas.height()) {
                for x in x0..(x0 + diff.cell).min(canvas.width()) {
                    let px = canvas.get_pixel(x, y).0;
                    // Полупрозрачная янтарная заливка поверх изменённой области.
                    canvas.put_pixel(
                        x,
                        y,
                        Rgba([
                            px[0],
                            (px[1] as u16 * 78 / 100) as u8,
                            (px[2] as u16 * 40 / 100) as u8,
                            255,
                        ]),
                    );
                }
            }
        }
    }

    let mut buffer: Vec<u8> = Vec::new();
    DynamicImage::ImageRgba8(canvas)
        .write_to(&mut std::io::Cursor::new(&mut buffer), image::ImageFormat::Png)?;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&buffer)
    ))
}

// ---------------------------------------------------------------------------
// Основной сценарий
// ---------------------------------------------------------------------------

pub fn compare(
    old: &SourceRef,
    new: &SourceRef,
    options: &DiffOptions,
) -> AppResult<DiffReport> {
    compare_watched(old, new, options, &crate::ops::cancel::Watch::quiet())
}

/// [`compare`] с отменой и ходом работы: флаг проверяется на границе пары
/// страниц. Сравнение ничего не пишет на диск, поэтому остановка оставляет
/// только отчёт о том, что уже посчитано, — и ничего лишнего.
pub fn compare_watched(
    old: &SourceRef,
    new: &SourceRef,
    options: &DiffOptions,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<DiffReport> {
    let timer = Timer::start();
    watch.check()?;
    let doc_old = pdfium_engine::open(&old.as_path(), old.password())?;
    let doc_new = pdfium_engine::open(&new.as_path(), new.password())?;

    let count_old = doc_old.pages().len() as u32;
    let count_new = doc_new.pages().len() as u32;
    let pairs = count_old.max(count_new);

    let mut pages = Vec::with_capacity(pairs as usize);
    let mut words_added = 0u32;
    let mut words_removed = 0u32;
    let mut similarity_sum = 0.0f32;

    let mut done = 0u32;
    for index in 0..pairs {
        let number = index + 1;
        watch.check()?;
        let has_old = number <= count_old;
        let has_new = number <= count_new;

        if !has_old {
            pages.push(PageDiff {
                old_page: None,
                new_page: Some(number),
                status: PageStatus::Added,
                added: Vec::new(),
                removed: Vec::new(),
                pixel_change_ratio: 1.0,
                text_similarity: 0.0,
                visual_regions: Vec::new(),
                overlay_data_url: None,
            });
            done += 1;
            progress::page(done, pairs, number);
            continue;
        }
        if !has_new {
            pages.push(PageDiff {
                old_page: Some(number),
                new_page: None,
                status: PageStatus::Removed,
                added: Vec::new(),
                removed: Vec::new(),
                pixel_change_ratio: 1.0,
                text_similarity: 0.0,
                visual_regions: Vec::new(),
                overlay_data_url: None,
            });
            done += 1;
            progress::page(done, pairs, number);
            continue;
        }

        let page_old = doc_old.pages().get(index as i32)?;
        let page_new = doc_new.pages().get(index as i32)?;

        let words_a = page_words(&page_old, options)?;
        let words_b = page_words(&page_new, options)?;

        let ops = capture_diff_slices(Algorithm::Myers, &words_a.keys, &words_b.keys);
        let mut removed_words: Vec<&Word> = Vec::new();
        let mut added_words: Vec<&Word> = Vec::new();
        let mut equal_count = 0usize;

        for op in ops {
            match op {
                DiffOp::Equal { len, .. } => equal_count += len,
                DiffOp::Delete {
                    old_index, old_len, ..
                } => {
                    removed_words.extend(&words_a.words[old_index..old_index + old_len]);
                }
                DiffOp::Insert {
                    new_index, new_len, ..
                } => {
                    added_words.extend(&words_b.words[new_index..new_index + new_len]);
                }
                DiffOp::Replace {
                    old_index,
                    old_len,
                    new_index,
                    new_len,
                } => {
                    removed_words.extend(&words_a.words[old_index..old_index + old_len]);
                    added_words.extend(&words_b.words[new_index..new_index + new_len]);
                }
            }
        }

        words_removed += removed_words.len() as u32;
        words_added += added_words.len() as u32;

        let total_words = words_a.keys.len().max(words_b.keys.len()).max(1);
        let text_similarity = equal_count as f32 / total_words as f32;
        similarity_sum += text_similarity;

        // --- Пиксели ---
        let mut pixel_change_ratio = 0.0f32;
        let mut visual_regions = Vec::new();
        let mut overlay_data_url = None;

        if options.visual {
            let image_a = info::render_page_image(&page_old, options.dpi)?;
            let image_b = info::render_page_image(&page_new, options.dpi)?;
            let diff = pixel_diff(&image_a, &image_b, options.pixel_threshold);
            pixel_change_ratio = diff.ratio;

            // Переводим пиксели обратно в пункты страницы.
            let scale = page_new.width().value / image_b.width().max(1) as f32;
            let page_height = page_new.height().value;
            visual_regions = diff
                .regions
                .iter()
                .map(|(x, y, w, h)| {
                    let x0 = *x as f32 * scale;
                    let width = *w as f32 * scale;
                    let height = *h as f32 * scale;
                    // Начало координат растра — сверху, у страницы — снизу.
                    let y0 = page_height - (*y as f32 * scale) - height;
                    BoxRect {
                        x: x0,
                        y: y0,
                        width,
                        height,
                    }
                })
                .collect();

            if options.build_overlay && diff.ratio > 0.0 {
                overlay_data_url = Some(build_overlay(&image_b, &diff)?);
            }
        }

        let unchanged = removed_words.is_empty()
            && added_words.is_empty()
            && pixel_change_ratio < 0.0005;

        pages.push(PageDiff {
            old_page: Some(number),
            new_page: Some(number),
            status: if unchanged {
                PageStatus::Identical
            } else {
                PageStatus::Modified
            },
            added: merge_marks(&added_words),
            removed: merge_marks(&removed_words),
            pixel_change_ratio,
            text_similarity,
            visual_regions,
            overlay_data_url,
        });
        done += 1;
        progress::page(done, pairs, number);
    }

    let pages_identical = pages
        .iter()
        .filter(|p| p.status == PageStatus::Identical)
        .count() as u32;
    let pages_modified = pages
        .iter()
        .filter(|p| p.status == PageStatus::Modified)
        .count() as u32;
    let pages_added = pages
        .iter()
        .filter(|p| p.status == PageStatus::Added)
        .count() as u32;
    let pages_removed = pages
        .iter()
        .filter(|p| p.status == PageStatus::Removed)
        .count() as u32;

    let compared = count_old.min(count_new).max(1) as f32;
    Ok(DiffReport {
        pages,
        pages_identical,
        pages_modified,
        pages_added,
        pages_removed,
        words_added,
        words_removed,
        overall_similarity: (similarity_sum / compared).clamp(0.0, 1.0),
        elapsed_ms: timer.ms(),
    })
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    fn source_of(path: &Path) -> SourceRef {
        SourceRef {
            path: crate::util::path_str(path),
            pages: None,
            password: None,
        }
    }

    /// Остановленное сравнение: ошибка отмены, ничего не записано.
    #[test]
    fn остановленное_сравнение_возвращает_отмену() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-diff");
        let old = crate::ops::cancel::sample_pdf(&dir, "старый.pdf");
        let new = crate::ops::cancel::sample_pdf(&dir, "новый.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = compare_watched(
            &source_of(&old),
            &source_of(&new),
            &DiffOptions::default(),
            &watch,
        )
        .expect_err("операция должна остановиться");
        assert!(matches!(error, crate::error::AppError::Cancelled));
    }
}

#[cfg(test)]
mod mask_tests {
    use super::*;

    /// Прежний разбор: перебор всех готовых прямоугольников. Оставлен для
    /// сверки — быстрый разбор должен давать ровно то же.
    fn merge_mask_slow(mask: &[bool], cols: usize, rows: usize) -> Vec<(usize, usize, usize, usize)> {
        let mut strips: Vec<(usize, usize, usize)> = Vec::new();
        for row in 0..rows {
            let mut start: Option<usize> = None;
            for col in 0..=cols {
                let filled = col < cols && mask[row * cols + col];
                match (filled, start) {
                    (true, None) => start = Some(col),
                    (false, Some(from)) => {
                        strips.push((row, from, col));
                        start = None;
                    }
                    _ => {}
                }
            }
        }
        let mut boxes: Vec<(usize, usize, usize, usize)> = Vec::new();
        for (row, from, to) in strips {
            let merged = boxes.iter_mut().find(|(_, r1, c0, c1)| {
                *r1 + 1 == row && *c0 <= to && from <= *c1
            });
            match merged {
                Some(existing) => {
                    existing.1 = row;
                    existing.2 = existing.2.min(from);
                    existing.3 = existing.3.max(to);
                }
                None => boxes.push((row, row, from, to)),
            }
        }
        boxes
    }

    /// Маска по отрезкам строк: (строка, от, до).
    fn mask_of(cols: usize, rows: usize, strips: &[(usize, usize, usize)]) -> Vec<bool> {
        let mut mask = vec![false; cols * rows];
        for &(row, from, to) in strips {
            for col in from..to {
                mask[row * cols + col] = true;
            }
        }
        mask
    }

    /// Разбор по индексу и прежний перебор должны давать одно и то же.
    #[test]
    fn быстрый_разбор_совпадает_с_прежним() {
        let cases: Vec<(usize, usize, Vec<(usize, usize, usize)>)> = vec![
            // Полоса в три строки и одиночная клетка вдали от неё.
            (6, 4, vec![(0, 1, 3), (1, 1, 3), (2, 1, 3), (3, 4, 5)]),
            // Лестница: каждая полоса сдвинута.
            (6, 4, vec![(0, 0, 1), (1, 1, 2), (2, 2, 3)]),
            // Две полосы в одной строке.
            (6, 3, vec![(0, 0, 2), (0, 3, 5), (1, 0, 2), (1, 3, 5)]),
            // Полоса сужается: прямоугольник растёт вширь.
            (6, 4, vec![(0, 0, 5), (1, 0, 3), (2, 0, 2)]),
            // Два прямоугольника кончаются на одной строке, и полоса ниже
            // подходит обоим: выбраться должен тот, что раньше.
            (
                8,
                4,
                vec![(0, 0, 2), (1, 0, 2), (1, 4, 6), (2, 1, 5)],
            ),
            // Пустая маска.
            (4, 4, Vec::new()),
            // Сплошная заливка.
            (3, 3, vec![(0, 0, 3), (1, 0, 3), (2, 0, 3)]),
        ];
        for (cols, rows, strips) in cases {
            let mask = mask_of(cols, rows, &strips);
            let fast = merge_mask(&mask, cols, rows, 16);
            let expected: Vec<(u32, u32, u32, u32)> = merge_mask_slow(&mask, cols, rows)
                .into_iter()
                .map(|(r0, r1, c0, c1)| {
                    (
                        c0 as u32 * 16,
                        r0 as u32 * 16,
                        (c1 - c0) as u32 * 16,
                        (r1 - r0 + 1) as u32 * 16,
                    )
                })
                .collect();
            assert_eq!(fast, expected, "колонок {cols}, строк {rows}");
        }
    }
}

