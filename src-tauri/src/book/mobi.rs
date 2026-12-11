//! Разбор MOBI и AZW3 через крейт `mobi`.
//!
//! Крейт берёт на себя PalmDB, сжатие записей и кодировку текста; нам
//! остаётся превратить HTML книги в блоки.
//!
//! ## Иллюстрации
//!
//! В MOBI картинки лежат отдельными записями, а в тексте стоят ссылки вида
//! `<img recindex="00012">`. Крейт отдаёт эти записи готовыми
//! ([`mobi::Mobi::image_records`]), и список там уже очищен от служебных
//! меток (`FLIS`, `FCIS` и прочих) — так же, как считает их KindleUnpack.
//! Поэтому номер из `recindex` — это номер записи в том списке, с единицы.
//!
//! ## Что не получается
//!
//! У AZW3 (KF8) книга двухчастная, и во второй части картинки лежат в
//! ресурсах, которые крейт не отдаёт: у такой книги будет текст без
//! иллюстраций. Текст книги от этого цел.

use std::path::Path;

use crate::error::{AppError, AppResult};

use super::html;
use super::model::{Block, Book, Chapter};

/// Читает книгу MOBI, AZW или AZW3.
pub fn read(path: &Path) -> AppResult<Book> {
    // Крейт `mobi` разбирает файл сам и на битых заголовках паникует вместо
    // ошибки: у части книг границы записей указаны наоборот, и срез по ним
    // выходит задом наперёд. Книга приходит от человека — значит, битый
    // MOBI должен дать сообщение, а не уронить приложение.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read_inner(path)));
    match outcome {
        Ok(result) => result,
        Err(payload) => Err(AppError::msg(format!(
            "MOBI повреждён: разбор прервался на битой записи ({}). \
             Такую книгу открыть нельзя",
            panic_text(&payload)
        ))),
    }
}

/// Текст паники: из коробки это `&str` или `String`.
fn panic_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "причина неизвестна".to_string()
    }
}

/// Разбирает книгу. Паникует только в исключительных случаях — их ловит
/// [`read`].
fn read_inner(path: &Path) -> AppResult<Book> {
    let bytes = std::fs::read(path)
        .map_err(|error| AppError::msg(format!("MOBI не прочитался: {error}")))?;
    let bytes = repair_header(bytes);
    let book = mobi::Mobi::new(bytes).map_err(|error| {
        AppError::msg(format!(
            "MOBI не открылся: {error}. Чаще всего это не MOBI: у MOBI в \
             начале базы имя \"BOOKMOBI\""
        ))
    })?;

    let mut result = Book::default();
    let title = book.title().trim().to_string();
    if !title.is_empty() {
        result.title = Some(title);
    }
    if let Some(author) = book.author() {
        let value = author.trim().to_string();
        if !value.is_empty() {
            result.author = Some(value);
        }
    }

    // Строгий разбор падает на первой же битой записи, а книга от этого
    // цела — поэтому при ошибке берём «мягкий» вариант.
    let content = book
        .content_as_string()
        .unwrap_or_else(|_| book.content_as_string_lossy());
    if content.trim().is_empty() {
        return Err(AppError::msg(
            "В MOBI не нашлось текста: книга разобрана, но пуста",
        ));
    }

    // Картинки книги: отдельные записи, на которые ссылается разметка.
    let images = book.image_records();
    // Внешние картинки: те, что в книге не лежат, а адресованы по сети.
    // Список собираем, ничего не скачивая — сеть трогается только по
    // согласию человека (см. [`super::external`]).
    let missing: std::cell::RefCell<Vec<String>> = std::cell::RefCell::new(Vec::new());

    let (blocks, notes) = html::parse_with_notes(&content, &|reference| match reference {
        html::ImageRef::RecIndex(index) => image_by_index(&images, index),
        // Иллюстрация SVG лежит в разметке целиком — рисуем её.
        html::ImageRef::Svg(markup) => super::svg::rasterize(markup),
        // В MOBI картинка адресуется номером записи, а не именем файла.
        html::ImageRef::Src(_) => None,
        // Картинка по чужому адресу: берём из кэша, а если её там нет —
        // запоминаем адрес и идём дальше. Сеть без согласия не трогаем.
        html::ImageRef::External(url) => match super::external::cached(url) {
            Some(bytes) => Some(bytes),
            None => {
                missing.borrow_mut().push(url.to_string());
                None
            }
        },
    });
    if blocks.is_empty() {
        return Err(AppError::msg(
            "В MOBI не нашлось ни одного абзаца: книга разобрана, но пуста",
        ));
    }
    result.notes = notes;
    result.chapters = split_chapters(blocks);
    result.external = super::external::list(missing.into_inner());
    Ok(result)
}

