//! Сравнение двух путей: без нейросети и с ней.
//!
//! Нейросеть в marinPDF — дополнение, а не основа. Значит, обе ветви должны
//! быть измеримы: «без ИИ» (геометрия страницы, системный распознаватель) и
//! «с ИИ» (модель ориентации листа, модель ориентации строки). Тесты ниже
//! гоняют оба пути по одному и тому же материалу и фиксируют разницу числами.
//!
//! Что проверяется:
//!
//! * без ИИ страница по-прежнему определяется, а строки читаются — иначе
//!   человек без моделей теряет автоповорот и распознавание;
//! * с ИИ модель отвечает там, где геометрия гадает (лист вверх ногами);
//! * на прямой странице модель ничего не портит: чтение «с ИИ» совпадает с
//!   чтением «без ИИ».

use std::path::Path;

use image::{DynamicImage, Rgb, RgbImage};
use marinpdf_lib::ppocr::{self, LineOrientation};
use marinpdf_lib::scan::{geometry, orient, orient_ai};

/// Страница с горизонтальными строками — материал для геометрии.
fn page_with_lines(width: u32, height: u32) -> DynamicImage {
    let mut canvas = RgbImage::from_pixel(width, height, Rgb([250u8, 250, 250]));
    let mut y = height / 10;
    while y < height - height / 10 {
        for row in y..(y + height / 40).min(height) {
            for x in width / 10..width - width / 10 {
                canvas.put_pixel(x, row, Rgb([20u8, 20, 20]));
            }
        }
        y += height / 12;
    }
    DynamicImage::ImageRgb8(canvas)
}

/// Настоящий лист из демонстрационного набора PaddleOCR: вывеска, снятая
/// вверх ногами. Текст английский, три строки.
fn fixture() -> DynamicImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/orientation/page_upside_down.jpg");
    image::open(&path).expect("фикстура ориентации на месте")
}

