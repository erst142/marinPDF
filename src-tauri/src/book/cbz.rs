//! Комиксы: CBZ (zip с картинками), CBR (rar с картинками) и то, что из них
//! выходит.
//!
//! Сборка страниц комикса — не вёрстка, а вписывание картинок в лист
//! один к одному. Картинки достаются из архива в память и собираются в PDF
//! через [`crate::ops::convert_to::images_to_pdf_bytes`] — без временных
//! папок: картинки всё равно пришлось бы куда-то писать, а диск на этой
//! машине уже впритык.
//!
//! ## Порядок страниц
//!
//! Страницы называют `001.jpg`, `002.jpg`, …, `010.jpg`, и по алфавиту
//! десятая встала бы раньше второй. Поэтому имена сравниваются по частям:
//! числа — как числа, остальное — как текст.
//!
//! ## CBR
//!
//! CBR — это rar-архив. Распаковывает его крейт `rars`: чистый Rust, без
//! unrar и без C++.
//!
//! ## CB7
//!
//! CB7 — это 7z-архив. Его распаковывает крейт `sevenz-rust2`: тоже чистый
//! Rust. Отличие от rar: ненужный файл можно просто не читать — распаковщик
//! дочитает его сам.
//!
//! ## CBT
//!
//! CBT — это tar: тот самый формат, которым сорок лет назад раскладывали
//! комиксы по дискетам. Читает его крейт `tar` — тоже чистый Rust.
//!
//! ## Solid-архивы
//!
//! В solid-архиве каждая следующая страница опирается на распакованную
//! предыдущую, и пропустить такой участник нельзя — распаковщик на этом
//! споткнётся. Поэтому всё, что не картинка, отдаётся в «никуда»
//! ([`std::io::sink`]): поток проходит, а память не растёт.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::error::{AppError, AppResult};
use crate::ops::convert_to::{images_to_pdf_bytes, ImagesToPdfOptions, Orientation, PagePreset};

pub use super::detect::{
    IMAGE_EXTENSIONS, RAR_SIGNATURE, SEVENZ_SIGNATURE, TAR_SIGNATURE, TAR_SIGNATURE_OFFSET,
};

/// Потолок на одну страницу: страница комикса — это картинка, а не гигабайт.
const MAX_MEMBER_BYTES: u64 = 512 * 1024 * 1024;
/// Потолок на весь архив: комикс — это страницы, а не видео.
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Потолок на память декодера 7z: словарь LZMA и модель PPMd.
///
/// Счётчик это потолок на словарь, а не на весь процесс: распакованные
/// данные считаются отдельно, лимитом на архив.
const SEVENZ_MEMORY_LIMIT_KB: usize = 512 * 1024;
/// Сколько томов многотомного архива мы готовы прочитать.
const MAX_VOLUMES: usize = 64;

/// Потолки на распаковку.
///
/// Отдельная структура, а не константы: тестам нужны маленькие потолки, иначе
/// проверять пришлось бы на архиве в полгигабайта.
#[derive(Debug, Clone, Copy)]
struct Limits {
    /// Потолок на одну страницу.
    member: u64,
    /// Потолок на весь архив.
    total: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            member: MAX_MEMBER_BYTES,
            total: MAX_TOTAL_BYTES,
        }
    }
}

/// Распаковывает страницы комикса и собирает из них PDF.
///
/// Каждая картинка становится своим листом: лист повторяет её пропорции,
/// полей нет — иначе картинка сместилась бы и читалась не с того края.
pub fn to_pdf(input: &Path, output: &Path) -> AppResult<u32> {
    let pages = collect_pages(input, Limits::default())?;
    if pages.is_empty() {
        return Err(AppError::msg(
            "В архиве комикса не нашлось ни одной картинки",
        ));
    }

    let options = ImagesToPdfOptions {
        page: PagePreset::FitImage,
        orientation: Orientation::Auto,
        ..ImagesToPdfOptions::default()
    };
    let outcome = images_to_pdf_bytes(pages, &options, output)?;

    Ok(outcome.page_count)
}

