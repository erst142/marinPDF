//! Поиск и удаление пустых страниц.
//!
//! ## Как страница признаётся пустой
//!
//! Страница рисуется движком в оттенках серого при 72 точках на дюйм, и по
//! пикселям считаются две величины: доля тёмных (ярче 245 из 255 не считаются) и
//! стандартное отклонение яркости. Пустая страница — та, где тёмных пикселей
//! меньше 0,15 % **и** разброс яркости меньше 4: ровный белый лист с одинокой
//! точкой пыли.
//!
//! Краевая рамка в 5 % ширины и высоты из подсчёта исключается: на скане там
//! живут тень переплёта и кромка сканера, которые сами по себе ничего не значат,
//! а страницу объявляют непустой.
//!
//! ## Почему удаление — отдельная команда
//!
//! Детектор только сообщает номера. Решение, какие из них убирать, принимает
//! человек: у документа бывает намеренно пустая страница-разделитель, и
//! молча удалять её нельзя.

use std::path::Path;

use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::ops::{info, organize, OpOutcome, SourceRef};
use crate::pdfium_engine;

/// Яркость, ниже которой пиксель считается тёмным.
const DARK_LEVEL: u8 = 245;
/// Доля тёмных пикселей, ниже которой страница пуста.
const DARK_LIMIT: f32 = 0.0015;
/// Стандартное отклонение яркости, ниже которого страница ровная.
const DEVIATION_LIMIT: f32 = 4.0;
/// Ширина краевой рамки, которую не анализируем.
const BORDER: f32 = 0.05;
/// Разрешение растра для анализа.
const DPI: u32 = 72;
/// Наименьший лист, о котором можно судить: на меньшем рамка в 5 % вырождается
/// в ноль, и в анализ попадают края.
const MIN_SHEET: u32 = 16;

/// Пустая страница и её измерения.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlankPageInfo {
    /// Номер страницы, начиная с единицы.
    pub page: u32,
    /// Доля тёмных пикселей внутри рамки анализа.
    pub dark_ratio: f32,
    /// Стандартное отклонение яркости.
    pub deviation: f32,
}

/// Находит пустые страницы документа.
pub fn detect(source: &SourceRef) -> AppResult<Vec<BlankPageInfo>> {
    let doc = pdfium_engine::open(&source.as_path(), source.password())?;
    let pages = doc.pages();
    let mut out = Vec::new();
    for index in 0..pages.len() as usize {
        let page = pages
            .get(index as i32)
            .map_err(|error| AppError::msg(format!("PDFium не открыл страницу {}: {error}", index + 1)))?;
        let image = info::render_page_image(&page, DPI)?;
        if let Some((dark_ratio, deviation)) = statistics(&image.to_luma8()) {
            if dark_ratio < DARK_LIMIT && deviation < DEVIATION_LIMIT {
                out.push(BlankPageInfo {
                    page: index as u32 + 1,
                    dark_ratio,
                    deviation,
                });
            }
        }
    }
    Ok(out)
}

/// Удаляет перечисленные страницы.
pub fn remove(source: &SourceRef, pages: &[u32], output: &Path) -> AppResult<OpOutcome> {
    if pages.is_empty() {
        return Err(AppError::msg("Не выбрано ни одной страницы для удаления"));
    }
    let spec = pages
        .iter()
        .map(|page| page.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let mut outcome = organize::delete_pages(source, &spec, output)?;
    outcome
        .notes
        .push(format!("Удалено пустых страниц: {}", pages.len()));
    Ok(outcome)
}

/// Доля тёмных пикселей и стандартное отклонение яркости внутри рамки анализа.
///
/// `None` — рамка анализа выродилась: лист слишком мал, чтобы из него можно
/// было что-то заключить.
fn statistics(gray: &image::GrayImage) -> Option<(f32, f32)> {
    let (width, height) = gray.dimensions();
    if width < MIN_SHEET || height < MIN_SHEET {
        return None;
    }
    let left = (width as f32 * BORDER).round() as u32;
    let top = (height as f32 * BORDER).round() as u32;
    let right = width.saturating_sub(left);
    let bottom = height.saturating_sub(top);
    if right <= left || bottom <= top {
        return None;
    }

    let raw = gray.as_raw();
    let stride = width as usize;
    let mut count = 0u64;
    let mut dark = 0u64;
    let mut sum = 0f64;
    let mut squares = 0f64;
    for y in top..bottom {
        let row = y as usize * stride;
        for x in left..right {
            let value = raw[row + x as usize];
            count += 1;
            if value < DARK_LEVEL {
                dark += 1;
            }
            let value = value as f64;
            sum += value;
            squares += value * value;
        }
    }
    if count == 0 {
        return None;
    }
    let mean = sum / count as f64;
    let variance = (squares / count as f64 - mean * mean).max(0.0);
    Some((dark as f32 / count as f32, variance.sqrt() as f32))
}

#[cfg(test)]
mod tests {
    use image::{GrayImage, Luma};

    use super::*;

    #[test]
    fn a_white_sheet_is_blank() {
        let sheet = GrayImage::from_pixel(200, 280, Luma([255]));
        let (ratio, deviation) = statistics(&sheet).expect("рамка анализа");
        assert_eq!(ratio, 0.0);
        assert!(deviation < DEVIATION_LIMIT);
    }

    #[test]
    fn a_line_of_text_is_not_blank() {
        let mut sheet = GrayImage::from_pixel(200, 280, Luma([255]));
        for x in 20..180 {
            sheet.put_pixel(x, 140, Luma([0]));
        }
        let (ratio, deviation) = statistics(&sheet).expect("рамка анализа");
        assert!(ratio > DARK_LIMIT, "строка текста не должна считаться пустой");
        assert!(deviation > DEVIATION_LIMIT);
    }

    #[test]
    fn a_shadow_in_the_border_is_not_content() {
        // Тёмная кромка сканера шире 5 % по краю, но внутри рамки чисто.
        let mut sheet = GrayImage::from_pixel(200, 280, Luma([255]));
        for y in 0..280 {
            for x in 0..6 {
                sheet.put_pixel(x, y, Luma([90]));
            }
        }
        let (ratio, deviation) = statistics(&sheet).expect("рамка анализа");
        assert_eq!(ratio, 0.0, "кромка попала в анализ");
        assert!(deviation < DEVIATION_LIMIT);
    }

    #[test]
    fn a_single_speck_of_dust_is_not_content() {
        let mut sheet = GrayImage::from_pixel(200, 280, Luma([255]));
        sheet.put_pixel(100, 140, Luma([0]));
        let (ratio, deviation) = statistics(&sheet).expect("рамка анализа");
        assert!(ratio < DARK_LIMIT, "пылинка объявлена содержимым");
        assert!(deviation < DEVIATION_LIMIT, "пылинка подняла разброс яркости");
    }

    #[test]
    fn a_tiny_sheet_is_not_judged() {
        let sheet = GrayImage::from_pixel(2, 2, Luma([255]));
        assert!(statistics(&sheet).is_none());
    }
}
