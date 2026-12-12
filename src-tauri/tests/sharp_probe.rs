//! Проба чёткости: один и тот же кусок листа — растянутая картинка страницы и
//! нарисованная область.
//!
//! Проверочный инструмент, в проект не входит. Кладёт рядом две картинки
//! одинакового размера с одним и тем же куском страницы:
//!
//! * `blur.png` — кусок из листа, нарисованного в 300 dpi и растянутого
//!   браузером (как в просмотрщике при большом зуме);
//! * `sharp.png` — тот же кусок, нарисованный прямо из документа в 1920 dpi.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test sharp_probe -- --nocapture --ignored`
//!
//! Переменная окружения: `MARINPDF_SHARP_PDF` — файл; `MARINPDF_SHARP_OUT` —
//! куда положить картинки.

use std::path::PathBuf;

use marinpdf_lib::ops::info;
use marinpdf_lib::ops::BoxRect;

/// Область в пунктах: кусок листа величиной с окно на экране 1920×1080 при
/// зуме двадцать процентов.
const REGION: BoxRect = BoxRect {
    x: 60.0,
    y: 90.0,
    width: 108.0,
    height: 61.0,
};

const BASE_DPI: u32 = 300;
const SHARP_DPI: u32 = 1920;

fn main_paths() -> (PathBuf, PathBuf) {
    let pdf = std::env::var("MARINPDF_SHARP_PDF")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("..").join("testdata").join("sharp.pdf"));
    let out = std::env::var("MARINPDF_SHARP_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::temp_dir()).join("marinpdf-sharp"));
    (pdf, out)
}

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn резкость_области() {
    let (pdf, out) = main_paths();
    if !pdf.is_file() {
        println!("Файл не найден: {}", pdf.display());
        return;
    }
    std::fs::create_dir_all(&out).expect("папка для картинок");

    // Лист целиком в 300 dpi — так его рисует просмотрщик.
    let base = info::render_page(&pdf, None, 1, BASE_DPI).expect("лист");
    println!("Лист: {}×{}", base.width(), base.height());

    // Кусок того же листа, нарисованный прямо из документа.
    let (sharp, dpi) =
        info::render_page_region(&pdf, None, 1, REGION, Some(SHARP_DPI)).expect("область");
    println!(
        "Область: {}×{} при {dpi} dpi",
        sharp.width(),
        sharp.height()
    );

    // Тот же кусок из листа: в пикселях листа и с растяжкой до размера
    // области — ровно то, что делает браузер с картинкой страницы.
    let scale = BASE_DPI as f32 / 72.0;
    let left = (REGION.x * scale).round() as u32;
    let top = (REGION.y * scale).round() as u32;
    let width = (REGION.width * scale).round() as u32;
    let height = (REGION.height * scale).round() as u32;
    let crop = base.crop_imm(left, top, width, height);
    let stretched = crop.resize(
        sharp.width(),
        sharp.height(),
        image::imageops::FilterType::Triangle,
    );

    let blur_path = out.join("blur.png");
    let sharp_path = out.join("sharp.png");
    stretched.save(&blur_path).expect("сохранить размытое");
    sharp.save(&sharp_path).expect("сохранить чёткое");
    println!("Размытое (как в просмотрщике): {}", blur_path.display());
    println!("Чёткое (область из документа): {}", sharp_path.display());
}