/// Собирает страницы архива: имя файла и содержимое, в порядке чтения.
///
/// Формат архива определяется по подписи, а не по расширению: `.cbz` может
/// лежать rar, а `.cbr` — zip, и переименованный комикс не должен ломаться.
fn collect_pages(archive_path: &Path, limits: Limits) -> AppResult<Vec<(String, Vec<u8>)>> {
    let mut pages = match archive_format(archive_path) {
        ArchiveFormat::Rar => collect_rar_pages(archive_path, limits)?,
        ArchiveFormat::SevenZ => collect_sevenz_pages(archive_path, limits)?,
        ArchiveFormat::Tar => collect_tar_pages(archive_path, limits)?,
        ArchiveFormat::Zip => collect_zip_pages(archive_path, limits)?,
    };

    pages.sort_by(|left, right| natural_cmp(&left.0, &right.0));
    Ok(pages)
}

/// Формат архива.
enum ArchiveFormat {
    Zip,
    Rar,
    SevenZ,
    Tar,
}

/// Определяет формат архива по подписи.
fn archive_format(path: &Path) -> ArchiveFormat {
    let Ok(mut file) = std::fs::File::open(path) else {
        return ArchiveFormat::Zip;
    };
    // Заголовок tar длиннее восьми байт: слово `ustar` лежит на 258-м месте.
    let mut head = [0u8; TAR_SIGNATURE_OFFSET + TAR_SIGNATURE.len()];
    if file.read_exact(&mut head).is_err() {
        // Короткий файл: tar-подписи в нём быть не может.
        return ArchiveFormat::Zip;
    }
    if head.starts_with(RAR_SIGNATURE) {
        ArchiveFormat::Rar
    } else if head.starts_with(SEVENZ_SIGNATURE) {
        ArchiveFormat::SevenZ
    } else if head[TAR_SIGNATURE_OFFSET..].starts_with(TAR_SIGNATURE) {
        ArchiveFormat::Tar
    } else {
        ArchiveFormat::Zip
    }
}

/// Страницы из zip-архива.
fn collect_zip_pages(archive_path: &Path, limits: Limits) -> AppResult<Vec<(String, Vec<u8>)>> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut pages: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total: u64 = 0;

    for index in 0..archive.len() {
        let Ok(entry) = archive.by_index(index) else {
            continue;
        };
        if entry.is_dir() {
            continue;
        }
        // Имя записи может не декодироваться — битая кодировка в имени. Такую
        // запись пропускаем: страницы из неё всё равно не выйдет.
        let Ok(name) = entry.name() else {
            continue;
        };
        let name = name.into_owned();
        if is_hidden(&name) || !is_image(&name) {
            continue;
        }
        let mut bytes = Vec::new();
        // Страницу читаем с потолком: архив может врать о размере.
        if entry
            .take(limits.member + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.is_empty()
        {
            continue;
        }
        total += bytes.len() as u64;
        if total > limits.total || bytes.len() as u64 > limits.member {
            return Err(too_big(archive_path, limits));
        }
        pages.push((file_name(&name), bytes));
    }

    Ok(pages)
}

/// Страницы из 7z-архива.
///
/// Отличие от rar: ненужный файл можно просто не читать — распаковщик сам
/// дочитает и проверит его. В solid-блоке следующая страница опирается на
/// предыдущую, и «пропустить» здесь нельзя, но и не нужно: данные всё равно
/// проходят через декодер.
fn collect_sevenz_pages(archive_path: &Path, limits: Limits) -> AppResult<Vec<(String, Vec<u8>)>> {
    let file = std::fs::File::open(archive_path)?;
    let mut reader = sevenz_rust2::ArchiveReader::new_with_memory_limit(
        file,
        sevenz_rust2::Password::empty(),
        SEVENZ_MEMORY_LIMIT_KB,
    )
    .map_err(|e| sevenz_error(archive_path, &e))?;
    let mut pages: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total: u64 = 0;
    // Потолок превышен: читать дальше смысла нет.
    let mut oversized = false;

    reader
        .for_each_entries(|entry, entry_reader| {
            if entry.is_directory || !entry.has_stream {
                return Ok(true);
            }
            let name = entry.name.clone();
            if is_hidden(&name) || !is_image(&name) {
                // Не читаем: распаковщик дочитает файл сам.
                return Ok(true);
            }
            // Архив может врать о размере, поэтому потолок ставим и на
            // объявленное, и на фактическое число байт.
            if entry.size > limits.member {
                oversized = true;
                return Ok(false);
            }
            let mut bytes = Vec::new();
            entry_reader
                .take(limits.member + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| sevenz_rust2::Error::Io(e, format!("чтение «{name}»").into()))?;
            total += bytes.len() as u64;
            if total > limits.total || bytes.len() as u64 > limits.member {
                oversized = true;
                return Ok(false);
            }
            pages.push((file_name(&name), bytes));
            Ok(true)
        })
        .map_err(|e| sevenz_error(archive_path, &e))?;

    if oversized {
        return Err(too_big(archive_path, limits));
    }

    Ok(pages)
}

