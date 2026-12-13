//! Сквозная проверка ссылок: адрес, перенесённый на другую строку.
//!
//! Адрес в статье переносится: «https://doi.org/10.22416/1382-4376-2026-» на
//! одной строке и «36-2-7-24» на следующей. Это один адрес, и под ссылкой
//! должны лежать обе части: иначе половина адреса не кликается, а сам адрес
//! открывается не тот.

use std::path::{Path, PathBuf};

use lopdf::{dictionary, Document, Object, ObjectId, Stream};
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
    let links = links::page_links(&document, &page, &lines, |x, y| (x, y));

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

/// Две страницы: на первой ссылка на место второй — и по прямому адресу, и по
/// именному назначению.
fn make_document_with_place(path: &Path) {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let first_id = doc.new_object_id();
    let second_id = doc.new_object_id();
    let font_id = doc.new_object_id();
    let content_id = doc.new_object_id();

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
    content.push_str("BT /F1 11 Tf 60 700 Td (see fig. 3) Tj ET\n");
    doc.objects.insert(
        content_id,
        Object::Stream(Stream::new(dictionary! {}, content.into_bytes())),
    );

    // Прямое назначение: страница и точка на ней.
    let direct = doc.new_object_id();
    doc.objects.insert(
        direct,
        dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => vec![60.into(), 695.into(), 80.into(), 706.into()],
            "Border" => vec![0.into(), 0.into(), 0.into()],
            "Dest" => vec![
                Object::Reference(second_id),
                Object::Name(b"XYZ".to_vec()),
                100.into(),
                700.into(),
                0.into(),
            ],
        }
        .into(),
    );
    // Именное назначение: так ссылаются файлы из LaTeX.
    let named = doc.new_object_id();
    doc.objects.insert(
        named,
        dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => vec![100.into(), 695.into(), 120.into(), 706.into()],
            "Border" => vec![0.into(), 0.into(), 0.into()],
            "Dest" => Object::Name(b"fig3".to_vec()),
        }
        .into(),
    );
    // Назначение без горизонтали: вертикаль задана, а X — нет.
    let no_x = doc.new_object_id();
    doc.objects.insert(
        no_x,
        dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => vec![140.into(), 695.into(), 160.into(), 706.into()],
            "Border" => vec![0.into(), 0.into(), 0.into()],
            "Dest" => vec![
                Object::Reference(second_id),
                Object::Name(b"XYZ".to_vec()),
                Object::Null,
                700.into(),
                0.into(),
            ],
        }
        .into(),
    );

    let mut page = |id: ObjectId, annots: Vec<ObjectId>| {
        let mut dict = dictionary! {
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
        };
        dict.set(
            "Annots",
            annots.into_iter().map(Object::Reference).collect::<Vec<_>>(),
        );
        doc.objects.insert(id, dict.into());
    };
    page(first_id, vec![direct, named, no_x]);
    page(second_id, Vec::new());

    doc.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(first_id), Object::Reference(second_id)],
            "Count" => 2,
        }
        .into(),
    );
    let catalog_id = doc.new_object_id();
    doc.objects.insert(
        catalog_id,
        dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "Dests" => dictionary! {
                "fig3" => vec![
                    Object::Reference(second_id),
                    Object::Name(b"XYZ".to_vec()),
                    100.into(),
                    700.into(),
                    0.into(),
                ],
            },
        }
        .into(),
    );
    doc.trailer.set("Root", catalog_id);
    doc.save(path).expect("сохранить документ");
}

/// Ссылка ведёт на место страницы, а не только на страницу.
///
/// Назначение умеет указывать и на конкретное место — рисунок, таблицу, строку.
/// Раньше ядро брало из него только номер страницы, и переход открывал
/// страницу с начала: человек оказывался в начале листа и место искал сам.
///
/// Место ищется у всех трёх назначений: прямое, именное (как в LaTeX) и
/// без горизонтали — там вертикаль задана, а X — нет.
#[test]
fn ссылка_ведёт_на_место_страницы() {
    let sandbox = Sandbox::new("links-place");
    let path = sandbox.path("place.pdf");
    make_document_with_place(&path);

    let document = pdfium_engine::open(&path, None).expect("открыть документ");
    let page = document.pages().get(0).expect("страница");
    let lines = info::page_text_lines(&page).expect("строки текстового слоя");
    let links = links::page_links(&document, &page, &lines, |x, y| (x, y));

    let places: Vec<(u32, Option<f32>)> = links
        .iter()
        .filter_map(|link| match &link.target {
            LinkTarget::Page { page, top } => Some((*page, *top)),
            LinkTarget::Uri { .. } => None,
        })
        .collect();
    assert_eq!(
        places.len(),
        3,
        "все ссылки должны вести на страницу: {places:?}"
    );
    for (page, top) in places {
        assert_eq!(page, 2, "ссылка ведёт на вторую страницу");
        let top = top.expect("у ссылки должно быть место на странице");
        assert!(
            (top - 92.0).abs() < 1.0,
            "место на странице: {top}, а ждали 92 (страница высотой 792)"
        );
    }
}

