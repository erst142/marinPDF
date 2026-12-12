//! Разведка по блокам с непрочитанным шрифтом: где они лежат, читается ли
//! текст по картинке страницы и что выходит из переписывания блока.
//!
//! Проверочный инструмент: файла с такими блоками в репозитории нет, а отчёт
//! с таблицей — лучший проверочный материал.
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test region_probe -- --nocapture --ignored`

use std::path::PathBuf;

use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::layout::{InlineSpan, TextFrameInfo};
use marinpdf_lib::ops::{ocr, typeset, BoxRect, SourceRef};

/// Куда искать файл. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_REGION_PDF") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate =
        PathBuf::from(r"C:\Users\User\Downloads\report.pdf");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

fn source_of(path: &PathBuf) -> SourceRef {
    SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    }
}

/// Первый блок, который прочесть нельзя.
fn first_unreadable(source: &SourceRef, pages: u32) -> Option<(u32, TextFrameInfo)> {
    for number in 1..=pages {
        let Ok(frames) = lines::list_frames(source, number) else {
            continue;
        };
        for frame in frames.frames {
            if !frame.editable {
                return Some((number, frame));
            }
        }
    }
    None
}

#[test]
#[ignore = "нужен файл с непрочитанными блоками; запускается вручную"]
fn unreadable_blocks_are_recognized_and_rewritten() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_REGION_PDF");
        return;
    };
    println!("файл: {}", path.display());
    let engines = ocr::engine_info();
    println!(
        "движок по умолчанию: {} | доступен: {} | языки Windows: {:?}",
        engines.id,
        engines.available,
        engines.languages.iter().map(|lang| lang.tag.clone()).collect::<Vec<String>>()
    );
    for option in engines.engines.iter() {
        println!(
            "  {} — доступен: {} | языки: {:?} | недоступен потому что: {:?}",
            option.id, option.available, option.languages, option.hint
        );
    }
    let source = source_of(&path);

    // --- Распознавание настоящего блока: картинка страницы читается всегда ---
    if let Ok(frames) = lines::list_frames(&source, 2) {
        if let Some(frame) = frames.frames.first() {
            let region = BoxRect {
                x: frame.bbox.left,
                y: frame.bbox.top,
                width: frame.bbox.width,
                height: frame.bbox.height,
            };
            let options = ocr::OcrOptions::default();
            match ocr::recognize_region(&path, None, 2, region, &options) {
                Ok(found) => println!(
                    "страница 2, первый блок: распознано слов {}, движок {}: {:?}",
                    found.words,
                    found.engine,
                    found.text.chars().take(90).collect::<String>()
                ),
                Err(error) => println!("распознать не вышло: {error}"),
            }
        }
    }

    let Some((number, frame)) = first_unreadable(&source, 20) else {
        println!("непрочитанных блоков нет");
        return;
    };
    println!(
        "страница {number}: блок {} не читается — шрифт «{}», кегль {:.1}, рамка {:?}",
        frame.id, frame.font_family, frame.font_size, frame.bbox
    );

    // --- Распознавание по картинке страницы ---
    let region = BoxRect {
        x: frame.bbox.left,
        y: frame.bbox.top,
        width: frame.bbox.width,
        height: frame.bbox.height,
    };
    let options = ocr::OcrOptions::default();
    match ocr::recognize_region(&path, None, number, region, &options) {
        Ok(found) => {
            println!(
                "распознано слов: {}, движок {}: {:?}",
                found.words,
                found.engine,
                found.text.chars().take(120).collect::<String>()
            );
        }
        Err(error) => println!("распознать не вышло: {error}"),
    }

    // --- Переписывание блока ---
    let first = frame.spans.first();
    let span = InlineSpan {
        text: "Проверка".to_string(),
        font: frame.font_family.clone(),
        size: frame.font_size,
        bold: false,
        italic: false,
        superscript: false,
        subscript: false,
        color: frame.color.clone(),
        rise: 0.0,
        underline: false,
        font_resource_name: first.map(|span| span.font_resource_name.clone()).unwrap_or_default(),
        font_object_id: first.and_then(|span| span.font_object_id),
        original_horizontal_scale: first
            .map(|span| span.original_horizontal_scale)
            .unwrap_or(100.0),
        original_char_spacing: 0.0,
        original_word_spacing: 0.0,
    };
    let edit = typeset::TextFrameEdit {
        page: number,
        frame: frame.id.clone(),
        spans: vec![span],
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = std::env::temp_dir().join("marinpdf-region-probe.pdf");
    match typeset::commit(&source, &edit, &output) {
        Ok(report) => println!(
            "правка записана: строк {}, снято показов {}, исходным шрифтом {}, чужим {}, нет букв {:?}",
            report.lines, report.removed, report.kept_spans, report.replaced_spans, report.missing_glyphs
        ),
        Err(error) => {
            println!("правка не прошла: {error}");
            return;
        }
    }

    // --- Что стало в файле ---
    let after = source_of(&output);
    let Ok(frames) = lines::list_frames(&after, number) else {
        println!("результат не читается");
        return;
    };
    for frame in frames.frames.iter() {
        let text: String = frame.text.chars().take(80).collect();
        if text.contains("Проверка") {
            println!(
                "после правки [{}]: «{text}» | шрифт «{}» | правка: {}",
                frame.id, frame.font_family, frame.editable
            );
        }
    }
}
