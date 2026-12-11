//! Разбор FictionBook 2.
//!
//! FB2 — это XML в zip-архиве (иногда просто файл `.fb2`). Разбираем его
//! своим кодом, а не крейтом: файлов в коллекции много, и они написаны
//! людьми — половина с битыми тегами, неверной кодировкой и лишними
//! пробелами. Свой разборщик позволяет относиться к этому снисходительно:
//! лишний атрибут не ломает книгу, а неизвестный тег просто пропускается.
//!
//! Кодировка: XML сам объявляет свою в `<?xml encoding="windows-1251"?>`, и
//! разборщик (`quick-xml` с фичей `encoding`) перекодивает текст сам.
//!
//! ## Что приходится терпеть
//!
//! * `<title><p>Глава</p></title>` — заголовок раздела обёрнут в абзац.
//! * Текст без пробелов между тегами: `<p>а<emphasis>б</emphasis>в</p>`.
//!   Пробелы берутся из самого текста, а не ставятся разборщиком: иначе
//!   слова слипнутся или, наоборот, разъедутся.
//! * `href="#id"` у картинок, а сами картинки — в `<binary>` в конце файла.
//! * Ссылки на сущности (`&amp;`, `&#8212;`) приходят отдельными событиями,
//!   а не частью текста: их надо разбирать самому.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use base64::Engine;
use quick_xml::encoding::DecodingReader;
use quick_xml::events::{BytesRef, BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::error::{AppError, AppResult};

use super::model::{Block, Book, Chapter, MediaKind, Run};
use super::text::Text;

/// Что именно мы сейчас набираем в текст.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Acc {
    /// Ничего не набираем: текст вне абзаца игнорируем.
    None,
    Paragraph,
    /// Цитата: набирается с отступом, как в книге.
    Cite,
    /// Строка стихотворения — набирается как абзац, но стихом.
    Verse,
}

/// Потолок на файл книги: книга — это текст с картинками, а не гигабайты.
///
/// В zip-архиве и на диске одинаково: подделанный архив с «книгой» на десяток
/// гигабайт иначе ушёл бы в память целиком.
const MAX_BOOK_BYTES: u64 = 512 * 1024 * 1024;

/// Потолки на чтение книги.
///
/// Отдельная структура, а не константы: тестам нужны маленькие потолки, иначе
/// проверять пришлось бы на файле в полгигабайта (как в [`super::cbz`]).
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Потолок на файл книги.
    book: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { book: MAX_BOOK_BYTES }
    }
}

/// Что набираем в метаданных.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Meta {
    None,
    Title,
    FirstName,
    LastName,
}

/// Читает книгу FB2 из файла.
pub fn read(path: &Path) -> AppResult<Book> {
    let xml = extract_xml(path, Limits::default())?;
    match parse_book(&xml) {
        Ok(book) => Ok(book),
        Err(error) => {
            // Файл без объявления кодировки: русский текст лежит в
            // windows-1251, а разборщик ждёт UTF-8. Такие книги в
            // коллекциях встречаются, и молча получить пустую книгу хуже,
            // чем попробовать ещё раз.
            match recode_windows_1251(&xml) {
                Some(decoded) => parse_book(&decoded).map_err(|_| error),
                None => Err(error),
            }
        }
    }
}

/// Разбирает книгу: сначала иллюстрации, потом текст.
fn parse_book(xml: &[u8]) -> AppResult<Book> {
    let binaries = collect_binaries(xml);
    build(xml, &binaries)
}

/// Перекодирует файл из windows-1251 — если он точно не в UTF-8.
fn recode_windows_1251(xml: &[u8]) -> Option<Vec<u8>> {
    if std::str::from_utf8(xml).is_ok() {
        return None;
    }
    let (decoded, _, _) = encoding_rs::WINDOWS_1251.decode(xml);
    Some(decoded.into_owned().into_bytes())
}

