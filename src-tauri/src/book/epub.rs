//! Разбор EPUB 2 и 3 через крейт `rbook`.
//!
//! Крейт берёт на себя то, что в EPUB самое скверное: разбор OPF, порядок
//! чтения (`spine`), метаданные и доступ к ресурсам по имени. Нам остаётся
//! превратить содержимое главы в блоки книги.
//!
//! ## Картинки
//!
//! Адрес картинки в главе относителен к самой главе (`../images/fig1.jpg`),
//! а внутри архива путь один. Поэтому картинка ищется по имени файла среди
//! ресурсов манифеста: у главы мы знаем её адрес, у манифеста — точные пути.

use std::path::Path;

use rbook::Epub;

use crate::error::{AppError, AppResult};

use super::html;
use super::model::{Block, Book, Chapter, Run};

/// Читает книгу EPUB.
pub fn read(path: &Path) -> AppResult<Book> {
    let epub = Epub::open(path).map_err(|error| {
        AppError::msg(format!(
            "EPUB не открылся: {error}. Чаще всего это не EPUB: у EPUB первым \
             файлом в архиве лежит `mimetype` со строкой `application/epub+zip`"
        ))
    })?;

    let mut book = Book::default();
    if let Some(title) = epub.metadata().title() {
        let value = title.value().trim().to_string();
        if !value.is_empty() {
            book.title = Some(value);
        }
    }
    if let Some(creator) = epub.metadata().creators().next() {
        let value = creator.value().trim().to_string();
        if !value.is_empty() {
            book.author = Some(value);
        }
    }

    let mut chapters: Vec<Chapter> = Vec::new();
    // Внешние картинки: те, что в архиве не лежат, а адресованы по сети.
    // Список собираем, ничего не скачивая — сеть трогается только по
    // согласию человека (см. [`super::external`]).
    let missing: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());

    // Идём по списку чтения сами, а не через `epub.reader()`: читатель
    // требует от каждой главы быть текстом и на картинке спотыкается. А в
    // `spine` у иллюстрированной книги лежит сама картинка — такой лист
    // книги полноценный, и пропускать его нельзя.
    for entry in epub.spine().iter() {
        let Some(manifest) = entry.manifest_entry() else {
            continue;
        };
        let media_type = manifest.media_type();

        // Картинка в списке чтения: целый лист книги без единого слова.
        if media_type.starts_with("image/") {
            let Ok(bytes) = manifest.read_bytes() else {
                continue;
            };
            // SVG — вектор, а наш вёрстальный код вставляет растр: такой файл
            // надо нарисовать, иначе лист пропускается.
            let data = if media_type == "image/svg+xml" {
                let markup = String::from_utf8_lossy(&bytes).to_string();
                match super::svg::rasterize(&markup) {
                    Some(png) => png,
                    None => continue,
                }
            } else {
                bytes
            };
            let mut chapter = Chapter::default();
            chapter.blocks.push(Block::Image { data });
            chapters.push(chapter);
            continue;
        }

        // Текстовая глава. Одна битая глава не должна закрывать книгу:
        // пропускаем её и идём дальше.
        let Ok(content) = manifest.read_str() else {
            continue;
        };
        let (blocks, notes) = html::parse_with_media_and_notes(
            &content,
            &|reference| match reference {
                html::ImageRef::Src(src) => resolve_image(&epub, src),
                // Иллюстрация SVG лежит в разметке целиком — рисуем её.
                html::ImageRef::Svg(markup) => super::svg::rasterize(markup),
                // В EPUB картинки адресуются именем, а не номером записи.
                html::ImageRef::RecIndex(_) => None,
                // Картинка по чужому адресу: берём из кэша, а если её там нет —
                // запоминаем адрес и идём дальше. Сеть без согласия не трогаем.
                html::ImageRef::External(url) => match super::external::cached(url) {
                    Some(bytes) => Some(bytes),
                    None => {
                        missing.borrow_mut().push(url.to_string());
                        None
                    }
                },
            },
            &|src| media_file(&epub, src),
        );
        // Замечание — с именем главы: в книге на полсотни глав иначе
        // непонятно, где именно иллюстрация оказалась незакрытой.
        let chapter_name = manifest.href().name().decode();
        for note in notes {
            book.notes.push(format!("{chapter_name}: {note}"));
        }
        if blocks.is_empty() {
            continue;
        }

        let mut chapter = Chapter::default();
        // Заголовок главы: первый заголовок в её тексте. Если он есть —
        // глава начинается с него, и в содержимом он не повторяется.
        if let Some(Block::Heading { level, runs }) = blocks.first() {
            if *level <= 2 {
                let title = runs
                    .iter()
                    .map(|run| run.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_string();
                if !title.is_empty() {
                    chapter.title = Some(title);
                    chapter.blocks = blocks[1..].to_vec();
                    chapters.push(chapter);
                    continue;
                }
            }
        }
        chapter.blocks = blocks;
        chapters.push(chapter);
    }

    if chapters.is_empty() {
        return Err(AppError::msg(
            "В EPUB не нашлось ни одной главы с текстом: книга разобрана, но пуста",
        ));
    }
    book.chapters = chapters;
    book.external = super::external::list(missing.into_inner());
    Ok(book)
}