/// Текст страницы по словам: строки по номеру, слова в порядке ответа.
fn text_of(words: &[ppocr::Word]) -> String {
    let mut out: Vec<(u32, Vec<&str>)> = Vec::new();
    for word in words {
        match out.last_mut() {
            Some((line, parts)) if *line == word.line => parts.push(&word.text),
            _ => out.push((word.line, vec![&word.text])),
        }
    }
    out.iter()
        .map(|(_, parts)| parts.join(" "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Насколько два текста похожи — доля совпавших символов, 0…1.
fn similarity(left: &str, right: &str) -> f64 {
    f64::from(similar::TextDiff::from_chars(left, right).ratio())
}

/// Без нейросети страница определяется по-прежнему.
#[test]
fn without_ai_the_page_is_still_turned() {
    let page = page_with_lines(600, 800);
    let plain = orient::detect_by_geometry(&page);
    assert_eq!(
        plain.quarters % 2,
        0,
        "горизонтальные строки — поворот на четверть не нужен: {plain:?}"
    );
    let sideways = orient::detect_by_geometry(&geometry::rotate_quarter(&page, 1));
    assert_eq!(
        sideways.quarters % 2,
        1,
        "строки поперёк — повернуть надо на четверть: {sideways:?}"
    );
}

/// Путь с моделью побеждает; без модели приложение ведёт себя как раньше.
#[test]
fn the_model_path_wins_and_the_plain_path_still_works() {
    let page = page_with_lines(600, 800);
    let model = orient::detect_by_model(&page);
    let plain = orient::detect_by_geometry(&page);
    let both = orient::detect(&page);
    match model {
        Some(answer) => {
            assert_eq!(both.quarters, answer.quarters, "ответ модели должен побеждать");
            assert!(both.confident, "ответ модели уверенный: {both:?}");
        }
        None => {
            // Модели нет (или она молчит) — всё как до неё.
            assert_eq!(both.quarters, plain.quarters);
            assert_eq!(both.confident, plain.confident);
            assert_eq!(both.note, plain.note);
        }
    }
}

/// На настоящих весах: модель права на всех четырёх поворотах листа.
///
/// Геометрия на том же материале отвечает хуже — и это видно в числах.
/// Утверждается только то, что верно всегда: модель не хуже геометрии.
///
/// `#[ignore]`: модель весит 6,8 МБ и должна быть скачана.
/// Запуск: `cargo test --test ai_vs_plain -- --ignored`.
#[test]
#[ignore]
fn on_a_real_page_the_model_is_right_where_geometry_guesses() {
    if !orient_ai::is_installed() {
        panic!("модель ориентации листа не скачана");
    }
    let page = fixture();
    let mut model_right = 0;
    let mut plain_right = 0;
    let mut plain_unsure = 0;
    for quarters in 0..4 {
        let turned = geometry::rotate_quarter(&page, quarters);
        // Фикстура лежит вверх ногами: её настоящий угол — 180°, дальше крутим.
        let expected = ((360 - (180 + 90 * quarters) % 360) % 360) as i32 / 90;
        let model = orient::detect_by_model(&turned).expect("модель ответит");
        let plain = orient::detect_by_geometry(&turned);
        println!(
            "поворот {quarters}: с ИИ — {} (верно), без ИИ — {} (уверенность {})",
            model.quarters,
            plain.quarters,
            plain.confident
        );
        assert_eq!(model.quarters, expected, "лист повёрнут на {quarters} четверти");
        assert!(model.confident, "модель отвечает уверенно: {model:?}");
        model_right += 1;
        if plain.quarters == expected {
            plain_right += 1;
        }
        if !plain.confident {
            plain_unsure += 1;
        }
    }
    println!(
        "итог: с ИИ — {model_right} из 4 верно и уверенно; без ИИ — {plain_right} из 4 верно, отказов {plain_unsure}"
    );
    assert_eq!(model_right, 4, "модель обязана быть права на всех поворотах");
    assert!(
        model_right >= plain_right,
        "модель не должна быть хуже геометрии: {model_right} против {plain_right}"
    );
}

/// На прямой странице модель ориентации строки не должна ничего портить.
///
/// `#[ignore]`: нужны модели PP-OCR.
#[test]
#[ignore]
fn on_a_straight_page_the_model_changes_nothing() {
    let models = ppocr::models_from(Some("ocr/ppocrv5-det-mobile"), "ocr/ppocrv5-rec-en")
        .expect("нужны модели PP-OCR");
    let upright = geometry::rotate_quarter(&fixture(), 2);
    let plain = ppocr::recognize_with_options(&models, &upright, LineOrientation::Off)
        .expect("чтение без модели");
    let with_model = ppocr::recognize_with_options(&models, &upright, LineOrientation::Model)
        .expect("чтение с моделью");
    let plain_text = text_of(&plain);
    let model_text = text_of(&with_model);
    println!("без ИИ: {plain_text}\nс ИИ:   {model_text}");
    assert_eq!(
        model_text, plain_text,
        "на прямой странице модель не должна ничего менять"
    );
}

/// Перевёрнутый лист: без модели — мусор, с моделью — тот же текст, что на
/// прямом.
///
/// `#[ignore]`: нужны модели PP-OCR.
#[test]
#[ignore]
fn an_upside_down_page_is_read_like_a_straight_one_with_the_model() {
    let models = ppocr::models_from(Some("ocr/ppocrv5-det-mobile"), "ocr/ppocrv5-rec-en")
        .expect("нужны модели PP-OCR");
    let page = fixture();
    let upright = geometry::rotate_quarter(&page, 2);
    let truth = text_of(
        &ppocr::recognize_with_options(&models, &upright, LineOrientation::Off)
            .expect("чтение прямой страницы"),
    );
    let plain = text_of(
        &ppocr::recognize_with_options(&models, &page, LineOrientation::Off)
            .expect("чтение без модели"),
    );
    let with_model = text_of(
        &ppocr::recognize_with_options(&models, &page, LineOrientation::Model)
            .expect("чтение с моделью"),
    );
    let plain_ratio = similarity(&truth, &plain);
    let model_ratio = similarity(&truth, &with_model);
    println!(
        "прямая страница: {truth}\nбез ИИ:  {plain} (сходство {plain_ratio:.2})\nс ИИ:    {with_model} (сходство {model_ratio:.2})"
    );
    assert!(
        model_ratio > plain_ratio,
        "с моделью страница читается лучше, чем без неё: {model_ratio:.2} против {plain_ratio:.2}"
    );
}
