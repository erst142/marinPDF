//! Сквозная проверка ссылок: адрес, перенесённый на другую строку.
//!
//! Адрес в статье переносится: «https://doi.org/10.22416/1382-4376-2026-» на
//! одной строке и «36-2-7-24» на следующей. Это один адрес, и под ссылкой
//! должны лежать обе части: иначе половина адреса не кликается, а сам адрес
//! открывается не тот.

use std::path::{Path, PathBuf};

use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::ops::info;
use marinpdf_lib::ops::links::{self, LinkTarget};
use marinpdf_lib::pdfium_engine;

/// Отдельная временная папка на сценарий: тесты идут параллельно и не должны
/// наступать друг другу на файлы.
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

/// Страница с адресом, разорванным переносом строки.
fn make_document(path: &Path) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.new_object_id();
    let content_id = doc.new_object_id();
    let font_id = doc.new_object_id();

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
    content.push_str("BT /F1 11 Tf 60 700 Td (https://doi.org/10.22416/1382-4376-2026-) Tj ET\n");
    content.push_str("BT /F1 11 Tf 60 680 Td (36-2-7-24) Tj ET\n");

    doc.objects.insert(
        content_id,
        Object::Stream(Stream::new(dictionary! {}, content.into_bytes())),
    );
    doc.objects.insert(
        page_id,
        dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(612),
                Object::Integer(792),
            ],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => font_id },
            },
            "Contents" => Object::Reference(content_id),
        }
        .into(),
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

/// Адрес, разорванный переносом, — один адрес на двух строках.
#[test]
fn адрес_с_переносом_открывается_целиком() {
    let sandbox = Sandbox::new("links");
    let path = sandbox.path("in.pdf");
    make_document(&path);

    let document = pdfium_engine::open(&path, None).expect("открыть документ");
    let page = document.pages().get(0).expect("страница");
    let lines = info::page_text_lines(&page).expect("строки текстового слоя");
    let links = links::page_links(&page, &lines, |x, y| (x, y));

    let addresses: Vec<String> = links
        .iter()
        .filter_map(|link| match &link.target {
            LinkTarget::Uri { uri } => Some(uri.clone()),
            LinkTarget::Page { .. } => None,
        })
        .collect();
    assert!(
        !addresses.is_empty(),
        "адрес должен быть найден, строки: {:?}",
        lines.iter().map(|line| line.text()).collect::<Vec<_>>()
    );
    for uri in &addresses {
        assert_eq!(
            uri,
            "https://doi.org/10.22416/1382-4376-2026-36-2-7-24",
            "перенос не должен рвать адрес"
        );
    }
    assert_eq!(
        addresses.len(),
        2,
        "адрес лежит на двух строках — под ссылкой обе части"
    );
}
