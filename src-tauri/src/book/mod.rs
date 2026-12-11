//! Книжные форматы: FB2, EPUB, MOBI/AZW3 и комиксы.
//!
//! ## Зачем это в ядре
//!
//! Книгу можно было бы открывать в браузере — отдав разметку в WebView.
//! Но тогда появилось бы второе место, где живёт документ: свой протокол
//! `book://`, свои правила безопасности, своя история «открыть в
//! marinPDF». В приложении, которое работает с PDF, это лишнее: книга
//! собирается в PDF собственным кодом ([`render`]), и дальше с ней
//! работает всё то же, что с любой другой книгой — правка, поиск,
//! распознавание текста, разметка.
//!
//! ## Как устроено
//!
//! * [`detect`] — определение формата по содержимому файла, а не по
//!   расширению: книгу можно переименовать, и `.fb2` бывает и zip, и XML.
//! * [`fb2`], [`epub`], [`mobi`] — разбор в общую модель.
//! * [`model`] — общая модель: книга, главы, блоки, прогоны.
//! * [`render`] — вёрстка модели в PDF.
//!
//! Каждая глава открывается с нового листа, картинки вписываются в полосу
//! набора, текст набирается шрифтом с поддержкой Unicode и раскладывается по
//! словам.

pub mod cache;
pub mod cbz;
pub mod detect;
pub mod epub;
pub mod external;
pub mod fb2;
pub mod html;
pub mod mobi;
pub mod model;
pub mod qr;
pub mod render;
pub mod svg;
pub mod text;

use std::path::Path;

use crate::error::{AppError, AppResult};

pub use detect::{detect_format, BookFormat};
pub use model::{Block, Book, Chapter, MediaKind, Run};
pub use render::{book_to_pdf, BookLayout};

/// Расширения книжных файлов.
///
/// Расширение — только подсказка: формат определяется по содержимому
/// ([`detect_format`]), и книга, переименованная в `.txt`, всё равно
/// откроется как книга.
pub const EXTENSIONS: &[&str] = &[
    "fb2", "fb2zip", "epub", "mobi", "azw", "azw3", "prc", "cbz", "cbr", "cb7", "cbt",
];

/// Открывает книгу и разбирает её в модель.
///
/// Комикс сюда не попадает: в нём нет текста, и разбирать его как книгу
/// бессмысленно — его собирают картинками ([`cbz::to_pdf`]).
pub fn open(path: &Path) -> AppResult<Book> {
    let format = detect_format(path)?;
    read_as(format, path)
}

/// Разбирает книгу известного формата — без повторного определения.
fn read_as(format: BookFormat, path: &Path) -> AppResult<Book> {
    match format {
        BookFormat::Fb2 => fb2::read(path),
        BookFormat::Epub => epub::read(path),
        BookFormat::Mobi => mobi::read(path),
        BookFormat::Comics => Err(AppError::msg(
            "Это комикс: в нём нет текста, его нужно собрать картинками",
        )),
    }
}

/// Книга, собранная в PDF.
pub struct BookPdf {
    /// Сколько листов получилось.
    pub pages: u32,
    /// На что книга ссылалась вовне: картинки по чужим адресам.
    ///
    /// Те, что уже лежат в кэше, в книгу попали; остальные — нет, и без
    /// согласия человека сеть мы не трогаем.
    pub external: Vec<external::External>,
    /// Замечания к разбору книги: что пришлось починить или потерять.
    ///
    /// Человек должен знать о них до того, как откроет документ.
    pub notes: Vec<String>,
}

/// Приводит книгу к PDF — так же, как любой другой документ.
pub fn to_pdf(path: &Path, output: &Path) -> AppResult<u32> {
    to_pdf_watched(path, output, &|_, _| {}).map(|result| result.pages)
}

/// Внешние ресурсы книги: на что она ссылается вовне.
///
/// Список собирается при разборе, сеть не трогается: скачивать что бы то ни
/// было без согласия человека нельзя.
pub fn external_resources(path: &Path) -> AppResult<Vec<external::External>> {
    let book = open(path)?;
    Ok(book.external)
}

/// Скачивает внешние ресурсы книги — по явному согласию человека.
///
/// Адреса проверяются на входе (см. [`external::check_url`]): книга пришла
/// из чужого файла и не должна уводить приложение внутрь машины.
pub fn fetch_external(path: &Path) -> AppResult<external::Fetched> {
    let book = open(path)?;
    let urls: Vec<String> = book.external.iter().map(|item| item.url.clone()).collect();
    external::fetch_all(&urls)
}

/// То же, но с ходом работы: книга на сотни глав иначе выглядела бы
/// зависшей.
pub fn to_pdf_watched(
    path: &Path,
    output: &Path,
    progress: &(dyn Fn(u32, u32) + Sync),
) -> AppResult<BookPdf> {
    let format = detect_format(path)?;
    if format == BookFormat::Comics {
        let pages = cbz::to_pdf(path, output)?;
        return Ok(BookPdf {
            pages,
            external: Vec::new(),
            notes: Vec::new(),
        });
    }
    let book = read_as(format, path)?;
    // Кэш — только для книг без внешних ресурсов. Их состав зависит от того,
    // что скачано, а ключ кэша этого не знает: положим такую книгу в кэш, и
    // второе открытие покажет другой результат, чем первое.
    // Кэш можно выключить: замеры и корпусная проба должны видеть честную
    // сборку, а не копирование готового файла.
    let cacheable = book.external.is_empty() && cache::enabled();
    if cacheable {
        if let Some(cached) = cache::lookup(path) {
            if std::fs::copy(&cached.pdf, output).is_ok() {
                // Старое убираем попутно: кэш не должен расти без срока.
                cache::sweep();
                return Ok(BookPdf {
                    pages: cached.pages,
                    external: Vec::new(),
                    // Кэш хранит только PDF и число листов: замечания разбора
                    // при кэш-хите не сохраняются.
                    notes: Vec::new(),
                });
            }
        }
    }
    let pages = render::book_to_pdf(
        &book,
        output,
        &render::BookLayout::default(),
        Some(progress),
    )?;
    if cacheable {
        // Ошибка записи в кэш — не ошибка книги: она уже собрана.
        cache::store(path, output, pages);
    }
    if cache::enabled() {
        cache::sweep();
    }
    Ok(BookPdf {
        pages,
        external: book.external,
        notes: book.notes,
    })
}
