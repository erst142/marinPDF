//! Снимок лупы: картинка, чтобы посмотреть глазами, а не поверить на слово.
//!
//! Тест создаёт лупу, рисует в ней настоящий кусок экрана и сохраняет
//! снимок окрестности в PNG. Дальше его можно открыть и увидеть: увеличенные
//! пиксели, рамку центрального пикселя, код цвета и подсказку.
//!
//! Файл живёт во временной папке и печатает свой путь — тест ничего не
//! проверяет, он снимает.

use marinpdf_lib::picker::magnifier;
use marinpdf_lib::picker::sample::{self, Capture, Probe};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

#[test]
fn снимок_лупы_в_png() {
    let mut cursor = POINT::default();
    if unsafe { GetCursorPos(&mut cursor) }.is_err() {
        eprintln!("курсор недоступен");
        return;
    }
    let Some(mut capture) = Capture::new(15, 15) else {
        eprintln!("снимок экрана недоступен");
        return;
    };
    // Точка с самым «цветным» пикселем поблизости: на ровном фоне увеличение
    // нечего разглядывать.
    let mut spot = cursor;
    if let Some(mut probe) = Capture::new(80, 80) {
        if probe.grab(cursor.x - 40, cursor.y - 40) {
        let mut best = 0u32;
        for row in 0..80 {
            for column in 0..80 {
                let Some(pixel) = probe.frame().pixel(cursor.x - 40 + column, cursor.y - 40 + row)
                else {
                    continue;
                };
                let spread =
                    u32::from(pixel.r.max(pixel.g).max(pixel.b)) - u32::from(pixel.r.min(pixel.g).min(pixel.b));
                if spread > best {
                    best = spread;
                    spot = POINT {
                        x: cursor.x - 40 + column,
                        y: cursor.y - 40 + row,
                    };
                }
            }
        }
        }
    }
    let Some(mut loupe) = magnifier::Magnifier::new() else {
        eprintln!("лупа не создалась");
        return;
    };

    // Лупа встаёт рядом с курсором: снимаем окрестность целиком.
    capture.grab(spot.x - 7, spot.y - 7);
    let color = sample::average(capture.frame(), Probe::Single, spot.x, spot.y);
    loupe.update(&capture, spot, color, Probe::Single, "ЛКМ — взять цвет");

    // Даём окну показаться: слоёное окно рисуется композитором.
    std::thread::sleep(std::time::Duration::from_millis(400));

    let width = 420;
    let height = 320;
    let left = spot.x - 120;
    let top = spot.y - 120;
    let Some(mut shot) = Capture::new(width, height) else {
        return;
    };
    shot.grab(left, top);

    let frame = shot.frame();
    let mut picture = image::RgbImage::new(width as u32, height as u32);
    for row in 0..height {
        for column in 0..width {
            let x = left + column;
            let y = top + row;
            let pixel = frame.pixel(x, y).unwrap_or(sample::Rgb { r: 0, g: 0, b: 0 });
            picture.put_pixel(column as u32, row as u32, image::Rgb([pixel.r, pixel.g, pixel.b]));
        }
    }
    let path = std::env::temp_dir().join("marinpdf-loupe.png");
    if let Err(error) = image::DynamicImage::ImageRgb8(picture).save(&path) {
        eprintln!("не сохранилось: {error}");
        return;
    }
    println!("{}", path.display());
}