/// Достаёт XML книги: из архива или из самого файла.
fn extract_xml(path: &Path, limits: Limits) -> AppResult<Vec<u8>> {
    let mut head = [0u8; 4];
    let mut file = File::open(path)?;
    let read = file.read(&mut head).unwrap_or(0);

    if &head[..read] == b"PK\x03\x04" {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;
        // Сначала ищем файл с расширением `.fb2` — так его кладёт любая
        // библиотека. Потом — `.xml`, в котором корнем идёт FictionBook:
        // часть сборок называет внутренний файл иначе.
        let mut candidates: Vec<String> = Vec::new();
        for index in 0..archive.len() {
            let Ok(entry) = archive.by_index(index) else {
                continue;
            };
            if entry.is_dir() {
                continue;
            }
            // Имя записи может не декодироваться — тогда запись пропускаем.
            let Ok(name) = entry.name() else {
                continue;
            };
            let name = name.into_owned();
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".fb2") {
                candidates.insert(0, name);
            } else if lower.ends_with(".xml") {
                candidates.push(name);
            }
        }
        for name in candidates {
            let Ok(mut entry) = archive.by_name(&name) else {
                continue;
            };
            // Потолок: подделанный архив может положить внутрь «книгу» на
            // десяток гигабайт, и без потолка мы взяли бы столько же памяти.
            if entry.size() > limits.book {
                return Err(AppError::msg(format!(
                    "Файл книги «{name}» в архиве слишком велик: {} МБ при потолке {} МБ",
                    entry.size() / (1024 * 1024),
                    limits.book / (1024 * 1024)
                )));
            }
            let mut buffer = Vec::new();
            if entry.by_ref().take(limits.book).read_to_end(&mut buffer).is_err() {
                continue;
            }
            if looks_like_fb2(&buffer) {
                return Ok(buffer);
            }
        }
        return Err(AppError::msg(
            "В архиве нет файла с текстом книги: ищем файл `.fb2` или XML с корнем FictionBook",
        ));
    }

    // Голый файл: потолок тот же — «книга» на несколько гигабайт ушла бы
    // в память целиком.
    let size = std::fs::metadata(path)?.len();
    if size > limits.book {
        return Err(AppError::msg(format!(
            "Файл книги слишком велик: {} МБ при потолке {} МБ",
            size / (1024 * 1024),
            limits.book / (1024 * 1024)
        )));
    }
    let bytes = std::fs::read(path)?;
    if !looks_like_fb2(&bytes) {
        return Err(AppError::msg(
            "Это не FB2: в файле нет корневого элемента FictionBook",
        ));
    }
    Ok(bytes)
}

/// Похоже ли содержимое на FB2.
fn looks_like_fb2(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8192)];
    String::from_utf8_lossy(head).contains("FictionBook")
}

