//! Замер качества: числа вместо ощущений.
//!
//! Два замера, оба по правилам из `.claude/evals/`:
//!
//! 1. **Ориентация листа.** Эталон строится сам: настоящая страница
//!    поворачивается на 0/90/180/270, и правильный ответ известен точно.
//!    Считаются точность модели и точность геометрии, а также доля отказов
//!    геометрии («направление строк неочевидно»).
//! 2. **Распознавание.** Посимвольная ошибка (CER) на кропах строк с
//!    эталонным текстом. Сравниваются системный распознаватель («без ИИ»)
//!    и PP-OCR («с ИИ») на одном и том же материале, а по второму детектору —
//!    «лёгкий против точного».
//!
//! ## Корпус
//!
//! * Ориентация: папка с картинками страниц. По умолчанию —
//!   `tests/fixtures/orientation`. Свои страницы: `MARINPDF_ORIENT_CORPUS`.
//!   Настоящий угол страницы берётся из файла-подсказки `имя.angle` (число
//!   градусов), а если его нет — страница считается прямой.
//! * Распознавание: папка с парами «картинка + текст»: `имя.png` и `имя.txt`
//!   (эталонный текст в UTF-8) рядом. Свои кропы: `MARINPDF_OCR_CORPUS`.
//!
//! ## Что можно переключить
//!
//! * `MARINPDF_OCR_DET` — детектор строк (по умолчанию `ocr/ppocrv5-det-mobile`),
//! * `MARINPDF_OCR_DET2` — второй детектор для сравнения («лёгкий против
//!   точного»), например `ocr/ppocrv5-det-server`,
//! * `MARINPDF_OCR_REC` — распознаватель (по умолчанию `ocr/ppocrv5-rec-eslav`),
//! * `MARINPDF_OCR_LANG` — язык системного распознавателя (по умолчанию `ru`).
//!
//! ## Запуск
//!
//! ```text
//! cargo test --test quality -- --ignored --nocapture
//! ```
//!
//! Отчёт печатается таблицей и пишется в `target/quality/`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use image::DynamicImage;
use marinpdf_lib::ppocr::{self, LineOrientation};
use marinpdf_lib::scan::{geometry, orient, orient_ai};

/// Папка корпуса: переменная окружения или значение по умолчанию.
fn corpus_dir(variable: &str, fallback: &str) -> PathBuf {
    match std::env::var(variable) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value),
        _ => Path::new(env!("CARGO_MANIFEST_DIR")).join(fallback),
    }
}

/// Картинки корпуса: расширения, которые умеет читать `image`.
fn images(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_lowercase();
        if matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp"
        ) {
            out.push(path);
        }
    }
    out.sort();
    out
}

/// Читает картинку, молча пропуская битую.
fn open(path: &Path) -> Option<DynamicImage> {
    match image::open(path) {
        Ok(image) => Some(image),
        Err(error) => {
            eprintln!("не читается {}: {error}", path.display());
            None
        }
    }
}

/// Настоящий угол страницы: подсказка `имя.angle` либо ноль.
fn base_angle(path: &Path) -> u32 {
    let hint = path.with_extension("angle");
    std::fs::read_to_string(hint)
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())
        .map(|angle| angle % 360)
        .unwrap_or(0)
}