/// Страницы из tar-архива.
///
/// CBT — это tar: тот самый формат, которым сорок лет назад раскладывали
/// комиксы по дискетам. Формат простой, и крейт `tar` (чистый Rust, MIT и
/// Apache-2.0) читает его без потерь.
fn collect_tar_pages(archive_path: &Path, limits: Limits) -> AppResult<Vec<(String, Vec<u8>)>> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = tar::Archive::new(file);
    let mut pages: Vec<(String, Vec<u8>)> = Vec::new();
    let mut total: u64 = 0;

    let entries = archive
        .entries()
        .map_err(|error| AppError::msg(format!("Чтение tar-архива: {error}")))?;
    for entry in entries {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry
            .path()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.is_empty() || is_hidden(&name) || !is_image(&name) {
            continue;
        }
        let mut bytes = Vec::new();
        // Страницу читаем с потолком: архив может врать о размере.
        if entry
            .take(limits.member + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.is_empty()
        {
            continue;
        }
        total += bytes.len() as u64;
        if total > limits.total || bytes.len() as u64 > limits.member {
            return Err(too_big(archive_path, limits));
        }
        pages.push((file_name(&name), bytes));
    }

    Ok(pages)
}

/// Архив больше, чем мы готовы распаковать в память.
fn too_big(path: &Path, limits: Limits) -> AppError {
    AppError::msg(format!(
        "Архив «{}» слишком большой: распакованные страницы не влезают в память \
         (потолок — {} МБ)",
        file_name(&path.to_string_lossy()),
        limits.total / (1024 * 1024)
    ))
}

/// Ошибка распаковки 7z — человеческим языком.
fn sevenz_error(path: &Path, error: &sevenz_rust2::Error) -> AppError {
    match error {
        sevenz_rust2::Error::PasswordRequired => AppError::PasswordRequired,
        _ => AppError::msg(format!(
            "Не удалось распаковать 7z-архив «{}»: {}",
            file_name(&path.to_string_lossy()),
            error
        )),
    }
}

/// Страницы из rar-архива.
///
/// Распаковка идёт одним проходом: картинки пишутся в буфер, всё остальное
/// — в «никуда». Отдельный файл на диск не нужен: rar умеет отдавать
/// содержимое участника прямо в поток.
fn collect_rar_pages(archive_path: &Path, limits: Limits) -> AppResult<Vec<(String, Vec<u8>)>> {
    let first = rars::ArchiveReader::read_path(archive_path)
        .map_err(|e| rar_error(archive_path, &e, limits))?;
    let volumes = collect_volumes(archive_path, first, limits)?;

    let options = rars::ArchiveReadOptions::new()
        .with_max_member_output_bytes(limits.member)
        .with_max_total_output_bytes(limits.total);
    let slots: Arc<Mutex<Vec<Slot>>> = Arc::new(Mutex::new(Vec::new()));

    if volumes.len() == 1 {
        volumes[0]
            .extract_with_control(options, |member| {
                Ok(match plan(
                    &member.meta.name_lossy(),
                    member.meta.is_directory,
                    Some(member.meta.unpacked_size),
                    &slots,
                ) {
                    Plan::Skip => rars::ExtractionDecision::Skip,
                    Plan::Discard => {
                        rars::ExtractionDecision::Extract(Box::new(std::io::sink()))
                    }
                    Plan::Keep(writer) => rars::ExtractionDecision::Extract(writer),
                })
            })
            .map_err(|e| rar_error(archive_path, &e, limits))?;
    } else {
        // Многотомный набор спрашивает не «пропустить или нет», а «куда
        // писать»: пропустить там нельзя, поэтому ненужное уходит в никуда.
        rars::extract_volumes_to_with_options(&volumes, options, |meta| {
            Ok(match plan(&meta.name_lossy(), meta.is_directory, None, &slots) {
                Plan::Skip | Plan::Discard => Box::new(std::io::sink()) as Box<dyn Write>,
                Plan::Keep(writer) => writer,
            })
        })
        .map_err(|e| rar_error(archive_path, &e, limits))?;
    }

    let slots = slots.lock().unwrap_or_else(|e| e.into_inner());
    let mut pages: Vec<(String, Vec<u8>)> = Vec::with_capacity(slots.len());
    let mut total: u64 = 0;
    for slot in slots.iter() {
        let bytes = slot.buffer.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if bytes.is_empty() {
            continue;
        }
        // Архив обещал свой размер: не совпало — значит, файл битый, и в PDF
        // такую страницу лучше не тащить.
        if let Some(expected) = slot.expected {
            if expected != 0 && bytes.len() as u64 != expected {
                continue;
            }
        }
        total += bytes.len() as u64;
        if total > limits.total {
            return Err(too_big(archive_path, limits));
        }
        pages.push((slot.name.clone(), bytes));
    }

    Ok(pages)
}