/// Где в файле начинается заголовок MOBI.
///
/// Запись 0 в базе PalmDB — это «книга PalmDOC»: первые 16 байт — её
/// собственная шапка, а заголовок MOBI начинается сразу за ними.
fn header_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 82 {
        return None;
    }
    let records = u16::from_be_bytes(bytes[76..78].try_into().ok()?) as usize;
    if records == 0 {
        return None;
    }
    let first = u32::from_be_bytes(bytes[78..82].try_into().ok()?) as usize;
    // Обычно заголовок стоит ровно через 16 байт после начала записи.
    let expected = first.checked_add(16)?;
    if bytes.get(expected..expected + 4)? == b"MOBI" {
        return Some(expected);
    }
    let window = bytes.get(first..first.checked_add(64)?)?;
    let at = window.windows(4).position(|pair| pair == b"MOBI")?;
    Some(first + at)
}

/// Чинит заголовок книги, если границы записей указаны неверно.
///
/// У части книг в заголовке MOBI не проставлено `first_content_record` —
/// там стоит 0xFFFF, — и границы оказываются перевёрнуты: крейт `mobi`
/// режет записи по этому диапазону и падает вместо ошибки. У других
/// `first_non_book_index` указывает на начало служебных записей раньше, чем
/// кончается текст, — и тогда читается только оглавление, а книга
/// выглядит пустой.
///
/// Правка делается в памяти: файл на диске не трогаем.
fn repair_header(mut bytes: Vec<u8>) -> Vec<u8> {
    let Some(header) = header_offset(&bytes) else {
        return bytes;
    };
    // Смещения полей — в теле заголовка MOBI: `first_non_book_index` — 56,
    // `first_content_record` — 168, `last_content_record` — 170. Тело
    // начинается через 8 байт после магии «MOBI».
    let first_non_book_at = header + 64;
    let first_content_at = header + 176;
    let last_content_at = header + 178;
    if bytes.len() < last_content_at + 2 {
        return bytes;
    }

    let first_content = u16::from_be_bytes(
        bytes[first_content_at..first_content_at + 2]
            .try_into()
            .unwrap(),
    );
    let last_content =
        u16::from_be_bytes(bytes[last_content_at..last_content_at + 2].try_into().unwrap());
    let first_non_book = u32::from_be_bytes(
        bytes[first_non_book_at..first_non_book_at + 4]
            .try_into()
            .unwrap(),
    );

    // Текст не начат: в этом поле у книги стоит 0xFFFF. Настоящее начало —
    // первая запись после заголовка.
    if first_content == u16::MAX {
        bytes[first_content_at..first_content_at + 2].copy_from_slice(&1u16.to_be_bytes());
    }
    // Конец книги указан раньше, чем кончился текст: читается только
    // оглавление. Отодвигаем границу за последнюю запись текста.
    if last_content != u16::MAX && first_non_book < last_content as u32 {
        bytes[first_non_book_at..first_non_book_at + 4]
            .copy_from_slice(&(last_content as u32 + 1).to_be_bytes());
    }
    // Начало текста позже конца книги — границы перепутаны.
    let first_non_book_now = u32::from_be_bytes(
        bytes[first_non_book_at..first_non_book_at + 4]
            .try_into()
            .unwrap(),
    );
    let first_content_now = u16::from_be_bytes(
        bytes[first_content_at..first_content_at + 2]
            .try_into()
            .unwrap(),
    );
    if first_content_now != u16::MAX && first_content_now as u32 >= first_non_book_now {
        bytes[first_content_at..first_content_at + 2].copy_from_slice(&1u16.to_be_bytes());
    }
    bytes
}

/// Картинка по номеру записи из `recindex`.
///
/// Номер в разметке с единицы, а нулевой встречается в битых файлах старых
/// конвертеров: такой ссылки просто нет, и подставлять ничего не надо.
fn image_by_index(images: &[mobi::record::RawRecord], index: u32) -> Option<Vec<u8>> {
    index
        .checked_sub(1)
        .and_then(|position| images.get(position as usize))
        .map(|record| record.content.to_vec())
}

