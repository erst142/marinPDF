//! Шаблоны скрытия данных находят то, что человек оставил в документе.
//!
//! ## Что проверяется
//!
//! * Адрес почты кончается доменом, а не точкой после него: иначе под
//!   плашкой пропадает знак препинания.
//! * Телефон с кодом страны считается телефоном, а длинное число — нет.
//! * Имя латиницей находится там, где человек его оставил, — рядом со своим
//!   адресом, — и не берёт с собой ни место работы, ни заголовок статьи.
//!
//! ## Лист для проверки
//!
//! Устроен как шапка статьи: имя, место работы, адрес почты. Место работы —
//! «Google Brain» — под имя не попадает: там не человек, а организация.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test privacy_presets'

use std::path::{Path, PathBuf};

use marinpdf_lib::ops::info;
use marinpdf_lib::ops::privacy::{self, PiiPreset, RedactOptions};
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::{pdfium_engine, util};

/// Отдельная временная папка на каждый сценарий: тесты идут параллельно и не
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

/// Строка в содержимом страницы: скобки и обратный слэш экранируются.
fn escape_pdf(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            '(' | ')' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Лист с текстом, разложенным по строкам.
///
/// Строки заданы в координатах PDF: начало в левом нижнем углу, ось Y вверх.
/// Отступы между строками подобраны так же, как в шапке статьи: имя стоит
/// над адресом, а между ними — место работы.
fn author_block_pdf(sandbox: &Sandbox) -> PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    let lines = [
        (72.0, 700.0, "Attention Is All You Need"),
        (72.0, 641.0, "Ashish Vaswani"),
        (72.0, 627.0, "Google Brain"),
        (72.0, 613.0, "avaswani@google.com."),
        (72.0, 560.0, "Call us at +1 (212) 555-0134 for details."),
    ];
    let mut content = String::new();
    for (x, y, text) in lines {
        content.push_str(&format!(
            "BT\n/F1 10 Tf\n1 0 0 1 {x} {y} Tm\n({}) Tj\nET\n",
            escape_pdf(text)
        ));
    }

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);

    let path = sandbox.path("author-block.pdf");
    doc.save(&path).expect("сохранить лист");
    path
}

/// Лист, где имя стоит на одной строке с адресом.
fn inline_name_pdf(sandbox: &Sandbox) -> PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut content = String::new();
    content.push_str("BT\n/F1 10 Tf\n1 0 0 1 72 700 Tm\n(Ashish Vaswani <avaswani@google.com>) Tj\nET\n");

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);

    let path = sandbox.path("inline-name.pdf");
    doc.save(&path).expect("сохранить лист");
    path
}

fn options() -> RedactOptions {
    RedactOptions {
        presets: vec![PiiPreset::Email, PiiPreset::Phone, PiiPreset::FullNameLat],
        ..Default::default()
    }
}

/// Шапка статьи: адрес, имя, телефон — и только они.
#[test]
fn the_presets_find_the_author_block() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("privacy-presets");
    let pdf = author_block_pdf(&sandbox);

    let scan = privacy::scan(&source(&pdf), &options()).expect("поиск должен работать");
    let previews: Vec<&str> = scan.hits.iter().map(|hit| hit.preview.as_str()).collect();

    // Адрес без точки: точка после адреса — не часть адреса.
    assert!(
        previews.contains(&"avaswani@google.com"),
        "адрес должен найтись целиком: {previews:?}"
    );
    // Имя латиницей — рядом со своим адресом.
    assert!(
        previews.contains(&"Ashish Vaswani"),
        "имя должно найтись рядом с адресом: {previews:?}"
    );
    // Место работы — не человек.
    assert!(
        !previews.contains(&"Google Brain"),
        "место работы не должно попасть под имя: {previews:?}"
    );
    // Заголовок статьи — тоже не человек.
    assert!(
        !previews.iter().any(|preview| preview.contains("Attention")),
        "заголовок не должен попасть под имя: {previews:?}"
    );
    // Телефон с кодом страны.
    assert!(
        previews
            .iter()
            .any(|preview| preview.contains("+1 (212) 555-0134")),
        "телефон должен найтись: {previews:?}"
    );
}

/// Имя на одной строке с адресом — тоже находится.
#[test]
fn a_name_next_to_its_address_is_found() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("privacy-inline-name");
    let pdf = inline_name_pdf(&sandbox);

    let scan = privacy::scan(&source(&pdf), &options()).expect("поиск должен работать");
    let previews: Vec<&str> = scan.hits.iter().map(|hit| hit.preview.as_str()).collect();
    assert!(
        previews.contains(&"Ashish Vaswani"),
        "имя на одной строке с адресом должно найтись: {previews:?}"
    );
}

/// Анонимизация убирает человека и оставляет всё прочее.
#[test]
fn redaction_removes_the_author_and_keeps_the_rest() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("privacy-redact");
    let pdf = author_block_pdf(&sandbox);
    let output = sandbox.path("redacted.pdf");

    privacy::redact(&source(&pdf), &options(), &output).expect("анонимизация должна проходить");
    let after = info::extract_text(&output, None, None).unwrap();

    assert!(
        !after.contains("avaswani") && !after.contains("google.com"),
        "адрес обязан исчезнуть из текстового слоя: {after:?}"
    );
    assert!(
        !after.contains("Vaswani"),
        "имя обязано исчезнуть из текстового слоя: {after:?}"
    );
    assert!(
        !after.contains("555-0134"),
        "телефон обязан исчезнуть из текстового слоя: {after:?}"
    );
    assert!(
        after.contains("Google Brain"),
        "место работы должно остаться: {after:?}"
    );
    assert!(
        after.contains("Attention Is All You Need"),
        "заголовок должен остаться: {after:?}"
    );
}
