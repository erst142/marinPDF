//! Примечания и правки — разные вещи, даже когда они пришли из чужой
//! программы. Комментарий должен читаться, а правка (зачёркивание) — нет:
//! иначе список примечаний полнится тем, на что отвечать не нужно. И наше
//! примечание обязано быть жёлтым и называться примечанием, чтобы его не
//! спутать с правкой.

use std::path::{Path, PathBuf};

use lopdf::{Document, Object, dictionary};
use marinpdf_lib::editor::{lines, review};
use marinpdf_lib::ops::{convert_to, SourceRef};
use marinpdf_lib::{pdfdoc, pdfium_engine, util};

/// Временная папка теста: файлы убираются вместе с ней.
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

/// Лист с текстом: на нём и живут пометки.
fn text_pdf(sandbox: &Sandbox, text: &str) -> PathBuf {
    let output = sandbox.path("text.pdf");
    convert_to::text_to_pdf(text, &Default::default(), &output).expect("собрать текстовый PDF");
    output
}

/// Добавить на страницу аннотации чужой программы: комментарий и правку.
fn add_foreign_annotations(path: &Path) {
    let mut doc = Document::load(path).expect("открыть PDF");
    let page_id = doc.get_pages().into_iter().next().expect("страница").1;
    let comment = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Highlight",
        "Rect" => vec![72.into(), 700.into(), 400.into(), 720.into()],
        "QuadPoints" => vec![
            72.into(), 700.into(), 400.into(), 700.into(), 72.into(), 720.into(), 400.into(), 720.into(),
        ],
        "Contents" => pdfdoc::text_string("Поправить дату"),
        "T" => pdfdoc::text_string("Acrobat"),
        "M" => Object::String(b"D:20250102030405Z".to_vec(), lopdf::StringFormat::Literal),
    });
    let edit = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "StrikeOut",
        "Rect" => vec![72.into(), 680.into(), 400.into(), 700.into()],
        "QuadPoints" => vec![
            72.into(), 680.into(), 400.into(), 680.into(), 72.into(), 700.into(), 400.into(), 700.into(),
        ],
        "Contents" => pdfdoc::text_string("Зачёркнуто"),
        "T" => pdfdoc::text_string("Acrobat"),
    });
    doc.get_dictionary_mut(page_id)
        .expect("словарь страницы")
        .set("Annots", Object::Array(vec![comment.into(), edit.into()]));
    pdfdoc::save(&mut doc, path).expect("сохранить PDF");
}

/// Чужой комментарий читается, чужая правка — нет.
#[test]
fn a_foreign_comment_is_read_and_a_foreign_edit_is_not() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("review-foreign");
    let pdf = text_pdf(&sandbox, "Квартальный отчёт за 2026 год.\nВторая строка.");
    add_foreign_annotations(&pdf);

    let threads = review::list(&source(&pdf)).expect("список примечаний");
    assert_eq!(threads.len(), 1, "правка не должна попадать в список примечаний: {threads:?}");
    assert_eq!(threads[0].text, "Поправить дату");
    assert_eq!(threads[0].author.as_deref(), Some("Acrobat"));
}

/// Наше примечание — жёлтое и называется примечанием: и на тексте, и на
/// области. Правка от примечания обязано отличаться и цветом, и смыслом.
#[test]
fn our_comment_is_yellow_and_calls_itself_a_comment() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("review-colour");
    let pdf = text_pdf(&sandbox, "Квартальный отчёт за 2026 год.");
    let line = lines::list(&source(&pdf), 1).expect("строки").lines.into_iter().next().expect("строка");

    let marked = sandbox.path("marked.pdf");
    review::add(
        &source(&pdf),
        &review::ReviewMark {
            page: 1,
            kind: review::MarkKind::Text,
            rects: vec![line.rect],
            text: "Поправить год".into(),
            author: "Автор".into(),
            color: None,
        },
        &marked,
    )
    .expect("примечание к тексту");
    let area = sandbox.path("area.pdf");
    review::add(
        &source(&marked),
        &review::ReviewMark {
            page: 1,
            kind: review::MarkKind::Area,
            rects: vec![line.rect],
            text: "Здесь поправить".into(),
            author: "Автор".into(),
            color: None,
        },
        &area,
    )
    .expect("примечание к области");

    for (path, subtype) in [(&marked, "Highlight"), (&area, "Square")] {
        let doc = Document::load(path).expect("открыть PDF");
        let page_id = doc.get_pages().into_iter().next().expect("страница").1;
        let annots = doc
            .get_dictionary(page_id)
            .expect("словарь страницы")
            .get(b"Annots")
            .expect("аннотации")
            .as_array()
            .expect("массив аннотаций")
            .clone();
        // Пометка нужного вида — среди прочих: в файле с областью лежит ещё
        // и примечание к тексту.
        let dict = annots
            .iter()
            .filter_map(|item| item.as_reference().ok())
            .filter_map(|id| doc.get_dictionary(id).ok())
            .find(|dict| dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(subtype.as_bytes()))
            .unwrap_or_else(|| panic!("пометки вида {subtype} нет: {annots:?}"));
        let subject = lopdf::decode_text_string(dict.get(b"Subj").expect("тема")).expect("текст темы");
        assert_eq!(subject, "Примечание", "пометка должна называться примечанием");
        let colour = dict
            .get(b"C")
            .expect("цвет")
            .as_array()
            .expect("массив цвета")
            .clone();
        let values: Vec<f32> = colour.iter().map(|item| item.as_float().unwrap_or(-1.0)).collect();
        assert_eq!(values.len(), 3, "три канала цвета");
        assert!(
            (values[0] - 1.0).abs() < 0.01 && (values[1] - 0.8314).abs() < 0.01 && values[2].abs() < 0.01,
            "примечание должно быть жёлтым (#ffd400): {values:?}"
        );
    }
}