/// Посимвольная ошибка: (замены + вставки + удаления) ÷ длина эталона.
fn cer(reference: &str, hypothesis: &str) -> f64 {
    let reference: Vec<char> = reference.chars().collect();
    let hypothesis: Vec<char> = hypothesis.chars().collect();
    if reference.is_empty() {
        return if hypothesis.is_empty() { 0.0 } else { 1.0 };
    }
    let mut previous: Vec<usize> = (0..=hypothesis.len()).collect();
    let mut current = vec![0usize; hypothesis.len() + 1];
    for (index, expected) in reference.iter().enumerate() {
        current[0] = index + 1;
        for (offset, actual) in hypothesis.iter().enumerate() {
            let cost = usize::from(expected != actual);
            current[offset + 1] = (previous[offset] + cost)
                .min(previous[offset + 1] + 1)
                .min(current[offset] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[hypothesis.len()] as f64 / reference.len() as f64
}

/// Текст для сравнения: пробелы схлопнуты, края обрезаны.
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Пишет отчёт в `target/quality`.
fn write_report(name: &str, report: &serde_json::Value) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/quality");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join(format!("{name}.json"));
    match serde_json::to_string_pretty(report) {
        Ok(text) => {
            let _ = std::fs::write(&path, text);
            println!("отчёт: {}", path.display());
        }
        Err(error) => eprintln!("отчёт не записался: {error}"),
    }
}

/// Сколько времени заняло одно действие.
fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Замер ориентации листа: точность по четырём классам.
///
/// Эталон строится программно: страница поворачивается на четыре четверти,
/// и правильный поворот известен заранее. Сравниваются два пути — модель и
/// геометрия, — и считается доля отказов геометрии.
///
/// `#[ignore]`: нужна скачанная модель.
#[test]
#[ignore]
fn orientation_quality() {
    let dir = corpus_dir("MARINPDF_ORIENT_CORPUS", "tests/fixtures/orientation");
    let pages = images(&dir);
    assert!(!pages.is_empty(), "в папке {:?} нет картинок", dir);
    if !orient_ai::is_installed() {
        panic!("модель ориентации листа не скачана");
    }

    let mut total = 0;
    let mut model_right = 0;
    let mut plain_right = 0;
    let mut plain_unsure = 0;
    let mut model_time = Duration::ZERO;
    let mut plain_time = Duration::ZERO;
    let mut rows: Vec<serde_json::Value> = Vec::new();

    for page in &pages {
        let Some(image) = open(page) else { continue };
        let base = base_angle(page);
        for quarters in 0..4 {
            let turned = geometry::rotate_quarter(&image, quarters);
            let label = (base + 90 * quarters as u32) % 360;
            let expected = ((360 - label) % 360) as i32 / 90;

            let start = Instant::now();
            let model = orient::detect_by_model(&turned);
            model_time += start.elapsed();

            let start = Instant::now();
            let plain = orient::detect_by_geometry(&turned);
            plain_time += start.elapsed();

            total += 1;
            let model_answer = model.as_ref().map(|answer| answer.quarters);
            let model_ok = model_answer == Some(expected);
            let plain_ok = plain.quarters == expected;
            if model_ok {
                model_right += 1;
            }
            if plain_ok {
                plain_right += 1;
            }
            if !plain.confident {
                plain_unsure += 1;
            }
            rows.push(serde_json::json!({
                "page": page.file_name().and_then(|v| v.to_str()).unwrap_or("?"),
                "rotation": quarters,
                "expected": expected,
                "model": model_answer,
                "model_ok": model_ok,
                "plain": plain.quarters,
                "plain_ok": plain_ok,
                "plain_confident": plain.confident
            }));
        }
    }

    println!("\n=== Ориентация листа: {dir:?} ===");
    println!("образцов: {total}");
    println!(
        "с ИИ (модель):   {model_right}/{total} верно, {:.1} мс на образец",
        millis(model_time) / total as f64
    );
    println!(
        "без ИИ (геометрия): {plain_right}/{total} верно, отказов {plain_unsure}, {:.1} мс на образец",
        millis(plain_time) / total as f64
    );

    let report = serde_json::json!({
        "corpus": dir.to_string_lossy(),
        "samples": total,
        "model_correct": model_right,
        "model_accuracy": model_right as f64 / total as f64,
        "model_ms_per_sample": millis(model_time) / total as f64,
        "plain_correct": plain_right,
        "plain_accuracy": plain_right as f64 / total as f64,
        "plain_refusals": plain_unsure,
        "plain_ms_per_sample": millis(plain_time) / total as f64,
        "cases": rows
    });
    write_report("orientation", &report);

    assert!(
        model_right >= plain_right,
        "модель не должна быть хуже геометрии: {model_right} против {plain_right}"
    );
}

/// Замер распознавания: посимвольная ошибка на кропах строк.
///
/// Сравниваются: системный распознаватель («без ИИ»), PP-OCR с разворотом
/// перевёрнутых строк («с ИИ») и PP-OCR без разворота — она показывает, что
/// даёт именно модель ориентации строки.
///
/// `#[ignore]`: нужны модели PP-OCR и корпус.
#[test]
#[ignore]
fn ocr_quality() {
    let dir = corpus_dir("MARINPDF_OCR_CORPUS", "tests/fixtures/ocr");
    let mut cases: Vec<(PathBuf, String)> = Vec::new();
    for image_path in images(&dir) {
        let text_path = image_path.with_extension("txt");
        let Ok(truth) = std::fs::read_to_string(&text_path) else {
            continue;
        };
        cases.push((image_path, normalize(&truth)));
    }
    assert!(
        !cases.is_empty(),
        "в папке {:?} нет пар «картинка + текст» (имя.png и имя.txt рядом)",
        dir
    );

    let detector = std::env::var("MARINPDF_OCR_DET")
        .unwrap_or_else(|_| "ocr/ppocrv5-det-mobile".to_string());
    let second = std::env::var("MARINPDF_OCR_DET2").ok();
    let recognizer = std::env::var("MARINPDF_OCR_REC")
        .unwrap_or_else(|_| "ocr/ppocrv5-rec-eslav".to_string());
    let language = std::env::var("MARINPDF_OCR_LANG").unwrap_or_else(|_| "ru".to_string());
    // «line» — в корпусе кропы строк (их читает только распознаватель),
    // «page» — целые страницы (их читает детектор с распознавателем).
    let line_mode = std::env::var("MARINPDF_OCR_MODE")
        .map(|value| value.trim() != "page")
        .unwrap_or(true);

    let models = ppocr::models_from(Some(&detector), &recognizer).expect("нужны модели PP-OCR");
    let second_models = second
        .as_deref()
        .and_then(|id| ppocr::models_from(Some(id), &recognizer).ok());

    let mut plain_errors = 0usize;
    let mut plain_chars = 0usize;
    let mut model_errors = 0usize;
    let mut model_chars = 0usize;
    let mut straight_errors = 0usize;
    let mut straight_chars = 0usize;
    let mut second_errors = 0usize;
    let mut second_chars = 0usize;
    let mut plain_time = Duration::ZERO;
    let mut model_time = Duration::ZERO;
    let mut rows: Vec<serde_json::Value> = Vec::new();

    // Сколько строк модель ориентации считает перевёрнутыми: ложные перевороты
    // стоят целой строки текста, и их видно только в счётчике. Сколько из них
    // пережило перепроверку распознавателем — видно по изменившемуся тексту.
    let mut flipped_lines = 0usize;
    let mut changed_by_flip = 0usize;

    // Читает образец выбранным способом: кроп строки — только распознавателем,
    // страница — детектором с распознавателем.
    let read = |models: &ppocr::Models, image: &DynamicImage, orientation: LineOrientation| -> String {
        if line_mode {
            return ppocr::recognize_line(models, image, orientation).unwrap_or_default();
        }
        ppocr::recognize_with_options(models, image, orientation)
            .map(|words| words.into_iter().map(|word| word.text).collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    };

    for (path, truth) in &cases {
        let Some(image) = open(path) else { continue };

        let start = Instant::now();
        let plain = marinpdf_lib::winocr::recognize(&image, Some(language.as_str()))
            .map(|words| words.into_iter().map(|word| word.text).collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        plain_time += start.elapsed();

        if line_mode {
            let crop = image.to_rgb8();
            let answers = marinpdf_lib::ppocr::line_ori::flipped(&[&crop]);
            flipped_lines += answers.iter().filter(|verdict| verdict.flipped).count();
        }

        let start = Instant::now();
        let model_text = read(&models, &image, LineOrientation::Model);
        model_time += start.elapsed();

        let straight_text = read(&models, &image, LineOrientation::Off);
        if straight_text != model_text {
            changed_by_flip += 1;
        }

        let second_text = second_models
            .as_ref()
            .map(|pair| read(pair, &image, LineOrientation::Model))
            .unwrap_or_default();

        let plain_cer = cer(truth, &normalize(&plain));
        let model_cer = cer(truth, &normalize(&model_text));
        let straight_cer = cer(truth, &normalize(&straight_text));
        let second_cer = if second_models.is_some() {
            cer(truth, &normalize(&second_text))
        } else {
            0.0
        };

        plain_errors += (plain_cer * truth.chars().count() as f64).round() as usize;
        plain_chars += truth.chars().count();
        model_errors += (model_cer * truth.chars().count() as f64).round() as usize;
        model_chars += truth.chars().count();
        straight_errors += (straight_cer * truth.chars().count() as f64).round() as usize;
        straight_chars += truth.chars().count();
        second_errors += (second_cer * truth.chars().count() as f64).round() as usize;
        second_chars += truth.chars().count();

        rows.push(serde_json::json!({
            "case": path.file_name().and_then(|v| v.to_str()).unwrap_or("?"),
            "reference_chars": truth.chars().count(),
            "cer_system": plain_cer,
            "cer_ppocr": model_cer,
            "cer_ppocr_without_line_flip": straight_cer,
            "cer_second_detector": second_cer
        }));
    }

    let total_chars = plain_chars.max(1);
    println!("\n=== Распознавание: {dir:?} ===");
    println!("образцов: {}, знаков в эталонах: {total_chars}", cases.len());
    println!(
        "без ИИ (системный движок):   CER {:.1} %, {:.1} мс на образец",
        plain_errors as f64 / total_chars as f64 * 100.0,
        millis(plain_time) / cases.len() as f64
    );
    println!(
        "с ИИ (PP-OCR, {detector}): CER {:.1} %, {:.1} мс на образец",
        model_errors as f64 / model_chars.max(1) as f64 * 100.0,
        millis(model_time) / cases.len() as f64
    );
    println!(
        "с ИИ, но без разворота строк: CER {:.1} %",
        straight_errors as f64 / straight_chars.max(1) as f64 * 100.0
    );
    if line_mode {
        println!(
            "модель ориентации строки предложила {flipped_lines} переворотов из {}; после перепроверки текст изменился в {changed_by_flip} образцах",
            cases.len()
        );
    }
    if second_models.is_some() {
        println!(
            "с ИИ ({second:?}): CER {:.1} %",
            second_errors as f64 / second_chars.max(1) as f64 * 100.0
        );
    }

    let report = serde_json::json!({
        "corpus": dir.to_string_lossy(),
        "detector": detector,
        "second_detector": second,
        "recognizer": recognizer,
        "samples": cases.len(),
        "reference_chars": total_chars,
        "cer_system": plain_errors as f64 / total_chars as f64,
        "cer_ppocr": model_errors as f64 / model_chars.max(1) as f64,
        "cer_ppocr_without_line_flip": straight_errors as f64 / straight_chars.max(1) as f64,
        "cer_second_detector": second_errors as f64 / second_chars.max(1) as f64,
        "flipped_lines": flipped_lines,
        "system_ms_per_sample": millis(plain_time) / cases.len() as f64,
        "ppocr_ms_per_sample": millis(model_time) / cases.len() as f64,
        "cases": rows
    });
    write_report("ocr", &report);
}
