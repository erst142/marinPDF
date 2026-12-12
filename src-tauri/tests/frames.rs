//! Сквозные сценарии абзацных рамок: разметка страницы нейросетью, список
//! рамок и запись правки с перечитыванием результата **другим движком** —
//! PDFium, а не `lopdf`, которым файл записан.
//!
//! Отдельный файл, а не `editor.rs`: рамки появились позже остальных сценариев
//! редактора, и их проверка не должна зависеть от чужих фикстур.

use std::path::{Path, PathBuf};

use marinpdf_lib::editor::lines;
use marinpdf_lib::ops::{convert_to, layout_ai, typeset, SourceRef};
use marinpdf_lib::{pdfium_engine, util};

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("marinpdf-tests")
            .join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        Sandbox { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Текст без пробелов и переводов строк: вёрстка рамки переносит слова по
/// строкам, а PDFium читает их именно построчно.
fn squeeze(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn source(path: &Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

fn text_pdf(sandbox: &Sandbox, text: &str) -> PathBuf {
    let output = sandbox.path("text.pdf");
    convert_to::text_to_pdf(text, &Default::default(), &output).expect("собрать текстовый PDF");
    output
}

fn page_text(path: &Path, page: u16) -> String {
    let document = pdfium_engine::open(path, None).expect("PDFium открывает результат");
    document
        .pages()
        .get(page as i32)
        .expect("страница")
        .text()
        .expect("текстовый слой")
        .chars()
        .iter()
        .filter_map(|c| c.unicode_char())
        .collect::<String>()
}

/// Два абзаца с пустой строкой между ними: рамки обязаны получиться разными.
const SAMPLE: &str = "Первая строка первого абзаца документа.\n\
                      Вторая строка первого абзаца документа.\n\
                      \n\
                      Третья строка второго абзаца документа.\n\
                      Четвёртая строка второго абзаца документа.";

/// Где ядро ждёт файл модели и нашёлся ли он.
#[test]
fn the_layout_model_reports_its_file() {
    let status = layout_ai::status();
    println!("модель разметки: available={} path={}", status.available, status.path);
}

/// Модель на реальной странице: области внутри листа и не вырождены.
/// Печатает всё, что нашла, — по этому видно, совпадает ли разбор с картинкой.
#[test]
fn the_model_sees_the_text_of_a_simple_page() {
    if !pdfium_engine::is_available() {
        println!("PDFium недоступен — пропуск");
        return;
    }
    let status = layout_ai::status();
    if !status.available {
        println!("файла модели нет ({}) — пропуск", status.path);
        return;
    }
    let sandbox = Sandbox::new("frames-ai");
    let pdf = text_pdf(&sandbox, SAMPLE);
    let regions = layout_ai::regions_of_page(&pdf, None, 1).expect("модель обязана ответить");
    println!("областей: {}", regions.len());
    for region in &regions {
        println!(
            "  {:?} score={:.3} rect=({:.3}, {:.3}, {:.3}, {:.3})",
            region.kind, region.score, region.rect.0, region.rect.1, region.rect.2, region.rect.3
        );
    }
    assert!(!regions.is_empty(), "модель не нашла ни одной области");
    for region in &regions {
        let (x0, y0, x1, y1) = region.rect;
        assert!(
            (0.0..=1.0).contains(&x0) && (0.0..=1.0).contains(&y0) && (0.0..=1.0).contains(&x1) && (0.0..=1.0).contains(&y1),
            "область вышла за лист: {region:?}"
        );
        assert!(x1 > x0 && y1 > y0, "вырожденная область: {region:?}");
    }
}

/// Правка абзаца доходит до страницы: PDFium читает новый текст и не находит
/// старого, а шрифт остаётся исходным — дубликат в файл не встроен.
#[test]
fn an_edited_paragraph_changes_the_page() {
    if !pdfium_engine::is_available() {
        println!("PDFium недоступен — пропуск");
        return;
    }
    let sandbox = Sandbox::new("frames-commit");
    let pdf = text_pdf(&sandbox, SAMPLE);
    let frames = lines::list_frames(&source(&pdf), 1).expect("рамки страницы");
    for frame in &frames.frames {
        println!(
            "рамка {} {:?} editable={} bbox=({:.1}, {:.1}, {:.1} × {:.1}) text={:?}",
            frame.id,
            frame.kind,
            frame.editable,
            frame.bbox.left,
            frame.bbox.top,
            frame.bbox.width,
            frame.bbox.height,
            frame.text
        );
        for span in &frame.spans {
            println!(
                "  прогон {:?} font={:?} size={:.1} res={:?} obj={:?} tz={:.1}",
                span.text,
                span.font,
                span.size,
                String::from_utf8_lossy(&span.font_resource_name),
                span.font_object_id,
                span.original_horizontal_scale
            );
        }
    }

    let frame = frames
        .frames
        .iter()
        .find(|frame| frame.text.contains("Третья"))
        .unwrap_or_else(|| panic!("абзаца нет среди рамок: {frames:#?}"));
    assert!(frame.editable, "рамка не редактируема: {frame:#?}");

    // Дописываем слово, все буквы которого уже есть в тексте рамки, — так
    // правка обязана остаться в исходном шрифте страницы.
    let word = frame
        .text
        .split_whitespace()
        .next()
        .expect("в рамке есть слово")
        .to_string();
    let mut spans = frame.spans.clone();
    let last = spans.len() - 1;
    spans[last].text = format!("{} {}", spans[last].text.trim_end(), word);
    let expected = format!("{} {}", frame.text.trim_end(), word);

    let edit = typeset::TextFrameEdit {
        page: 1,
        frame: frame.id.clone(),
        spans,
        bbox: frame.bbox,
        alignment: frame.alignment,
        font_size: Some(frame.font_size),
        color: Some(frame.color.clone()),
        line_height: Some(frame.line_height),
        first_baseline: Some(frame.first_baseline),
        shift_following: false,
    };
    let output = sandbox.path("edited.pdf");
    let report = typeset::commit(&source(&pdf), &edit, &output).expect("запись правки");
    println!("отчёт: lines={} removed={} shifted={} overflow={}", report.lines, report.removed, report.shifted, report.overflow);
    for note in &report.outcome.notes {
        println!("  примечание: {note}");
    }

    let read = page_text(&output, 0);
    println!("текст страницы после правки:\n{read}");
    // Первый абзац правка не трогает, второй заменён целиком — вместе со
    // старым текстом, которого на странице остаться не должно.
    let whole = squeeze(&format!(
        "Первая строка первого абзаца документа. Вторая строка первого абзаца документа. {expected}"
    ));
    assert_eq!(squeeze(&read), whole, "на странице не тот текст: ждали «{expected}»");
    assert!(
        !report.outcome.notes.iter().any(|note| note.contains("не хватило букв")),
        "шрифт подменён системным: {:?}",
        report.outcome.notes
    );
}
