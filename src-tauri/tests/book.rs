//! Книжные форматы: от файла до PDF.
//!
//! Фикстуры здесь настоящие: zip с FB2, zip с EPUB, zip с картинками.
//! Проверяется не только разбор, но и результат — что из книги собрался
//! PDF, который открывается и содержит текст.

use std::io::Write;
use std::path::{Path, PathBuf};

use marinpdf_lib::book::{self, BookFormat, Block};
use marinpdf_lib::pdfdoc;

/// Отдельная временная папка на каждый сценарий: тесты идут параллельно и не
/// должны наступать друг другу на файлы.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("marinpdf-book-tests")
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

/// Собирает zip-архив из пар «имя — содержимое».
///
/// Первый файл кладётся без сжатия: так EPUB требует (`mimetype` должен
/// лежать в начале архива), а для остальных это безразлично.
fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
    let file = std::fs::File::create(path).expect("создать архив");
    let mut writer = zip::ZipWriter::new(file);
    let options: zip::write::SimpleFileOptions =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in files {
        writer
            .start_file(*name, options)
            .expect("начать запись файла");
        writer.write_all(bytes).expect("записать файл");
    }
    writer.finish().expect("закрыть архив");
}

/// Текст книги FB2: раздел с заголовком, абзацем и начертаниями.
const FB2_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink">
<description>
  <title-info>
    <genre>prose</genre>
    <author><first-name>Иван</first-name><last-name>Петров</last-name></author>
    <book-title>Записки из подвала</book-title>
  </title-info>
</description>
<body>
  <section>
    <title><p>Глава первая</p></title>
    <p>Обычный текст с <strong>жирным</strong> словом и <emphasis>курсивом</emphasis>.</p>
    <empty-line/>
    <p>Второй абзац.</p>
  </section>
  <section>
    <title><p>Глава вторая</p></title>
    <p>Ещё текст.</p>
  </section>
</body>
</FictionBook>"#;

/// FB2 в zip-архиве.
fn make_fb2(path: &Path) {
    make_zip(path, &[("book.fb2", FB2_XML.as_bytes())]);
}

/// Содержимое EPUB: описание пакета и одна глава.
fn make_epub(path: &Path) {
    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let package = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Электронная книга</dc:title>
    <dc:creator>Анна Иванова</dc:creator>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
    let chapter = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Глава</title></head>
<body><h1>Первая глава</h1><p>Текст главы.</p><p>Второй абзац.</p></body>
</html>"#;
    make_zip(
        path,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", package.as_bytes()),
            ("OEBPS/ch1.xhtml", chapter.as_bytes()),
        ],
    );
}

/// Собирает rar-архив из пар «имя — содержимое».
///
/// Архив собирает сам крейт `rars`: чужих файлов в репозитории не держим,
/// а формат rar нужно проверять настоящим, а не рукописью байтов.
fn make_rar(path: &Path, files: &[(&str, &[u8])]) {
    let mut builder = rars::Builder::new(rars::ArchiveVersion::Rar29);
    for (name, bytes) in files {
        builder
            .add_bytes(name.as_bytes().to_vec(), bytes.to_vec(), None, None)
            .expect("добавить файл в архив");
    }
    let archive = builder.to_bytes().expect("собрать rar-архив");
    std::fs::write(path, archive).expect("записать архив");
}

/// Картинка-заготовка: полосы разного цвета.
fn make_png() -> Vec<u8> {
    let mut image = image::RgbImage::new(40, 60);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgb([(x * 6) as u8, (y * 4) as u8, 128]);
    }
    let mut bytes = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
        .expect("закодировать PNG");
    bytes
}

/// EPUB с главой, где иллюстрация SVG не закрыта.
///
/// Такой разметкой полна половина книг из интернета: закрывающего тега нет,
/// а текст после иллюстрации — есть, и он должен остаться в книге.
fn make_epub_with_broken_svg(path: &Path) {
    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let package = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Электронная книга</dc:title>
    <dc:creator>Анна Иванова</dc:creator>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
    let chapter = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Глава</title></head>
<body><h1>Первая глава</h1><p>Текст главы.</p>
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><circle cx="5" cy="5" r="4"/>
<p>Текст после иллюстрации.</p></body>
</html>"#;
    make_zip(
        path,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", package.as_bytes()),
            ("OEBPS/ch1.xhtml", chapter.as_bytes()),
        ],
    );
}