/// Куда складывается содержимое участника архива.
struct Slot {
    /// Имя файла: по нему страница и встаёт в порядок.
    name: String,
    /// Сколько байт архив обещал: `None`, когда размер неизвестен.
    expected: Option<u64>,
    /// Собранное содержимое.
    buffer: Arc<Mutex<Vec<u8>>>,
}

/// Писатель, который складывает поток участника в буфер.
struct SlotWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
}

impl Write for SlotWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut buffer = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        buffer.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Что делать с участником архива.
enum Plan {
    /// Участник пропускается: папка, у которой нет содержимого.
    Skip,
    /// Содержимое уходит в никуда.
    Discard,
    /// Картинка: содержимое собирается в буфер.
    Keep(Box<dyn Write>),
}

/// Что делать с участником архива.
///
/// Картинку забираем, остальное — в «никуда». Отдельный случай — solid-архив:
/// там пропустить участник нельзя, распаковщик споткнётся на разрыве цепочки.
/// Поэтому даже ненужный файл отдаётся в [`std::io::sink`]: поток проходит,
/// а память не растёт.
fn plan(
    name: &str,
    is_directory: bool,
    expected: Option<u64>,
    slots: &Arc<Mutex<Vec<Slot>>>,
) -> Plan {
    // Папку пропускать можно: содержимого у неё нет.
    if is_directory {
        return Plan::Skip;
    }
    if is_hidden(name) || !is_image(name) {
        return Plan::Discard;
    }

    let buffer = Arc::new(Mutex::new(Vec::new()));
    let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
    slots.push(Slot {
        name: file_name(name),
        expected,
        buffer: Arc::clone(&buffer),
    });
    Plan::Keep(Box::new(SlotWriter { buffer }))
}

/// Тома многотомного архива: они лежат рядом с первым.
///
/// Набор томов нужен целиком: файл, разорванный между томами, в одном томе
/// не прочитается.
fn collect_volumes(path: &Path, first: rars::Archive, limits: Limits) -> AppResult<Vec<rars::Archive>> {
    let mut volumes = vec![first];
    if !volumes[0].is_volume() {
        return Ok(volumes);
    }
    while volumes.len() < MAX_VOLUMES {
        let index = volumes.len();
        let Some(next) = volumes[0].volume_path(path, index) else {
            break;
        };
        if !next.is_file() {
            break;
        }
        let archive =
            rars::ArchiveReader::read_path(&next).map_err(|e| rar_error(&next, &e, limits))?;
        volumes.push(archive);
    }
    Ok(volumes)
}