/// Ищет картинку по адресу из главы.
///
/// Адрес вида `../images/fig1.jpg` не совпадает с путём в архиве
/// (`OEBPS/images/fig1.jpg`), поэтому ищем по имени файла.
fn resolve_image(epub: &Epub, src: &str) -> Option<Vec<u8>> {
    let src = decode_percent(src);
    let src = src.split(['?', '#']).next().unwrap_or(&src).to_string();
    if src.is_empty() {
        return None;
    }

    // Сначала точный путь: он есть у книг, где глава лежит в корне архива.
    for candidate in [src.clone(), format!("/{}", src)] {
        if let Ok(bytes) = epub.read_resource_bytes(candidate) {
            return picture(bytes);
        }
    }

    // Потом — по имени файла среди всех картинок книги.
    let wanted = last_segment(&src);
    if wanted.is_empty() {
        return None;
    }
    for image in epub.manifest().images() {
        let name = image.href().name().decode();
        if last_segment(&name) == wanted {
            return image.read_bytes().ok().and_then(picture);
        }
    }
    None
}

/// Готовая картинка: SVG рисуется в растр, остальное идёт как есть.
///
/// PDF вектор не понимает, а наш вёрстальный код вставляет растр — значит
/// иллюстрация SVG обязана стать картинкой, иначе её просто не будет.
fn picture(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if super::external::sniff(&bytes) == Some("svg") {
        let markup = String::from_utf8_lossy(&bytes).to_string();
        return super::svg::rasterize(&markup);
    }
    Some(bytes)
}

/// Файл медиа внутри книги: есть ли он и как зовётся.
///
/// Адрес в разметке относителен к главе (`../audio/track.mp3`), а в архиве
/// путь один — поэтому ищем по имени файла среди ресурсов. Сам файл не
/// читаем: он может весить десятки мегабайт, а нужно только имя.
fn media_file(epub: &Epub, src: &str) -> Option<String> {
    let src = decode_percent(src);
    let src = src.split(['?', '#']).next().unwrap_or(&src).to_string();
    let wanted = last_segment(&src);
    if wanted.is_empty() {
        return None;
    }
    for entry in epub.manifest().iter() {
        let name = entry.href().name().decode();
        if last_segment(&name) == wanted {
            return Some(wanted);
        }
    }
    None
}

/// Последний элемент пути: `a/b/fig1.jpg` → `fig1.jpg`.
fn last_segment(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

/// Раскрывает `%20` и прочие escape-последовательности в адресе.
fn decode_percent(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &text[index + 1..index + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Первый заголовок главы — вынимаем его текст целиком.
#[allow(dead_code)]
fn heading_text(runs: &[Run]) -> String {
    runs.iter()
        .map(|run| run.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