/// FB2: разбор и сборка в PDF.
#[test]
fn fb2_читается_и_собирается_в_pdf() {
    let sandbox = Sandbox::new("fb2");
    let source = sandbox.path("book.fb2");
    make_fb2(&source);

    assert_eq!(book::detect_format(&source).ok(), Some(BookFormat::Fb2));

    let parsed = book::open(&source).expect("разобрать FB2");
    assert_eq!(parsed.title.as_deref(), Some("Записки из подвала"));
    // Имя и фамилия приходят разными элементами, а автор нужен целиком.
    assert_eq!(parsed.author.as_deref(), Some("Иван Петров"));
    assert_eq!(parsed.chapters.len(), 2);
    assert_eq!(parsed.chapters[0].title.as_deref(), Some("Глава первая"));

    // Начертание не должно теряться: «жирным» — отдельным прогоном.
    let first = parsed.chapters[0]
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Paragraph { runs } => Some(runs),
            _ => None,
        })
        .expect("абзац в первой главе");
    assert!(first.iter().any(|run| run.bold && run.text.contains("жирным")));

    let output = sandbox.path("book.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF");
    assert!(pages >= 2, "каждая глава — свой лист, получилось {pages}");

    let doc = pdfdoc::load(&output, None).expect("PDF открывается");
    assert_eq!(pdfdoc::page_count(&doc), pages);
}

/// EPUB: разбор и сборка в PDF.
#[test]
fn epub_читается_и_собирается_в_pdf() {
    let sandbox = Sandbox::new("epub");
    let source = sandbox.path("book.epub");
    make_epub(&source);

    assert_eq!(book::detect_format(&source).ok(), Some(BookFormat::Epub));

    let parsed = book::open(&source).expect("разобрать EPUB");
    assert_eq!(parsed.title.as_deref(), Some("Электронная книга"));
    assert_eq!(parsed.author.as_deref(), Some("Анна Иванова"));
    assert!(!parsed.chapters.is_empty(), "в книге должны быть главы");

    let output = sandbox.path("book.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF");
    assert!(pages >= 1);

    let doc = pdfdoc::load(&output, None).expect("PDF открывается");
    assert_eq!(pdfdoc::page_count(&doc), pages);
}

/// Незакрытая иллюстрация не должна съедать остаток главы.
///
/// Раньше разбор на незакрытом `<svg>` вставал, и текст после иллюстрации
/// пропадал из книги целиком. Теперь разбор продолжается, а в замечаниях
/// книги сказано, что оформление могло потеряться.
#[test]
fn незакрытая_иллюстрация_не_съедает_главу() {
    let sandbox = Sandbox::new("svg");
    let source = sandbox.path("book.epub");
    make_epub_with_broken_svg(&source);

    let parsed = book::open(&source).expect("разобрать EPUB");
    let text = parsed.plain_text();
    assert!(
        text.contains("Текст после иллюстрации"),
        "текст после незакрытой иллюстрации должен остаться в книге: {text:?}"
    );
    assert!(
        !parsed.notes.is_empty(),
        "о незакрытой иллюстрации должно быть замечание, а замечаний нет"
    );
}

/// Замечания разбора должны доезжать до собранной книги: человек узнаёт о
/// потерянном оформлении из ответа, а не догадывается по готовому файлу.
#[test]
fn замечания_разбора_доезжают_до_собранной_книги() {
    let sandbox = Sandbox::new("notes");
    let source = sandbox.path("book.epub");
    make_epub_with_broken_svg(&source);
    let output = sandbox.path("book.pdf");

    let result = book::to_pdf_watched(&source, &output, &|_, _| {})
        .expect("собрать PDF книги");
    assert!(
        !result.notes.is_empty(),
        "замечания разбора должны доехать до BookPdf, а их нет"
    );
    assert!(output.exists(), "PDF книги должен быть собран");
}

/// Комикс: каждая картинка — свой лист, порядок — по номеру страницы.
#[test]
fn комикс_собирается_по_страницам() {
    let sandbox = Sandbox::new("cbz");
    let source = sandbox.path("comic.cbz");
    let png = make_png();
    make_zip(
        &source,
        &[
            ("010.png", &png),
            ("002.png", &png),
            ("001.png", &png),
        ],
    );

    assert_eq!(book::detect_format(&source).ok(), Some(BookFormat::Comics));

    let output = sandbox.path("comic.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF");
    assert_eq!(pages, 3, "три картинки — три листа");

    let doc = pdfdoc::load(&output, None).expect("PDF открывается");
    assert_eq!(pdfdoc::page_count(&doc), 3);
}