/// Делит разобранную книгу на главы: каждое название уровня 1 и 2 открывает
/// новую главу, остальное идёт в текущую.
fn split_chapters(blocks: Vec<Block>) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut current = Chapter::default();

    for block in blocks {
        let is_title = matches!(&block, Block::Heading { level, .. } if *level <= 2);
        if is_title {
            if !current.blocks.is_empty() {
                chapters.push(std::mem::take(&mut current));
            }
            if let Block::Heading { runs, .. } = &block {
                let title = runs
                    .iter()
                    .map(|run| run.text.trim())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim()
                    .to_string();
                if !title.is_empty() {
                    current.title = Some(title);
                }
            }
            continue;
        }
        current.blocks.push(block);
    }

    if !current.blocks.is_empty() || current.title.is_some() {
        chapters.push(current);
    }
    chapters
}

#[cfg(test)]
mod tests {
    use super::*;
    use mobi::record::{PdbRecord, RawRecord};

    /// Картинка достаётся по номеру записи из `recindex`.
    #[test]
    fn картинка_берётся_по_номеру_записи() {
        let first = "первая".as_bytes();
        let second = "вторая".as_bytes();
        let images = vec![
            RawRecord {
                record: PdbRecord::default(),
                content: first,
            },
            RawRecord {
                record: PdbRecord::default(),
                content: second,
            },
        ];

        assert_eq!(image_by_index(&images, 1), Some(first.to_vec()));
        assert_eq!(image_by_index(&images, 2), Some(second.to_vec()));
    }

    /// Нулевой номер встречается в битых файлах: такой ссылки просто нет.
    #[test]
    fn нулевой_номер_не_паникует() {
        let images: Vec<RawRecord> = Vec::new();
        assert_eq!(image_by_index(&images, 0), None);
        assert_eq!(image_by_index(&images, 7), None);
    }

    /// Битые границы записей чинятся: на таких книгах крейт `mobi` падал.
    #[test]
    fn битые_границы_записей_чинятся() {
        let mut bytes = vec![0u8; 400];
        bytes[76..78].copy_from_slice(&1u16.to_be_bytes());
        bytes[78..82].copy_from_slice(&100u32.to_be_bytes());
        let header = 100 + 16;
        bytes[header..header + 4].copy_from_slice(b"MOBI");
        bytes[header + 4..header + 8].copy_from_slice(&232u32.to_be_bytes());
        // Текст не начат (0xFFFF), конец книги — запись 105, а последняя
        // запись текста — 120: границы перепутаны в обе стороны.
        bytes[header + 176..header + 178].copy_from_slice(&u16::MAX.to_be_bytes());
        bytes[header + 178..header + 180].copy_from_slice(&120u16.to_be_bytes());
        bytes[header + 64..header + 68].copy_from_slice(&105u32.to_be_bytes());

        let fixed = repair_header(bytes);
        let first_content =
            u16::from_be_bytes(fixed[header + 176..header + 178].try_into().unwrap());
        let first_non_book =
            u32::from_be_bytes(fixed[header + 64..header + 68].try_into().unwrap());
        assert_eq!(first_content, 1, "текст должен начаться с первой записи");
        assert_eq!(
            first_non_book, 121,
            "граница книги — за последней записью текста"
        );
    }

    /// Здоровый заголовок не трогаем: правка должна быть точечной.
    #[test]
    fn здоровый_заголовок_не_меняется() {
        let mut bytes = vec![0u8; 400];
        bytes[76..78].copy_from_slice(&1u16.to_be_bytes());
        bytes[78..82].copy_from_slice(&100u32.to_be_bytes());
        let header = 100 + 16;
        bytes[header..header + 4].copy_from_slice(b"MOBI");
        bytes[header + 4..header + 8].copy_from_slice(&232u32.to_be_bytes());
        bytes[header + 176..header + 178].copy_from_slice(&1u16.to_be_bytes());
        bytes[header + 178..header + 180].copy_from_slice(&120u16.to_be_bytes());
        bytes[header + 64..header + 68].copy_from_slice(&121u32.to_be_bytes());

        let fixed = repair_header(bytes.clone());
        assert_eq!(fixed, bytes, "здоровый заголовок должен остаться как был");
    }
}