/// Первый проход: иллюстрации.
///
/// В FB2 картинки лежат отдельными элементами `<binary>` в конце файла и
/// ссылаются на них через `href="#id"`. Поэтому файл читается дважды:
/// сначала собираем картинки, потом разбираем текст.
fn collect_binaries(xml: &[u8]) -> std::collections::HashMap<String, Vec<u8>> {
    let mut binaries = std::collections::HashMap::new();
    let mut reader = reader(xml);
    let mut buffer = Vec::new();
    let mut id: Option<String> = None;
    let mut payload = String::new();

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(start)) => {
                if local(start.name().as_ref()) == "binary" {
                    id = attribute(&start, "id");
                    payload.clear();
                }
            }
            Ok(Event::End(_)) => {
                if let Some(key) = id.take() {
                    let cleaned: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(cleaned) {
                        binaries.insert(key, bytes);
                    }
                }
            }
            Ok(Event::Decl(declaration)) => {
                apply_declared_encoding(&mut reader, &declaration);
            }
            Ok(Event::Text(text)) => {
                if id.is_some() {
                    payload.push_str(&text.xml10_content());
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                if id.is_some() {
                    payload.push_str(&resolve_reference(&reference));
                }
            }
            Ok(Event::CData(data)) => {
                if id.is_some() {
                    payload.push_str(&data);
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }
    binaries
}

/// Второй проход: текст книги.
fn build(xml: &[u8], binaries: &std::collections::HashMap<String, Vec<u8>>) -> AppResult<Book> {
    let mut reader = reader(xml);
    let mut buffer = Vec::new();

    let mut book = Book::default();
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut current = Chapter::default();

    let mut stack: Vec<String> = Vec::new();
    let mut in_body = false;
    let mut section_depth = 0usize;

    // Набираемый текст: отдельно для абзаца, отдельно для заголовка и
    // отдельно для метаданных — иначе заголовок раздела, обёрнутый в
    // `<p>`, смешался бы с текстом абзаца.
    let mut acc = Acc::None;
    let mut text = Text::new();
    let mut in_title = false;
    let mut title_text = Text::new();
    let mut meta = Meta::None;
    let mut meta_text = Text::new();
    // Имя и фамилия приходят отдельными элементами, а автор нужен целиком:
    // «Иван Петров», а не «Петров».
    let mut first_name: Option<String> = None;
    let mut last_name: Option<String> = None;

    let mut bold = 0usize;
    let mut italic = 0usize;
    let mut errors = 0usize;
    // Адреса из текста: по ним спросят, тянуть ли их из сети.
    let mut missing: Vec<String> = Vec::new();

    loop {
        let event = match reader.read_event_into(&mut buffer) {
            Ok(event) => event,
            Err(_) => {
                // Битый XML не должен обрывать разбор целиком: читаем дальше,
                // но при потоке ошибок сдаёмся — там уже не текст.
                errors += 1;
                if errors > 64 {
                    break;
                }
                continue;
            }
        };

        match event {
            Event::Start(start) => {
                let name = local(start.name().as_ref());
                stack.push(name.clone());
                match name.as_str() {
                    "body" => in_body = true,
                    "section" => {
                        section_depth += 1;
                        if section_depth == 1 {
                            // Новая глава: предыдущую закрываем.
                            if !current.blocks.is_empty() || current.title.is_some() {
                                chapters.push(std::mem::take(&mut current));
                            }
                        }
                    }
                    "title" => {
                        in_title = true;
                        title_text.take();
                    }
                    "subtitle" => acc = Acc::Paragraph,
                    "p" => {
                        if acc == Acc::None {
                            acc = Acc::Paragraph;
                        }
                    }
                    "cite" => acc = Acc::Cite,
                    "v" => acc = Acc::Verse,
                    "strong" => bold += 1,
                    "emphasis" => italic += 1,
                    "book-title" => {
                        meta = Meta::Title;
                        meta_text.take();
                    }
                    "first-name" => {
                        meta = Meta::FirstName;
                        meta_text.take();
                    }
                    "last-name" => {
                        meta = Meta::LastName;
                        meta_text.take();
                    }
                    "image" => push_image(&start, binaries, &mut current),
                    _ => {}
                }
            }
            Event::Empty(empty) => match local(empty.name().as_ref()).as_str() {
                "empty-line" => {
                    if acc == Acc::Paragraph {
                        flush(&mut text, &mut current, acc, &mut missing);
                        acc = Acc::None;
                    }
                }
                "image" => push_image(&empty, binaries, &mut current),
                _ => {}
            },
            Event::End(end) => {
                let name = local(end.name().as_ref());
                if let Some(at) = stack.iter().rposition(|tag| tag == &name) {
                    stack.truncate(at);
                }
                match name.as_str() {
                    "body" => in_body = false,
                    "section" => {
                        if section_depth == 1
                            && (!current.blocks.is_empty() || current.title.is_some())
                        {
                            chapters.push(std::mem::take(&mut current));
                        }
                        section_depth = section_depth.saturating_sub(1);
                    }
                    "title" => {
                        in_title = false;
                        let text = title_text.take_text();
                        if !text.is_empty() {
                            if in_body {
                                if section_depth == 1 {
                                    current.title = Some(text);
                                } else {
                                    current.blocks.push(Block::Heading {
                                        level: (section_depth as u8 + 1).min(6),
                                        runs: vec![Run::plain(text)],
                                    });
                                }
                            } else {
                                book.title = Some(text);
                            }
                        }
                    }
                    "p" | "v" => {
                        // Заголовок раздела обёрнут в `<p>`: его текст мы не
                        // трогаем — он набирается в `title_runs`.
                        if !in_title {
                            flush(&mut text, &mut current, acc, &mut missing);
                            acc = Acc::None;
                        }
                    }
                    "cite" => {
                        flush(&mut text, &mut current, Acc::Cite, &mut missing);
                        acc = Acc::None;
                    }
                    "subtitle" => {
                        flush(&mut text, &mut current, Acc::Paragraph, &mut missing);
                        acc = Acc::None;
                    }
                    "book-title" => {
                        book.title = Some(meta_text.take_text());
                        meta = Meta::None;
                    }
                    "first-name" => {
                        first_name = Some(meta_text.take_text());
                        meta = Meta::None;
                    }
                    "last-name" => {
                        last_name = Some(meta_text.take_text());
                        meta = Meta::None;
                    }
                    "strong" => bold = bold.saturating_sub(1),
                    "emphasis" => italic = italic.saturating_sub(1),
                    _ => {}
                }
            }
            Event::Decl(declaration) => {
                apply_declared_encoding(&mut reader, &declaration);
            }
            Event::Text(node) => {
                // Пустой узел — перенос строки в исходнике. Пробелы между
                // словами разбирает накопитель текста, здесь только текст.
                let piece = node.xml10_content();
                if in_title {
                    title_text.push(&piece, bold > 0, italic > 0);
                } else if meta != Meta::None {
                    meta_text.push(&piece, bold > 0, italic > 0);
                } else if acc != Acc::None {
                    text.push(&piece, bold > 0, italic > 0);
                }
            }
            Event::GeneralRef(reference) => {
                let piece = resolve_reference(&reference);
                if piece.is_empty() {
                    continue;
                }
                if in_title {
                    title_text.push(&piece, bold > 0, italic > 0);
                } else if meta != Meta::None {
                    meta_text.push(&piece, bold > 0, italic > 0);
                } else if acc != Acc::None {
                    text.push(&piece, bold > 0, italic > 0);
                }
            }
            Event::CData(data) => {
                let piece = data.as_ref();
                if in_title {
                    title_text.push(piece, bold > 0, italic > 0);
                } else if meta != Meta::None {
                    meta_text.push(piece, bold > 0, italic > 0);
                } else if acc != Acc::None {
                    text.push(piece, bold > 0, italic > 0);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if !current.blocks.is_empty() || current.title.is_some() {
        chapters.push(current);
    }

    if let Some(title) = &book.title {
        book.title = Some(title.trim().to_string());
    }
    // Автор в FB2 собран из имени и фамилии: по отдельности они идут
    // разными элементами, а в книге нужен один человек.
    let author = match (first_name, last_name) {
        (Some(first), Some(last)) => Some(format!("{first} {last}")),
        (Some(first), None) => Some(first),
        (None, Some(last)) => Some(last),
        (None, None) => None,
    };
    book.author = author.and_then(|author| {
        let author = author.trim();
        if author.is_empty() {
            None
        } else {
            Some(author.to_string())
        }
    });
    book.chapters = chapters;
    // Адреса из текста: про них спросят, тянуть ли их из сети.
    book.external = super::external::list(missing);

    if book.chapters.is_empty() {
        return Err(AppError::msg(
            "В книге не нашлось ни одного раздела с текстом: файл разобран, но пуст",
        ));
    }
    Ok(book)
}

/// Картинка из тега `<image l:href="#id">`.
fn push_image(
    start: &BytesStart,
    binaries: &std::collections::HashMap<String, Vec<u8>>,
    chapter: &mut Chapter,
) {
    let Some(href) = attribute(start, "href") else {
        return;
    };
    let key = href.trim_start_matches('#');
    if let Some(data) = binaries.get(key) {
        chapter.blocks.push(Block::Image {
            data: data.clone(),
        });
    }
}

/// Разборщик с настройками для книг: несовпадение закрывающих тегов не
/// должно обрывать разбор, а пробелы мы схлопываем сами — так пробел
/// рядом со ссылкой на сущность не пропадает.
///
/// Через `DecodingReader`: без него крейт читает поток как UTF-8, и русский
/// FB2 в windows-1251 разваливается на байты.
fn reader(xml: &[u8]) -> Reader<DecodingReader<Cursor<&[u8]>>> {
    let mut reader = Reader::from_reader(DecodingReader::new(Cursor::new(xml)));
    reader.config_mut().check_end_names = false;
    reader
}

/// Переключает декодер на кодировку, объявленную в заголовке XML.
///
/// Вызывать надо сразу после события объявления: пока префикс с заголовком
/// не вычитан, кодировку сменить можно.
fn apply_declared_encoding(
    reader: &mut Reader<DecodingReader<Cursor<&[u8]>>>,
    declaration: &quick_xml::events::BytesDecl,
) {
    if let Some(encoding) = declaration.encoder() {
        reader.get_mut().set_encoding(encoding);
    }
}

/// Имя тега без префикса пространства имён: `l:href` → `href`.
fn local(name: &str) -> String {
    let tail = name.rsplit(':').next().unwrap_or(name);
    tail.to_ascii_lowercase()
}

/// Значение атрибута по имени без префикса.
fn attribute(start: &BytesStart, wanted: &str) -> Option<String> {
    for attribute in start.attributes().flatten() {
        if local(attribute.key.as_ref()) == wanted {
            return attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|value| value.into_owned());
        }
    }
    None
}

/// Раскрывает ссылку на сущность: `&amp;`, `&#8212;`, `&#x2014;`.
fn resolve_reference(reference: &BytesRef) -> String {
    if reference.is_char_ref() {
        return match reference.resolve_char_ref() {
            Ok(Some(ch)) => ch.to_string(),
            _ => String::new(),
        };
    }
    let name = reference.xml10_content();
    super::html::decode_entities(&format!("&{name};"))
}

/// Закрывает накопленный абзац и кладёт его в главу.
///
/// Начертание прогонов сохраняется: `strong` и `emphasis` в книге — это
/// разные начертания, и терять их было бы половиной книги.
fn flush(text: &mut Text, chapter: &mut Chapter, kind: Acc, missing: &mut Vec<String>) {
    text.trim();
    if text.is_empty() {
        text.take();
        return;
    }
    // Абзац из одних адресов — это не текст, а ссылки. На их месте должна
    // стоять либо сама картинка (если её удалось скачать), либо карточка с
    // QR-кодом и гиперссылкой. Правило то же, что и в HTML (см.
    // [`super::html::reference_urls`]).
    if let Some(urls) = super::html::reference_urls(&text.plain()) {
        text.take();
        for url in urls {
            // Тянуть из сети имеет смысл только файл-картинку. Адрес без
            // расширения — это страница сайта: в PDF она всё равно не ляжет,
            // а скачивание полусотни таких адресов — это минуты ожидания
            // впустую. Такая ссылка остаётся карточкой с QR-кодом.
            if !super::external::looks_like_image(&url) {
                chapter.blocks.push(Block::Media {
                    kind: MediaKind::Link,
                    url: Some(url),
                    name: None,
                    title: None,
                });
                continue;
            }
            match super::external::cached(&url) {
                Some(data) => chapter.blocks.push(Block::Image { data }),
                None => {
                    missing.push(url.clone());
                    chapter.blocks.push(Block::Media {
                        kind: MediaKind::Link,
                        url: Some(url),
                        name: None,
                        title: None,
                    });
                }
            }
        }
        return;
    }
    let runs = text.take();
    let block = if kind == Acc::Cite {
        Block::Quote { runs }
    } else {
        Block::Paragraph { runs }
    };
    chapter.blocks.push(block);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Адрес в тексте FB2 — это ссылка: на её месте карточка с QR-кодом, и
    /// про неё спросят, тянуть ли её из сети.
    ///
    /// В книгах адрес стоит отдельной строкой: «Примечание к части» и следом
    /// ссылка на фотографию.
    #[test]
    fn адрес_в_тексте_даёт_карточку_и_попадает_во_внешние() {
        let path = std::env::temp_dir().join(format!(
            "marinpdf-fb2-link-{}.fb2",
            uuid::Uuid::new_v4().simple()
        ));
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"
             xmlns:l="http://www.w3.org/1999/xlink">
<body><section><title>Глава</title><p>Текст главы.</p>
<p>https://example.org/photo-1.jpg</p>
</section></body>
</FictionBook>"#;
        std::fs::write(&path, xml.as_bytes()).expect("записать книгу");
        let book = read(&path).expect("разобрать FB2");
        let _ = std::fs::remove_file(&path);

        let card = book
            .chapters
            .iter()
            .flat_map(|chapter| chapter.blocks.iter())
            .find_map(|block| match block {
                Block::Media {
                    kind: MediaKind::Link,
                    url,
                    ..
                } => Some(url.clone()),
                _ => None,
            })
            .expect("в книге должна быть карточка ссылки");
        assert_eq!(card.as_deref(), Some("https://example.org/photo-1.jpg"));
        assert!(
            book.external
                .iter()
                .any(|item| item.url == "https://example.org/photo-1.jpg"),
            "адрес должен попасть во внешние ресурсы"
        );
    }

    /// Страница сайта — не файл: её не качаем и не спрашиваем про неё.
    ///
    /// В книге с полусотней ссылок на страницы диалог «скачать внешние
    /// файлы» превратился бы в пустые минуты ожидания.
    #[test]
    fn адрес_страницы_даёт_карточку_но_не_попадает_во_внешние() {
        let path = std::env::temp_dir().join(format!(
            "marinpdf-fb2-page-{}.fb2",
            uuid::Uuid::new_v4().simple()
        ));
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"
             xmlns:l="http://www.w3.org/1999/xlink">
<body><section><title>Глава</title><p>Текст главы.</p>
<p>https://vk.com/photo-1_123</p>
</section></body>
</FictionBook>"#;
        std::fs::write(&path, xml.as_bytes()).expect("записать книгу");
        let book = read(&path).expect("разобрать FB2");
        let _ = std::fs::remove_file(&path);

        let card = book
            .chapters
            .iter()
            .flat_map(|chapter| chapter.blocks.iter())
            .find_map(|block| match block {
                Block::Media {
                    kind: MediaKind::Link,
                    url,
                    ..
                } => Some(url.clone()),
                _ => None,
            })
            .expect("в книге должна быть карточка ссылки");
        assert_eq!(card.as_deref(), Some("https://vk.com/photo-1_123"));
        assert!(
            book.external.is_empty(),
            "страницу сайта не предлагаем скачивать: {:?}",
            book.external
        );
    }

    /// Ссылка внутри предложения остаётся текстом.
    #[test]
    fn адрес_внутри_фразы_остаётся_текстом() {
        let path = std::env::temp_dir().join(format!(
            "marinpdf-fb2-inline-{}.fb2",
            uuid::Uuid::new_v4().simple()
        ));
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"
             xmlns:l="http://www.w3.org/1999/xlink">
<body><section><title>Глава</title>
<p>Смотри фото: https://example.org/photo-1.jpg</p>
</section></body>
</FictionBook>"#;
        std::fs::write(&path, xml.as_bytes()).expect("записать книгу");
        let book = read(&path).expect("разобрать FB2");
        let _ = std::fs::remove_file(&path);

        assert!(
            book.external.is_empty(),
            "адрес внутри фразы не тянем из сети"
        );
        let text = book.plain_text();
        assert!(text.contains("example.org"), "{text}");
    }

    /// Книга из архива не читается в память целиком: подделанный zip с
    /// «книгой» на гигабайты — это отказ, а не расход памяти.
    #[test]
    fn слишком_большая_книга_в_архиве_отвергается() {
        use std::io::Write;

        let path = std::env::temp_dir().join(format!(
            "marinpdf-fb2-big-{}.zip",
            uuid::Uuid::new_v4().simple()
        ));
        // Книга на два килобайта: при потолке в килобайт она велика.
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="utf-8"?>
<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0">
<body><section><title>Глава</title><p>Текст.</p>
</section></body>
</FictionBook>"#,
        );
        while xml.len() < 2048 {
            xml.push(' ');
        }
        let file = std::fs::File::create(&path).expect("создать архив");
        let mut writer = zip::ZipWriter::new(file);
        let options: zip::write::SimpleFileOptions =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("book.fb2", options).expect("начать запись");
        writer.write_all(xml.as_bytes()).expect("записать книгу");
        writer.finish().expect("закрыть архив");

        // С обычным потолком такая книга читается.
        extract_xml(&path, Limits::default()).expect("книга должна читаться");

        // А с крошечным — отвергается: память под файл не выделяется.
        let error = extract_xml(&path, Limits { book: 1024 })
            .expect_err("книга больше потолка обязана быть отвергнута");
        assert!(error.to_string().contains("слишком велик"), "{error}");

        let _ = std::fs::remove_file(&path);
    }
}