/// CBR — комикс в rar-архиве: те же страницы, тот же порядок.
#[test]
fn rar_комикс_собирается_по_страницам() {
    let sandbox = Sandbox::new("cbr");
    let source = sandbox.path("comic.cbr");
    let png = make_png();
    make_rar(
        &source,
        &[
            ("010.png", &png),
            ("002.png", &png),
            ("001.png", &png),
        ],
    );

    assert_eq!(book::detect_format(&source).ok(), Some(BookFormat::Comics));

    let output = sandbox.path("comic.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF");
    assert_eq!(pages, 3, "три картинки — три листа");

    let doc = pdfdoc::load(&output, None).expect("PDF открывается");
    assert_eq!(pdfdoc::page_count(&doc), 3);
}

/// Solid-архив: страница опирается на распакованную предыдущую, поэтому
/// служебный файл перед страницами нельзя пропустить — его надо отдать
/// «в никуда», иначе распаковщик споткнётся на разрыве цепочки.
#[test]
fn solid_архив_читается_целиком() {
    let sandbox = Sandbox::new("solid");
    let source = sandbox.path("comic.cbr");
    let png = make_png();

    let mut builder = rars::Builder::new(rars::ArchiveVersion::Rar29).solid(true);
    builder
        .add_bytes(
            b"readme.txt".to_vec(),
            "это не страница".as_bytes().to_vec(),
            None,
            None,
        )
        .expect("добавить служебный файл");
    builder
        .add_bytes(b"001.png".to_vec(), png.clone(), None, None)
        .expect("добавить страницу");
    builder
        .add_bytes(b"002.png".to_vec(), png, None, None)
        .expect("добавить страницу");
    let archive = builder.to_bytes().expect("собрать solid-архив");
    std::fs::write(&source, archive).expect("записать архив");

    let output = sandbox.path("comic.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF");
    assert_eq!(pages, 2, "служебный файл — не страница");
}

/// CB7 — комикс в 7z-архиве: те же страницы, тот же порядок.
#[test]
fn семь_z_комикс_собирается_по_страницам() {
    let sandbox = Sandbox::new("cb7");
    let source = sandbox.path("comic.cb7");
    let png = make_png();

    let mut writer = sevenz_rust2::ArchiveWriter::create(&source).expect("создать архив");
    for name in ["010.png", "002.png", "001.png"] {
        let entry = sevenz_rust2::ArchiveEntry::new_file(name);
        writer
            .push_archive_entry(entry, Some(std::io::Cursor::new(png.clone())))
            .expect("добавить страницу");
    }
    writer.finish().expect("записать архив");

    assert_eq!(book::detect_format(&source).ok(), Some(BookFormat::Comics));

    let output = sandbox.path("comic.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF");
    assert_eq!(pages, 3, "три картинки — три листа");

    let doc = pdfdoc::load(&output, None).expect("PDF открывается");
    assert_eq!(pdfdoc::page_count(&doc), 3);
}

/// Формат определяется по содержимому: переименованная книга — книга.
#[test]
fn формат_определяется_по_содержимому() {
    let sandbox = Sandbox::new("rename");
    let source = sandbox.path("book.txt");
    make_fb2(&source);

    assert_eq!(book::detect_format(&source).ok(), Some(BookFormat::Fb2));
    assert!(book::open(&source).is_ok());
}

/// Битая книга — понятная ошибка, а не паника.
#[test]
fn битая_книга_даёт_ошибку_а_не_панику() {
    let sandbox = Sandbox::new("broken");
    let source = sandbox.path("broken.fb2");
    make_zip(&source, &[("book.fb2", b"<FictionBook><body><section>")]);

    let error = book::open(&source).expect_err("битая книга должна дать ошибку");
    assert!(!error.to_string().is_empty());
}

/// Собранная книга — обычный PDF с читаемым текстом.
///
/// Проверяем движком PDFium — тем же, которым текст читает любая программа.
/// Если в шрифте нет `ToUnicode`, слова в поиске и в копировании окажутся
/// «кракозябрами», и книга будет читаться только глазами.
#[test]
fn книга_собирается_в_pdf_с_читаемым_текстом() {
    let sandbox = Sandbox::new("text");
    let source = sandbox.path("book.fb2");
    make_fb2(&source);

    let output = sandbox.path("book.pdf");
    book::to_pdf(&source, &output).expect("собрать PDF");

    let text = marinpdf_lib::ops::info::extract_text(&output, None, None)
        .expect("текст должен извлекаться");
    assert!(
        text.contains("Глава первая"),
        "заголовок главы должен быть в тексте, а получили: {text:?}"
    );
    assert!(
        text.contains("жирным"),
        "текст с начертанием должен быть в тексте, а получили: {text:?}"
    );
}

