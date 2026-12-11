//! Определение книжного формата по содержимому файла, а не по расширению.
//!
//! Расширение врёт: `.fb2` бывает и zip-архивом, и голым XML; `.epub` —
//! zip с `mimetype`; `.mobi` — PalmDOC с заголовком `BOOKMOBI`. Поэтому
//! сначала смотрим сигнатуру, а расширение используем только как подсказку.
//!
//! Определение по содержимому нужно ещё и потому, что книгу можно переименовать:
//! перетащенный в приложение `book.dat` с zip-подписью — это всё равно EPUB.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::error::{AppError, AppResult};

/// Формат книги, который ядро умеет читать.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookFormat {
    /// FictionBook 2: XML, обычно в zip.
    Fb2,
    /// EPUB 2 или 3: zip с OPF и XHTML.
    Epub,
    /// MOBI, AZW, AZW3 (KF8), PRC.
    Mobi,
    /// Комиксы: CBZ (zip с картинками), CBR (rar), CB7 (7z).
    Comics,
}

impl BookFormat {
    /// Человеческое имя формата — для сообщений об ошибке.
    pub fn title(self) -> &'static str {
        match self {
            BookFormat::Fb2 => "FictionBook 2",
            BookFormat::Epub => "EPUB",
            BookFormat::Mobi => "MOBI/AZW3",
            BookFormat::Comics => "комиксы",
        }
    }
}

/// Подпись zip-архива.
const ZIP_SIGNATURE: &[u8] = b"PK\x03\x04";
/// Подпись rar-архива. Одинакова у RAR4 и RAR5, различается только восьмой
/// байт.
pub const RAR_SIGNATURE: &[u8] = b"Rar!\x1a\x07";
/// Подпись 7z-архива.
pub const SEVENZ_SIGNATURE: &[u8] = b"7z\xBC\xAF\x27\x1C";
/// Слово `ustar` в заголовке tar-архива.
pub const TAR_SIGNATURE: &[u8] = b"ustar";
/// Смещение подписи tar: она не в начале файла, а в заголовке первого блока.
pub const TAR_SIGNATURE_OFFSET: usize = 257;
/// Расширения картинок, из которых состоит комикс.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff", "avif",
];

/// Потолок на запись `mimetype`: там лежит одна короткая строка.
const MIMETYPE_LIMIT: u64 = 4096;
/// Потолок на число записей в архиве: книга — это файлы, а не миллион пустых.
const MAX_ARCHIVE_ENTRIES: usize = 65_536;

/// Потолки на разбор архива.
///
/// Отдельная структура, а не константы: тестам нужны маленькие потолки, иначе
/// проверять пришлось бы на архиве в полгигабайта (как в [`super::cbz`]).
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Потолок на запись `mimetype`.
    mimetype: u64,
    /// Потолок на число записей в архиве.
    entries: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            mimetype: MIMETYPE_LIMIT,
            entries: MAX_ARCHIVE_ENTRIES,
        }
    }
}

/// Определяет формат книги по файлу.
///
/// Возвращает ошибку, если это не книга в известном формате: приложение
/// должно сказать «не поддерживается», а не молча открыть пустоту.
pub fn detect_format(path: &Path) -> AppResult<BookFormat> {
    let mut head = [0u8; 1024];
    let mut file = File::open(path)?;
    let read = file.read(&mut head).unwrap_or(0);
    let head = &head[..read];

    if head.starts_with(ZIP_SIGNATURE) {
        return detect_zip(path, Limits::default());
    }
    if head.starts_with(RAR_SIGNATURE) {
        // rar — это CBR: комикс в rar-архиве. Распаковывает [`super::cbz`].
        return Ok(BookFormat::Comics);
    }
    if head.starts_with(SEVENZ_SIGNATURE) {
        // 7z — это CB7: комикс в 7z-архиве. Тоже [`super::cbz`].
        return Ok(BookFormat::Comics);
    }
    if head.len() > TAR_SIGNATURE_OFFSET + TAR_SIGNATURE.len()
        && &head[TAR_SIGNATURE_OFFSET..TAR_SIGNATURE_OFFSET + TAR_SIGNATURE.len()] == TAR_SIGNATURE
    {
        // tar — это CBT: комикс в tar-архиве. Тоже [`super::cbz`].
        return Ok(BookFormat::Comics);
    }
    // MOBI: PalmDOC, у которого имя книги в заголовке базы. Подпись стоит
    // на 60-м байте, поэтому смотрим не начало файла.
    if head.len() > 68 && &head[60..68] == b"BOOKMOBI" {
        return Ok(BookFormat::Mobi);
    }
    // Голый FB2: XML с корнем FictionBook.
    if looks_like_fb2(head) {
        return Ok(BookFormat::Fb2);
    }
    // Голый EPUB без zip — так бывает после распаковки; в XML нет признака
    // формата, и разобрать его можно только по содержимому OPF.
    if looks_like_opf(head) {
        return Ok(BookFormat::Epub);
    }

    Err(AppError::msg(format!(
        "Формат файла «{}» не похож ни на одну книгу",
        path.extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_else(|| "без расширения".into())
    )))
}

