//! Сквозная проверка экспорта в Markdown.
//!
//! Разметка — это обещание читателю: заголовок должен быть заголовком,
//! таблица — таблицей, а ссылка — ссылкой. Проверяем на настоящем документе,
//! собранном вручную: у него есть и текст со шрифтом, и нарисованная сетка
//! таблицы, и аннотация-ссылка.

use std::path::{Path, PathBuf};

use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::ops::{convert_from, SourceRef};
use marinpdf_lib::util;

/// Отдельная временная папка на сценарий: тесты идут параллельно и не
/// должны наступать друг другу на файлы.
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

fn source(path: &Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

/// Собирает страницу с заголовком, текстом, списком, таблицей и ссылкой.
///
/// Таблица нарисована линиями, а не текстом: только так она выглядит
/// настоящей и только так её находит разбор страниц.
fn make_document(path: &Path) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.new_object_id();
    let content_id = doc.new_object_id();
    let font_id = doc.new_object_id();
    let bold_id = doc.new_object_id();
    let italic_id = doc.new_object_id();
    let link_id = doc.new_object_id();

    doc.objects.insert(
        font_id,
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        }
        .into(),
    );

    let mut content = String::new();
    // Заголовок: кегль вдвое больше основного текста.
    content.push_str("BT /F1 24 Tf 60 720 Td (Chapter One) Tj ET\n");
    // Обычный текст.
    content.push_str("BT /F1 11 Tf 60 690 Td (Body of the document goes here.) Tj ET\n");
    // Список: маркер-точка ( WinAnsi).
    content.push_str("BT /F1 11 Tf 60 670 Td (\\267 First item) Tj ET\n");
    content.push_str("BT /F1 11 Tf 60 655 Td (\\267 Second item) Tj ET\n");
    // Жирный и курсив: другие шрифты.
    content.push_str("BT /F2 11 Tf 60 640 Td (Bold words here) Tj ET\n");
    // Ссылка.
    content.push_str("BT /F1 11 Tf 60 630 Td (Read more) Tj ET\n");
    content.push_str("BT /F3 11 Tf 60 612 Td (Italic words here) Tj ET\n");
    // Сетка таблицы: три горизонтали и три вертикали.
    for y in [600.0f32, 570.0, 540.0] {
        content.push_str(&format!("0 0 0 RG 1 w 60 {y} m 300 {y} l S\n"));
    }
    for x in [60.0f32, 140.0, 300.0] {
        content.push_str(&format!("0 0 0 RG 1 w {x} 540 m {x} 600 l S\n"));
    }
    content.push_str("BT /F1 11 Tf 65 580 Td (Item) Tj ET\n");
    content.push_str("BT /F1 11 Tf 145 580 Td (Count) Tj ET\n");
    content.push_str("BT /F1 11 Tf 65 550 Td (Nails) Tj ET\n");
    content.push_str("BT /F1 11 Tf 145 550 Td (200) Tj ET\n");

    doc.objects.insert(
        bold_id,
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica-Bold",
            "Encoding" => "WinAnsiEncoding",
        }
        .into(),
    );
    doc.objects.insert(
        italic_id,
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica-Oblique",
            "Encoding" => "WinAnsiEncoding",
        }
        .into(),
    );
    doc.objects.insert(
        content_id,
        Object::Stream(Stream::new(dictionary! {}, content.into_bytes())),
    );
    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => Object::Integer(1),
        }
        .into(),
    );
    doc.objects.insert(
        page_id,
        dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ],
            "Resources" => dictionary! {
                "Font" => dictionary! {
                    "F1" => font_id,
                    "F2" => bold_id,
                    "F3" => italic_id,
                },
            },
            "Contents" => content_id,
            "Annots" => vec![Object::Reference(link_id)],
        }
        .into(),
    );
    doc.objects.insert(
        link_id,
        dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => vec![
                Object::Integer(60),
                Object::Integer(620),
                Object::Integer(160),
                Object::Integer(640),
            ],
            "Border" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(0),
            ],
            "A" => dictionary! {
                "S" => "URI",
                "URI" => Object::string_literal("https://example.com"),
            },
        }
        .into(),
    );
    // Корень документа — каталог, а не дерево страниц: на дерево PDFium
    // не открывает файл вовсе.
    let catalog_id = doc.new_object_id();
    doc.objects.insert(
        catalog_id,
        dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        }
        .into(),
    );
    doc.trailer.set("Root", catalog_id);
    let _ = doc.compress();
    doc.save(path).expect("сохранить документ");
}

#[test]
fn a_document_becomes_markdown_with_structure() {
    let sandbox = Sandbox::new("markdown");
    let pdf = sandbox.path("document.pdf");
    make_document(&pdf);

    let output = sandbox.path("document.md");
    convert_from::to_markdown(&source(&pdf), &None, &output).expect("экспорт в Markdown");

    let markdown = std::fs::read_to_string(&output).expect("прочитать Markdown");

    // Заголовок: кегль вдвое больше основного текста.
    assert!(markdown.contains("# Chapter One"), "{}", markdown);
    // Обычный текст — абзацем.
    assert!(
        markdown.contains("Body of the document goes here."),
        "{}",
        markdown
    );
    // Список — пунктами.
    assert!(markdown.contains("- First item"), "{}", markdown);
    assert!(markdown.contains("- Second item"), "{}", markdown);
    // Ссылка — ссылкой.
    assert!(
        markdown.contains("[Read more](https://example.com)"),
        "{}",
        markdown
    );
    // Жирный и курсив — знаками начертания.
    assert!(markdown.contains("**Bold words here**"), "{}", markdown);
    assert!(markdown.contains("*Italic words here*"), "{}", markdown);
    // Таблица — трубами, и её строки не дублируются текстом.
    assert!(markdown.contains("| Item | Count |"), "{}", markdown);
    assert!(markdown.contains("| Nails | 200 |"), "{}", markdown);
    assert!(!markdown.contains("Nails 200"), "{}", markdown);
}