/// Не-book: приложение говорит, что это не книга, и не молчит.
#[test]
fn не_книга_отвергается() {
    let sandbox = Sandbox::new("notbook");
    let source = sandbox.path("notes.txt");
    std::fs::write(&source, "просто текст, не книга").expect("записать файл");

    assert!(book::detect_format(&source).is_err());
}

/// Русская FB2 в windows-1251: кодировку объявляет сам XML, и разборщик
/// перекодирует текст сам.
#[test]
fn fb2_в_кодировке_windows_1251_читается() {
    let sandbox = Sandbox::new("cp1251");
    let source = sandbox.path("book.fb2");

    // «Книга» и «Текст.» в windows-1251 — по одному байту на букву.
    let mut xml: Vec<u8> = Vec::new();
    xml.extend_from_slice(
        br#"<?xml version="1.0" encoding="windows-1251"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
<body><section><title><p>"#,
    );
    xml.extend_from_slice(&[0xCA, 0xED, 0xE8, 0xE3, 0xE0]); // «Книга»
    xml.extend_from_slice(b"</p></title><p>");
    xml.extend_from_slice(&[0xD2, 0xE5, 0xEA, 0xF1, 0xF2]); // «Текст»
    xml.extend_from_slice(b".</p></section></body></FictionBook>");

    make_zip(&source, &[("book.fb2", &xml)]);

    let parsed = book::open(&source).expect("разобрать FB2 в windows-1251");
    let text = parsed.plain_text();
    assert!(
        text.contains("Книга") && text.contains("Текст"),
        "текст не перекодирован: {text}"
    );
}

/// EPUB, у которого в списке чтения лежат картинки, а не XHTML.
///
/// Так устроены иллюстрированные книги: в `spine` стоит сам файл
/// изображения. Раньше такая книга разбиралась в пустоту — текста в ней
/// нет вовсе, — и человек получал «книга пуста».
#[test]
fn epub_с_картинками_в_списке_чтения_читается() {
    let sandbox = Sandbox::new("epub-image-spine");
    let source = sandbox.path("book.epub");
    let png = make_png();

    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let package = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Альбом</dc:title>
  </metadata>
  <manifest>
    <item id="p1" href="p1.png" media-type="image/png"/>
    <item id="p2" href="p2.png" media-type="image/png"/>
  </manifest>
  <spine>
    <itemref idref="p1"/>
    <itemref idref="p2"/>
  </spine>
</package>"#;
    make_zip(
        &source,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", package.as_bytes()),
            ("OEBPS/p1.png", &png),
            ("OEBPS/p2.png", &png),
        ],
    );

    let parsed = book::open(&source).expect("разобрать EPUB с картинками");
    assert_eq!(
        parsed.chapters.len(),
        2,
        "каждая картинка из списка чтения — отдельная глава"
    );
    assert!(
        parsed
            .chapters
            .iter()
            .all(|chapter| matches!(chapter.blocks.first(), Some(Block::Image { .. }))),
        "в главе должна быть картинка"
    );

    let output = sandbox.path("book.pdf");
    let pages = book::to_pdf(&source, &output).expect("собрать PDF из альбома");
    assert_eq!(pages, 2, "каждая картинка — свой лист");
}

/// Книга без единого листа — ошибка, а не пустой документ.
///
/// Раньше такая книга возвращалась как успех с нулём листов: приложение
/// открывало документ, в котором смотреть нечего. Случается это, когда в
/// книге есть только иллюстрации, и ни одна не вставилась: битый файл или
/// неподдерживаемый формат.
#[test]
fn книга_без_листов_даёт_ошибку() {
    let sandbox = Sandbox::new("no-pages");
    let source = sandbox.path("book.fb2");
    // Картинка есть, но это не картинка: вставить её нельзя, а текста нет.
    // Строка взята в `r##"…"##`: внутри есть `"#` — такая последовательность
    // закрыла бы обычную `r#"…"#` на середине.
    let xml = r##"<?xml version="1.0" encoding="UTF-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"
             xmlns:l="http://www.w3.org/1999/xlink">
<body><section>
<p><image l:href="#broken"/></p>
</section></body>
<binary id="broken" content-type="image/png">bm90IGFuIGltYWdl</binary>
</FictionBook>"##;
    make_zip(&source, &[("book.fb2", xml.as_bytes())]);

    let output = sandbox.path("book.pdf");
    let error = book::to_pdf(&source, &output).expect_err("книга без листов — ошибка");
    assert!(
        error.to_string().contains("листа"),
        "ошибка должна говорить про листы, а получили: {error}"
    );
}