/// Ошибка распаковки — человеческим языком.
fn rar_error(path: &Path, error: &rars::Error, limits: Limits) -> AppError {
    match error.kind() {
        rars::ErrorKind::PasswordRequired => AppError::PasswordRequired,
        rars::ErrorKind::BadPassword => AppError::WrongPassword,
        // Потолок на объём: архив слишком большой. Ответ тот же, что у 7z и
        // zip, — иначе человек увидит «не удалось распаковать» и не поймёт,
        // в чём дело.
        rars::ErrorKind::ResourceLimit => too_big(path, limits),
        _ => AppError::msg(format!(
            "Не удалось распаковать rar-архив «{}»: {}",
            file_name(&path.to_string_lossy()),
            error
        )),
    }
}

/// Имя файла без пути: в архиве картинки лежат в папках, а страницу зовут
/// по имени файла.
///
/// Разделителем может быть и обратная косая черта: архивы, собранные на
/// Windows, пишут путь именно так.
fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

/// Служебные файлы архива: скрытые и папка macOS.
fn is_hidden(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|part| part.starts_with('.') || part == "__MACOSX")
}

/// Похоже ли имя на картинку.
fn is_image(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    IMAGE_EXTENSIONS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

/// Сравнение имён по частям: числа — как числа.
///
/// `10` должно идти после `9`, а не перед ним, как вышло бы по алфавиту.
fn natural_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left_parts = parts(left);
    let mut right_parts = parts(right);
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(a), Some(b)) => {
                let order = match (a.parse::<u64>(), b.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    _ => a.cmp(&b),
                };
                if order != std::cmp::Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// Делит имя на части: числа и всё остальное.
fn parts(name: &str) -> impl Iterator<Item = &str> {
    let mut out: Vec<&str> = Vec::new();
    let bytes = name.as_bytes();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let digit = bytes[index].is_ascii_digit();
        let mut end = index + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() == digit {
            end += 1;
        }
        out.push(&name[start..end]);
        start = end;
        index = end;
    }
    out.into_iter()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Временная папка на один сценарий: тесты идут параллельно.
    fn sandbox(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join("marinpdf-cbz-tests")
            .join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        dir
    }

    /// Страницы идут в порядке чтения, а не по алфавиту: иначе десятая
    /// встала бы раньше второй.
    #[test]
    fn страницы_сортируются_по_числу() {
        let mut names = vec![
            "10.jpg".to_string(),
            "2.jpg".to_string(),
            "1.jpg".to_string(),
        ];
        names.sort_by(|left, right| natural_cmp(left, right));
        assert_eq!(names, vec!["1.jpg", "2.jpg", "10.jpg"]);
    }

    /// Служебные файлы архива — не страницы.
    #[test]
    fn скрытые_файлы_пропускаются() {
        assert!(is_hidden("__MACOSX/._page.jpg"));
        assert!(is_hidden(".hidden/page.jpg"));
        assert!(!is_hidden("pages/page.jpg"));
    }

    /// Страница — это картинка; всё прочее в архиве — нет.
    #[test]
    fn картинки_опознаются_по_расширению() {
        assert!(is_image("page01.JPG"));
        assert!(is_image("page01.png"));
        assert!(!is_image("page01.txt"));
        assert!(!is_image("readme"));
    }

    /// Архивы, собранные на Windows, пишут путь обратной косой чертой:
    /// страницу всё равно надо звать по имени файла.
    #[test]
    fn имя_файла_берётся_после_любого_разделителя() {
        assert_eq!(file_name("pages\\001.jpg"), "001.jpg");
        assert_eq!(file_name("pages/001.jpg"), "001.jpg");
        assert_eq!(file_name("001.jpg"), "001.jpg");
    }

    /// 7z: страница больше потолка — понятная ошибка, а не память на всю
    /// машину.
    #[test]
    fn потолок_останавливает_разбор_7z() {
        let dir = sandbox("7z");
        let path = dir.join("comic.cb7");

        let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("создать архив");
        let entry = sevenz_rust2::ArchiveEntry::new_file("001.png");
        writer
            .push_archive_entry(entry, Some(std::io::Cursor::new(vec![7u8; 4096])))
            .expect("добавить страницу");
        writer.finish().expect("записать архив");

        // Потолок меньше страницы: разбор должен остановиться.
        let error = collect_sevenz_pages(
            &path,
            Limits {
                member: 64,
                total: 4096,
            },
        )
        .expect_err("потолок должен остановить разбор");
        assert!(
            error.to_string().contains("слишком большой"),
            "не то сообщение: {error}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Zip: тот же потолок на весь архив.
    #[test]
    fn потолок_останавливает_разбор_zip() {
        let dir = sandbox("zip");
        let path = dir.join("comic.cbz");

        let file = std::fs::File::create(&path).expect("создать архив");
        let mut writer = zip::ZipWriter::new(file);
        let options: zip::write::SimpleFileOptions =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer
            .start_file("001.png", options)
            .expect("начать запись файла");
        std::io::Write::write_all(&mut writer, &vec![7u8; 4096]).expect("записать файл");
        writer.finish().expect("закрыть архив");

        let error = collect_zip_pages(
            &path,
            Limits {
                member: 4096,
                total: 64,
            },
        )
        .expect_err("потолок должен остановить разбор");
        assert!(
            error.to_string().contains("слишком большой"),
            "не то сообщение: {error}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// RAR: та же проверка. Потолок у rar свой, встроенный в крейт, — важно,
    /// чтобы его ошибка превышения лимита отдавалась тем же ответом, что и у
    /// 7z и zip, а не «не удалось распаковать».
    #[test]
    fn потолок_останавливает_разбор_rar() {
        let dir = sandbox("rar");
        let path = dir.join("comic.cbr");

        let mut builder = rars::Builder::new(rars::ArchiveVersion::Rar29);
        builder
            .add_bytes(b"001.png".to_vec(), vec![7u8; 4096], None, None)
            .expect("добавить страницу");
        let archive = builder.to_bytes().expect("собрать архив");
        std::fs::write(&path, archive).expect("записать архив");

        let error = collect_rar_pages(
            &path,
            Limits {
                member: 64,
                total: 4096,
            },
        )
        .expect_err("потолок должен остановить разбор");
        assert!(
            error.to_string().contains("слишком большой"),
            "не то сообщение: {error}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tar: страницы читаются по именам, а лишнее — мимо.
    #[test]
    fn tar_комикс_собирается_по_страницам() {
        let dir = sandbox("tar");
        let path = dir.join("comic.cbt");

        let file = std::fs::File::create(&path).expect("создать архив");
        let mut builder = tar::Builder::new(file);
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "002.png", &b"2222"[..])
            .expect("добавить страницу");
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "readme.txt", &b"not a page"[..])
            .expect("добавить файл");
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "001.png", &b"111"[..])
            .expect("добавить страницу");
        builder.into_inner().expect("закрыть архив");

        let pages = collect_pages(&path, Limits::default()).expect("прочитать страницы");
        assert_eq!(pages.len(), 2);
        // Порядок — по числу в имени, а не по порядку в архиве.
        assert_eq!(pages[0].0, "001.png");
        assert_eq!(pages[1].0, "002.png");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tar: тот же потолок на весь архив.
    #[test]
    fn потолок_останавливает_разбор_tar() {
        let dir = sandbox("tar-limit");
        let path = dir.join("comic.cbt");

        let file = std::fs::File::create(&path).expect("создать архив");
        let mut builder = tar::Builder::new(file);
        let mut header = tar::Header::new_gnu();
        header.set_size(4096);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "001.png", &vec![7u8; 4096][..])
            .expect("добавить страницу");
        builder.into_inner().expect("закрыть архив");

        let error = collect_tar_pages(
            &path,
            Limits {
                member: 4096,
                total: 64,
            },
        )
        .expect_err("потолок должен остановить разбор");
        assert!(
            error.to_string().contains("слишком большой"),
            "не то сообщение: {error}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Формат архива определяется по подписи: tar отличается подписью не в
    /// начале файла, а в заголовке первого блока.
    #[test]
    fn tar_опознаётся_по_подписи() {
        let dir = sandbox("tar-sign");
        let path = dir.join("comic.cbt");

        let file = std::fs::File::create(&path).expect("создать архив");
        let mut builder = tar::Builder::new(file);
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "001.png", &b"1"[..])
            .expect("добавить страницу");
        builder.into_inner().expect("закрыть архив");

        assert!(matches!(
            archive_format(&path),
            ArchiveFormat::Tar
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