/// Формат внутри zip-архива: книга или комикс.
fn detect_zip(path: &Path, limits: Limits) -> AppResult<BookFormat> {
    let file = File::open(path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    // Число записей ограничиваем: центральный каталог подделанного архива
    // сам по себе бывает на сотни мегабайт, и читать его целиком — тоже
    // расход памяти.
    if archive.len() > limits.entries {
        return Err(AppError::msg(format!(
            "В архиве слишком много файлов ({}): это не книга",
            archive.len()
        )));
    }
    let mut has_fb2 = false;
    let mut has_images = false;
    let mut has_container = false;
    // Кандидаты на XML: их содержимое смотрим отдельно, когда архив уже
    // прочитан: держать две открытые записи одного архива нельзя.
    let mut xml_candidates: Vec<String> = Vec::new();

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

        // EPUB объявляет себя первым файлом архива — читаем и смотрим.
        if lower == "mimetype" {
            let mut entry = entry;
            // Запись читаем с потолком: подделанный архив может положить
            // «mimetype» на десяток гигабайт, и без потолка столько же
            // памяти ушло бы уже при открытии файла.
            let mut head = Vec::new();
            let _ = entry.by_ref().take(limits.mimetype).read_to_end(&mut head);
            if String::from_utf8_lossy(&head).trim() == "application/epub+zip" {
                return Ok(BookFormat::Epub);
            }
        }
        // У EPUB без `mimetype` остаётся `META-INF/container.xml` — он
        // указывает на описание пакета. Без этой проверки книга с
        // картинками выглядела бы комиксом.
        if lower == "meta-inf/container.xml" {
            has_container = true;
        }
        if lower.ends_with(".fb2") {
            has_fb2 = true;
        }
        if lower.ends_with(".xml") && !has_fb2 {
            xml_candidates.push(name);
        }
        if IMAGE_EXTENSIONS
            .iter()
            .any(|ext| lower.ends_with(&format!(".{ext}")))
        {
            has_images = true;
        }
    }

    if has_fb2 {
        return Ok(BookFormat::Fb2);
    }
    if has_container {
        return Ok(BookFormat::Epub);
    }

    // Внутри архива с книгой может лежать .fb2 без расширения — так
    // сохраняют некоторые сборки. Смотрим содержимое кандидата.
    for name in xml_candidates {
        let Ok(mut entry) = archive.by_name(&name) else {
            continue;
        };
        let mut head = Vec::new();
        let _ = entry.by_ref().take(4096).read_to_end(&mut head);
        if looks_like_fb2(&head) {
            return Ok(BookFormat::Fb2);
        }
    }

    if has_images {
        return Ok(BookFormat::Comics);
    }
    Err(AppError::msg(
        "В архиве нет ни книги, ни картинок: это не FB2, не EPUB и не комикс",
    ))
}

/// Похоже ли начало файла на FB2.
fn looks_like_fb2(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    text.contains("FictionBook")
}

/// Похоже ли начало файла на OPF — описание пакета EPUB.
fn looks_like_opf(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    text.contains("<package") && text.contains("http://www.idpf.org/2007/opf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;

    /// Собирает zip из пар «имя — содержимое».
    fn make_zip(path: &Path, files: &[(&str, &[u8])]) {
        let file = File::create(path).expect("создать архив");
        let mut writer = zip::ZipWriter::new(file);
        let options: zip::write::SimpleFileOptions =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in files {
            writer.start_file(*name, options).expect("начать запись файла");
            writer.write_all(bytes).expect("записать файл");
        }
        writer.finish().expect("закрыть архив");
    }

    /// Временный файл под архив.
    fn scratch(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "marinpdf-detect-{tag}-{}.zip",
            uuid::Uuid::new_v4().simple()
        ))
    }

    /// Честный `mimetype` — это EPUB.
    #[test]
    fn epub_определяется_по_mimetype() {
        let path = scratch("epub");
        make_zip(&path, &[("mimetype", b"application/epub+zip")]);
        assert_eq!(detect_format(&path).ok(), Some(BookFormat::Epub));
        let _ = std::fs::remove_file(&path);
    }

    /// Запись `mimetype` читается с потолком: подделанный архив может положить
    /// туда «mimetype» на десяток гигабайт, и без потолка столько же памяти
    /// ушло бы уже при открытии файла.
    ///
    /// Проверяем сам потолок: с крошечным потолком честный `mimetype`
    /// обрезается — и книга перестаёт быть EPUB.
    #[test]
    fn mimetype_читается_с_потолком() {
        let path = scratch("mimetype");
        make_zip(&path, &[("mimetype", b"application/epub+zip")]);
        let limits = Limits {
            mimetype: 10,
            entries: MAX_ARCHIVE_ENTRIES,
        };
        assert!(
            !matches!(detect_zip(&path, limits), Ok(BookFormat::Epub)),
            "потолок не применён: запись читалась целиком"
        );
        let _ = std::fs::remove_file(&path);
    }

    /// Архив с десятками тысяч записей — не книга: центральный каталог сам по
    /// себе занимает память.
    #[test]
    fn архив_с_лишними_записями_отвергается() {
        let path = scratch("entries");
        make_zip(
            &path,
            &[
                ("mimetype", b"application/epub+zip"),
                ("a.txt", b"a"),
                ("b.txt", b"b"),
            ],
        );
        let limits = Limits {
            mimetype: MIMETYPE_LIMIT,
            entries: 2,
        };
        let error = detect_zip(&path, limits)
            .expect_err("лишние записи обязаны быть отвергнуты");
        assert!(
            error.to_string().contains("слишком много файлов"),
            "{error}"
        );
        let _ = std::fs::remove_file(&path);
    }
}