/// EPUB со звуком по внешнему адресу.
///
/// На месте звука в PDF встаёт карточка с QR-кодом: звук PDF не показывает,
/// а ссылка на него остаётся.
fn make_epub_with_audio(path: &Path, url: &str) {
    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let package = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Книга со звуком</dc:title>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
    let chapter = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Глава</title></head>
<body><h1>Глава</h1><p>Текст главы.</p>
<audio src="{url}"></audio>
</body>
</html>"#
    );
    make_zip(
        path,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", package.as_bytes()),
            ("OEBPS/ch1.xhtml", chapter.as_bytes()),
        ],
    );
}

/// Звук по внешнему адресу: на его месте — карточка с QR-кодом.
///
/// Проверяем весь путь: книга → PDF → картинка листа → распознанный код. Код
/// должен читаться тем же движком, которым его прочтёт телефон, — иначе
/// карточка бесполезна.
#[test]
fn внешний_звук_даёт_карточку_с_qr_кодом() {
    let sandbox = Sandbox::new("qr-audio");
    let source = sandbox.path("book.epub");
    let url = "https://example.org/audio/track.mp3";
    make_epub_with_audio(&source, url);

    // В модели книги медиа — отдельный блок с адресом.
    let parsed = book::open(&source).expect("разобрать EPUB со звуком");
    let media = parsed
        .chapters
        .iter()
        .flat_map(|chapter| chapter.blocks.iter())
        .find_map(|block| match block {
            Block::Media { url, .. } => Some(url.clone()),
            _ => None,
        })
        .expect("в книге должно быть медиа");
    assert_eq!(media.as_deref(), Some(url), "адрес должен сохраниться");

    let output = sandbox.path("book.pdf");
    book::to_pdf(&source, &output).expect("собрать PDF");

    // Код ищем на листе — тем же распознавателем, которым пользуется
    // просмотрщик.
    let doc = marinpdf_lib::pdfium_engine::open(&output, None).expect("открыть PDF");
    let total = doc.pages().len();
    assert!(total > 0, "в книге должен быть хоть один лист");
    let mut found: Vec<String> = Vec::new();
    for index in 0..total {
        let sheet = doc.pages().get(index as i32).expect("страница");
        let image = marinpdf_lib::ops::info::render_page_image(&sheet, 200)
            .expect("нарисовать лист");
        for hit in marinpdf_lib::ops::qr::detect(&image) {
            found.push(hit.value);
        }
    }
    assert_eq!(
        found,
        vec![url.to_string()],
        "на листе должен быть ровно один код с адресом звука"
    );
}

/// Медиа внутри книги: QR-кода нет, но остаётся подсказка с именем файла.
///
/// Внешний адрес — это ссылка, на которую можно пойти. Файл внутри книги
/// положить в PDF некуда, и код, ведущий внутрь архива, был бы бессмысленным.
#[test]
fn встроенное_медиа_даёт_подсказку_без_qr_кода() {
    let sandbox = Sandbox::new("qr-inline");
    let source = sandbox.path("book.epub");
    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let package = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Книга со встроенным звуком</dc:title>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="audio" href="audio/track.mp3" media-type="audio/mpeg"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
    let chapter = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Глава</title></head>
<body><h1>Глава</h1><p>Текст главы.</p>
<audio src="audio/track.mp3"></audio>
</body>
</html>"#;
    make_zip(
        &source,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", package.as_bytes()),
            ("OEBPS/ch1.xhtml", chapter.as_bytes()),
        ],
    );

    let parsed = book::open(&source).expect("разобрать EPUB");
    let name = parsed
        .chapters
        .iter()
        .flat_map(|chapter| chapter.blocks.iter())
        .find_map(|block| match block {
            Block::Media { name, .. } => name.clone(),
            _ => None,
        })
        .expect("в книге должно быть медиа");
    assert_eq!(name.as_str(), "track.mp3");

    let output = sandbox.path("book.pdf");
    book::to_pdf(&source, &output).expect("собрать PDF");

    let doc = marinpdf_lib::pdfium_engine::open(&output, None).expect("открыть PDF");
    let total = doc.pages().len();
    let mut codes = 0usize;
    for index in 0..total {
        let sheet = doc.pages().get(index as i32).expect("страница");
        let image =
            marinpdf_lib::ops::info::render_page_image(&sheet, 200).expect("нарисовать лист");
        codes += marinpdf_lib::ops::qr::detect(&image).len();
    }
    assert_eq!(codes, 0, "внутреннему файлу код не нужен");
}

