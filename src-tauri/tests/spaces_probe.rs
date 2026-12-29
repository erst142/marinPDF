//! Пробелы на реальном файле: как шрифт страницы кодирует пробел и что уходит
//! в поток после правки.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test spaces_probe -- --nocapture --ignored`
//!
//! Переменные окружения:
//! * `MARINPDF_SPACES_PDF` — файл;
//! * `MARINPDF_SPACES_OUT` — куда положить результат правки.

use std::path::PathBuf;

use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::fontkeep::OriginalFont;
use marinpdf_lib::ops::typeset::TextFrameEdit;
use marinpdf_lib::ops::{typeset, SourceRef};
use marinpdf_lib::pdfdoc;

fn sample() -> Option<PathBuf> {
    let path = std::env::var("MARINPDF_SPACES_PDF").ok().map(PathBuf::from)?;
    path.is_file().then_some(path)
}

/// Коды двухбайтовых показов из потока: есть ли среди них нулевой.
fn has_zero_code(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut rest = text.as_ref();
    while let Some(start) = rest.find('<') {
        let tail = &rest[start + 1..];
        let Some(end) = tail.find('>') else {
            break;
        };
        let hex = &tail[..end];
        if hex.len() % 2 == 0 && hex.len() >= 4 && hex.is_ascii() {
            for chunk in hex.as_bytes().chunks(4) {
                if chunk == b"0000" {
                    return true;
                }
            }
        }
        rest = &tail[end + 1..];
    }
    false
}

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn lines_and_paragraphs_of_the_real_file() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_SPACES_PDF");
        return;
    };
    let source = SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };
    for page in [1u32, 2, 3] {
        println!("\n===== страница {page}");
        let lines = lines::list(&source, page).expect("строки");
        for line in &lines.lines {
            println!("строка {} [абзац {}]: «{}»", line.index, line.paragraph, line.text);
        }
        for paragraph in &lines.paragraphs {
            println!("абзац {}: строки {:?} — «{}»", paragraph.index, paragraph.lines, paragraph.text);
        }
        let frames = lines::list_frames(&source, page).expect("рамки");
        // Только абзацы: рамки-строки идут следом и повторяют строки.
        for frame in frames.frames.iter().filter(|frame| frame.id.starts_with('p')) {
            println!("рамка {}: {:?} — «{}»", frame.id, frame.bbox, frame.text);
        }
    }
}

/// Перенабор абзаца в его же рамку: строк должно остаться столько же.
///
/// Раньше в тексте не было пробелов, и редактор не мог перенести строку по
/// словам: текст вылезал за рамку («уползал»). С пробелами перенос есть, и
/// абзац укладывается в свою рамку.
#[test]
#[ignore = "нужен файл; запускается вручную"]
fn a_body_paragraph_keeps_its_lines() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_SPACES_PDF");
        return;
    };
    let source = SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };
    let frames = lines::list_frames(&source, 3).expect("рамки");
    let frame = frames
        .frames
        .iter()
        .find(|frame| frame.id == "p3")
        .expect("рамка абзаца");
    let lines_before = frame.text.lines().count();
    println!("рамка: {:?} «{}»", frame.bbox, frame.text);
    let edit = TextFrameEdit {
        page: 3,
        frame: frame.id.clone(),
        spans: frame.spans.clone(),
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = PathBuf::from(
        std::env::var("MARINPDF_SPACES_OUT")
            .unwrap_or_else(|_| std::env::temp_dir().join("marinpdf-spaces-out.pdf").to_string_lossy().to_string()),
    );
    let report = typeset::commit(&source, &edit, &output).expect("правка");
    println!(
        "строк было {lines_before}, стало {}; переполнение: {}",
        report.lines, report.overflow
    );
    println!("отчёт: {:?}", report);
}

#[test]
#[ignore = "нужен файл; запускается вручную"]
fn spaces_of_the_real_file() {
    let Some(path) = sample() else {
        println!("файла нет: задайте MARINPDF_SPACES_PDF");
        return;
    };
    println!("файл: {}", path.display());

    // 1. Как шрифты страницы кодируют пробел.
    let doc = pdfdoc::load(&path, None).expect("документ");
    let mut fonts = 0;
    let mut broken = 0;
    for (id, object) in doc.objects.iter() {
        let Ok(dictionary) = object.as_dict() else {
            continue;
        };
        let is_font = dictionary
            .get(b"Type")
            .ok()
            .and_then(|value| value.as_name().ok())
            .map(|name| name == b"Font")
            .unwrap_or(false);
        if !is_font {
            continue;
        }
        let Some(font) = OriginalFont::load(&doc, *id) else {
            continue;
        };
        fonts += 1;
        let space = font.encode(" ");
        let letter = font.encode("О");
        println!(
            "шрифт {} {}: пробел {:?}, буква {:?}",
            id.0,
            font.base_font,
            space,
            letter
        );
        if space == Some(vec![0x00, 0x00]) || space == Some(vec![0x00]) {
            broken += 1;
        }
    }
    println!("шрифтов прочитано {fonts}, с пустым пробелом {broken}");

    // 2. Правка заголовка: что уходит в поток.
    let source = SourceRef {
        path: path.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };
    let frames = lines::list_frames(&source, 1).expect("рамки");
    let frame = frames
        .frames
        .iter()
        .find(|frame| frame.id == "p0")
        .expect("рамка заголовка");
    println!("рамка: {:?} «{}»", frame.bbox, frame.text);
    let edit = TextFrameEdit {
        page: 1,
        frame: frame.id.clone(),
        spans: frame.spans.clone(),
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = PathBuf::from(
        std::env::var("MARINPDF_SPACES_OUT")
            .unwrap_or_else(|_| std::env::temp_dir().join("marinpdf-spaces-out.pdf").to_string_lossy().to_string()),
    );
    let report = typeset::commit(&source, &edit, &output).expect("правка");
    println!("правка записана: {}", output.display());
    println!("отчёт: {:?}", report);

    // 3. Нулевого кода в потоках страницы быть не должно.
    let before = pdfdoc::load(&path, None).expect("исходный");
    let after = pdfdoc::load(&output, None).expect("новый");
    let page = pdfdoc::page_ids(&before)[0];
    let content_before = before.get_page_content(page);
    let content_after = after.get_page_content(pdfdoc::page_ids(&after)[0]);
    println!(
        "потоки страницы: было {} байт, стало {} байт",
        content_before.len(),
        content_after.len()
    );
    println!(
        "нулевой код в потоке страницы: был {}, стал {}",
        has_zero_code(&content_before),
        has_zero_code(&content_after)
    );
}