/// Ссылка из текста книги: на месте адреса — карточка с QR-кодом.
///
/// В книгах встречаются примечания, где отдельной строкой стоит адрес
/// картинки, лежащей вовне. Скачать её можно только по согласию человека,
/// а пока её нет, на месте адреса должна стоять карточка: QR-код с адресом и
/// гиперссылка поверх него.
#[test]
fn ссылка_из_текста_даёт_карточку_с_qr_кодом() {
    let sandbox = Sandbox::new("qr-link");
    let source = sandbox.path("book.epub");
    let url = "https://example.org/photo-1.jpg";
    make_epub_with_link(&source, url);

    let parsed = book::open(&source).expect("разобрать EPUB со ссылкой");
    // Про адрес спросят: без согласия сеть не трогаем.
    assert!(
        parsed.external.iter().any(|item| item.url == url),
        "адрес из текста должен попасть во внешние ресурсы"
    );
    // В книге на его месте — карточка.
    let card = parsed
        .chapters
        .iter()
        .flat_map(|chapter| chapter.blocks.iter())
        .find_map(|block| match block {
            Block::Media {
                kind: book::MediaKind::Link,
                url,
                ..
            } => Some(url.clone()),
            _ => None,
        })
        .expect("в книге должна быть карточка ссылки");
    assert_eq!(card.as_deref(), Some(url), "адрес должен сохраниться");

    let output = sandbox.path("book.pdf");
    book::to_pdf(&source, &output).expect("собрать PDF");

    // Код на листе читается тем же движком, которым его прочтёт телефон.
    let doc = marinpdf_lib::pdfium_engine::open(&output, None).expect("открыть PDF");
    let total = doc.pages().len();
    assert!(total > 0, "в книге должен быть хоть один лист");
    let mut found: Vec<String> = Vec::new();
    for index in 0..total {
        let sheet = doc.pages().get(index as i32).expect("страница");
        let image = marinpdf_lib::ops::info::render_page_image(&sheet, 200)
            .expect("нарисовать лист");
        for hit in marinpdf_lib::ops::qr::detect(&image) {
            found.push(hit.value);
        }
    }
    assert_eq!(
        found,
        vec![url.to_string()],
        "на листе должен быть ровно один код с адресом ссылки"
    );
}

/// Ссылка из текста: адрес стоит отдельной строкой, как в примечаниях.
fn make_epub_with_link(path: &Path, url: &str) {
    let container = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let package = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Книга со ссылкой</dc:title>
  </metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
    let chapter = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Глава</title></head>
<body><h1>Глава</h1><p>Примечание к части.</p>
<p>{url}</p>
</body>
</html>"#
    );
    make_zip(
        path,
        &[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", package.as_bytes()),
            ("OEBPS/ch1.xhtml", chapter.as_bytes()),
        ],
    );
}

/// Кэш собранных книг: вторая сборка берётся с диска.
///
/// Сборка книги — самая долгая операция в приложении, и открывают её по
/// многу раз. Готовый PDF лежит на диске под отпечатком файла, поэтому
/// повторное открытие не собирает книгу заново.
#[test]
fn книга_собирается_второй_раз_из_кэша() {
    let sandbox = Sandbox::new("cache");
    let cache_dir = sandbox.path("cache");
    std::env::set_var("MARINPDF_CACHE_DIR", &cache_dir);
    let source = sandbox.path("book.fb2");
    make_fb2(&source);

    let first = sandbox.path("first.pdf");
    let pages = book::to_pdf(&source, &first).expect("собрать PDF");
    assert!(pages > 0, "книга должна собраться в листы");

    let cached = std::fs::read_dir(&cache_dir)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0);
    assert!(cached > 0, "собранная книга должна лечь в кэш");

    // Вторая сборка — из кэша: файл выходит тот же самый.
    let second = sandbox.path("second.pdf");
    let again = book::to_pdf(&source, &second).expect("собрать PDF снова");
    assert_eq!(pages, again, "из кэша книга та же");
    assert_eq!(
        std::fs::read(&first).expect("первая сборка"),
        std::fs::read(&second).expect("вторая сборка"),
        "из кэша должен прийти тот же файл"
    );
}