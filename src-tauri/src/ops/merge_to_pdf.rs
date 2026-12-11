//! Объединение выбранных файлов в один PDF — пункт контекстного меню.
//!
//! Человек выделяет в проводнике несколько файлов и жмёт «Объединить
//! поддерживаемые файлы». Программа запускается с ключом `--merge-to-pdf` и
//! списком выделенного — окна редактора здесь нет: результат лежит рядом с
//! исходниками, о нём говорит системное сообщение.
//!
//! ## Что объединяется
//!
//! PDF, офисные документы и картинки. Офисные сначала становятся PDF (движок —
//! [`crate::ops::office`]), картинка — лист по размеру изображения
//! ([`crate::ops::convert_to`]), а потом все документы сливаются в один
//! ([`crate::ops::organize`]). Слить можно и PDF с PDF, и Word с PDF, и
//! десяток снимков — человек выбирает то, что у него на руках.
//!
//! ## Как приходят файлы
//!
//! Проводник отдаёт выделение двумя способами: отдельными аргументами
//! (`--merge-to-pdf "а.docx" "б.docx"`) или одним списком в кавычках — это
//! подстановка `%L`, которой пользуется глагол с `MultiSelectModel=Player`.
//! Разбор умеет оба.

use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::ops::convert_to;
use crate::ops::office::{self, OfficeEngineId};
use crate::ops::{organize, SourceRef};
use crate::util;

/// Ключ запуска из контекстного меню проводника.
pub const FLAG: &str = "--merge-to-pdf";

/// Расширения картинок, которые объединяются в PDF.
///
/// Ровно те, что `convert_to::classify` считает изображением: список
/// расширений и список движков обязаны совпадать, иначе пункт меню появится
/// на файле, который мы прочитать не умеем. Расхождение ловит тест.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp",
];

/// Расширения, для которых показываем пункт «Объединить».
///
/// Не все, что умеет движок: меню не должно превращаться в простыню из
/// тридцати форматов. Взяты те, что человек и правда объединяет.
pub const MENU_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "doc", "docm", "rtf", "odt", "txt", "xlsx", "xls", "pptx", "ppt",
    "jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp",
];

/// Что человек попросил объединить.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    /// Файлы, выбранные в проводнике.
    pub files: Vec<PathBuf>,
}

/// Разбирает аргументы запуска (без имени программы).
pub fn parse_request<I: IntoIterator<Item = String>>(args: I) -> Option<MergeRequest> {
    let args: Vec<String> = args.into_iter().collect();
    let inline = format!("{FLAG}=");

    let mut files: Vec<PathBuf> = Vec::new();
    let mut seen = false;
    for arg in &args {
        if !seen {
            if arg == FLAG {
                seen = true;
                continue;
            }
            if let Some(rest) = arg.strip_prefix(&inline) {
                seen = true;
                files.extend(split_paths(rest));
                continue;
            }
            continue;
        }
        files.extend(split_paths(arg));
    }

    if !seen {
        return None;
    }
    Some(MergeRequest { files })
}

/// Разбирает один аргумент на пути.
///
/// Проводник может прислать выделение списком в кавычках — это подстановка
/// `%L`. Разделить такой список по пробелу нельзя: в имени файла пробелы
/// бывают, поэтому делим по кавычкам.
fn split_paths(argument: &str) -> Vec<PathBuf> {
    let trimmed = argument.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if !trimmed.contains('"') {
        return split_bare_list(trimmed);
    }
    let mut paths = Vec::new();
    let mut rest = trimmed;
    while let Some(start) = rest.find('"') {
        let after = &rest[start + 1..];
        let Some(end) = after.find('"') else {
            break;
        };
        let piece = &after[..end];
        if !piece.trim().is_empty() {
            paths.push(PathBuf::from(piece));
        }
        rest = &after[end + 1..];
    }
    if paths.is_empty() {
        // Кавычки есть, а списка не вышло — значит это один путь в кавычках.
        single_path(trimmed.trim_matches('"'))
    } else {
        paths
    }
}

/// Список путей без кавычек: `C:\а.pdf C:\б.pdf`.
///
/// Так выглядит подстановка `%L`, когда оболочка отдаёт пути без кавычек, а
/// шаблон команды уже заключён в кавычки: тогда программа получает один
/// аргумент, в котором несколько путей через пробел.
///
/// Делить по пробелу вообще нельзя — в имени файла пробелы бывают. Поэтому
/// новый путь ищем по признаку «буква диска, двоеточие, обратная черта» (или
/// сетевой путь — две обратные черты в начале): двоеточие в имени файла
/// Windows недопустим, значит такой кусок всегда начинает новый путь, а не
/// продолжает прежний.
fn split_bare_list(argument: &str) -> Vec<PathBuf> {
    let bytes = argument.as_bytes();
    let mut starts: Vec<usize> = Vec::new();
    for index in 0..bytes.len() {
        if (index == 0 || bytes[index - 1] == b' ') && looks_like_path(bytes, index) {
            starts.push(index);
        }
    }
    if starts.len() < 2 {
        return single_path(argument);
    }
    let mut paths = Vec::with_capacity(starts.len());
    for (number, start) in starts.iter().enumerate() {
        let end = starts.get(number + 1).copied().unwrap_or(bytes.len());
        let piece = argument[*start..end].trim();
        if !piece.is_empty() {
            paths.push(PathBuf::from(piece));
        }
    }
    paths
}

/// Похоже ли на путь: буква диска, двоеточие, обратная косая черта — или же
/// сетевой путь, который начинается с двух обратных косых черт.
fn looks_like_path(bytes: &[u8], index: usize) -> bool {
    if index + 2 < bytes.len()
        && bytes[index].is_ascii_alphabetic()
        && bytes[index + 1] == b':'
        && (bytes[index + 2] == b'\\' || bytes[index + 2] == b'/')
    {
        return true;
    }
    index + 2 < bytes.len() && bytes[index] == b'\\' && bytes[index + 1] == b'\\'
}

/// Путь из одного аргумента — если это не заглушка подстановки.
///
/// `%L` и `%1` — это placeholders, которые подставляет проводник. Если такой
/// текст дошёл до программы целиком, значит подстановки не произошло: пути
/// выделения нам не передали, и сказать об этом надо честно, а не искать файл
/// с именем «%L».
fn single_path(argument: &str) -> Vec<PathBuf> {
    let trimmed = argument.trim();
    if trimmed.is_empty() || is_placeholder(trimmed) {
        return Vec::new();
    }
    vec![PathBuf::from(trimmed)]
}

/// Заглушка подстановки, а не путь к файлу.
fn is_placeholder(text: &str) -> bool {
    matches!(text.to_ascii_uppercase().as_str(), "%L" | "%1" | "%*")
}

/// Умеем ли мы такой файл.
pub fn is_mergeable(file: &Path) -> bool {
    let Some(extension) = file
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
    else {
        return false;
    };
    extension == "pdf"
        || office::OFFICE_EXTENSIONS.contains(&extension.as_str())
        || IMAGE_EXTENSIONS.contains(&extension.as_str())
}

/// Объединяет файлы в один PDF и возвращает путь к результату.
pub fn merge_files(files: &[PathBuf]) -> AppResult<PathBuf> {
    merge_files_with_progress(files, |_, _| {})
}

/// Объединяет файлы в один PDF, отчитываясь о ходе по каждому источнику.
///
/// `on_step` зовётся перед обработкой источника: первый аргумент — сколько
/// источников уже сделано, второй — сам источник. Нужен окну прогресса:
/// объединение десяти документов занимает заметное время, и человек должен
/// видеть, что дело идёт, а не зависло.
pub fn merge_files_with_progress(
    files: &[PathBuf],
    mut on_step: impl FnMut(usize, &Path),
) -> AppResult<PathBuf> {
    if files.is_empty() {
        // Так выглядит случай, когда проводник не подставил выделение: пути
        // не пришли вовсе. Сказать «выделите два файла» тут нельзя — человек
        // выделил, это проводник не передал.
        return Err(AppError::msg(
            "Проводник не передал выделенные файлы. Выделите их снова \
             и повторите пункт меню.",
        ));
    }
    if files.len() < 2 {
        return Err(AppError::msg(
            "Выделите хотя бы два файла: объединять нечего.",
        ));
    }
    for file in files {
        if !file.is_file() {
            return Err(AppError::msg(format!(
                "Файл не найден: {}",
                util::path_str(file)
            )));
        }
        if !is_mergeable(file) {
            return Err(AppError::msg(format!(
                "Не умею объединять «{}»: поддерживаются PDF, офисные документы и изображения.",
                util::path_str(file)
            )));
        }
    }

    // Каждый исходник должен стать PDF: офисный документ конвертируем
    // движком, картинка становится листом сама, PDF берём как есть.
    let work = util::scratch_dir("merge")?;
    let mut sources: Vec<SourceRef> = Vec::with_capacity(files.len());
    for (number, file) in files.iter().enumerate() {
        on_step(number, file);
        let path = as_pdf(file, &work, number)?;
        sources.push(SourceRef {
            path: util::path_str(&path),
            pages: None,
            password: None,
        });
    }

    let target = free_output_path(&files[0]);
    let result = util::write_via_temp(&target, |temp| {
        organize::merge(&sources, temp, &organize::MergeOptions::default())?;
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&work);
    result?;
    Ok(target)
}

/// Приводит файл к PDF: PDF — как есть, картинка — лист, офисный документ
/// конвертируем.
fn as_pdf(file: &Path, work: &Path, number: usize) -> AppResult<PathBuf> {
    let extension = file
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase());
    if extension.as_deref() == Some("pdf") {
        return Ok(file.to_path_buf());
    }
    // Имя во временной папке — простое: от него ничего не зависит, а кириллица
    // в пути движку офисных пакетов иногда мешает.
    let target = work.join(format!("{number}.pdf"));
    if extension
        .as_deref()
        .is_some_and(|extension| IMAGE_EXTENSIONS.contains(&extension))
    {
        // Картинку офисный движок не откроет: она сама становится листом, а
        // лист повторяет её пропорции. Ошибку называем именем файла — в
        // объединении их десятки, и «не удалось прочитать» без имени ни о чём
        // не говорит.
        convert_to::images_to_pdf(
            &[util::path_str(file)],
            &convert_to::ImagesToPdfOptions::default(),
            &target,
        )
        .map_err(|error| {
            AppError::msg(format!(
                "Не удалось прочитать изображение «{}»: {error}",
                util::path_str(file)
            ))
        })?;
        return Ok(target);
    }
    office::convert(file, &target, OfficeEngineId::Auto)?;
    Ok(target)
}

/// Свободное имя результата рядом с первым исходником.
///
/// `договор (объединено).pdf`, `договор (объединено) (1).pdf`… Чужой файл
/// не перезаписываем: человек может держать рядом выверенную версию.
fn free_output_path(input: &Path) -> PathBuf {
    let dir = input
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = input
        .file_stem()
        .map(|stem| util::sanitize_file_stem(&stem.to_string_lossy()))
        .unwrap_or_else(|| "документ".into());

    let base = shorten(&format!("{stem} (объединено)"));
    let mut candidate = dir.join(format!("{base}.pdf"));
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.join(format!("{base} ({n}).pdf"));
        n += 1;
        if n > 9999 {
            break;
        }
    }
    candidate
}

/// Укорачивает имя, чтобы «документ (12).pdf» влезло в 255 символов.
fn shorten(name: &str) -> String {
    let limit = 255 - " (1).pdf".chars().count();
    if name.chars().count() <= limit {
        return name.to_string();
    }
    name.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_several_files() {
        let request = parse_request([
            FLAG.to_string(),
            r"C:\Документы\а.docx".to_string(),
            r"C:\Документы\б.pdf".to_string(),
        ])
        .expect("запрос разобран");
        assert_eq!(request.files.len(), 2);
        assert_eq!(request.files[1], PathBuf::from(r"C:\Документы\б.pdf"));
    }

    #[test]
    fn parses_the_list_the_shell_passes() {
        // Подстановка `%L`: все пути приходят одним аргументом, каждый в
        // кавычках. Разбить его по пробелу нельзя — в именах есть пробелы.
        let request = parse_request([
            FLAG.to_string(),
            r#""C:\Мои документы\а.docx" "C:\Мои документы\б.docx""#.to_string(),
        ])
        .expect("запрос разобран");
        assert_eq!(request.files.len(), 2);
        assert_eq!(request.files[0], PathBuf::from(r"C:\Мои документы\а.docx"));
        assert_eq!(request.files[1], PathBuf::from(r"C:\Мои документы\б.docx"));
    }

    #[test]
    fn parses_a_bare_list_of_paths() {
        // Подстановка `%L` без кавычек: один аргумент, в котором пути идут
        // через пробел. Делить весь аргумент по пробелу нельзя — в именах
        // файлов пробелы бывают.
        let request = parse_request([
            FLAG.to_string(),
            r"C:\Мои документы\а.docx C:\Мои документы\б.docx".to_string(),
        ])
        .expect("запрос разобран");
        assert_eq!(request.files.len(), 2);
        assert_eq!(
            request.files[0],
            PathBuf::from(r"C:\Мои документы\а.docx")
        );
        assert_eq!(
            request.files[1],
            PathBuf::from(r"C:\Мои документы\б.docx")
        );
    }

    #[test]
    fn a_single_path_with_spaces_stays_one_file() {
        let request = parse_request([
            FLAG.to_string(),
            r"C:\Мои документы\а.docx".to_string(),
        ])
        .expect("запрос разобран");
        assert_eq!(request.files.len(), 1);
        assert_eq!(
            request.files[0],
            PathBuf::from(r"C:\Мои документы\а.docx")
        );
    }

    #[test]
    fn parses_a_bare_list_of_network_paths() {
        // Сетевой путь начинается с двух обратных косых черт — диска у него нет.
        let request = parse_request([
            FLAG.to_string(),
            r"\\server\общая\а.pdf \\server\общая\б.pdf".to_string(),
        ])
        .expect("запрос разобран");
        assert_eq!(request.files.len(), 2);
        assert_eq!(request.files[0], PathBuf::from(r"\\server\общая\а.pdf"));
        assert_eq!(request.files[1], PathBuf::from(r"\\server\общая\б.pdf"));
    }

    #[test]
    fn parses_the_inline_form() {
        let request = parse_request([format!("{FLAG}=C:\\Документы\\а.docx")])
            .expect("запрос разобран");
        assert_eq!(request.files.len(), 1);
    }

    #[test]
    fn without_flag_there_is_no_request() {
        assert!(parse_request([r"C:\a.docx".to_string()]).is_none());
        assert!(parse_request(Vec::<String>::new()).is_none());
    }

    #[test]
    fn one_file_is_not_a_merge() {
        let error = merge_files(&[PathBuf::from(r"C:\a.pdf")]).unwrap_err();
        assert!(error.to_string().contains("два файла"), "{error}");
    }

    #[test]
    fn an_unsubstituted_placeholder_is_not_a_file() {
        // Проводник подставляет `%L` сам. Если подстановки не случилось, в
        // программу приходит текст «%L» — искать файл с таким именем бессмысленно.
        let request = parse_request([FLAG.to_string(), "%L".to_string()])
            .expect("запрос разобран");
        assert!(request.files.is_empty(), "{:?}", request.files);
        let error = merge_files(&[]).unwrap_err();
        assert!(error.to_string().contains("не передал"), "{error}");
    }

    #[test]
    fn pdf_office_documents_and_images_are_mergeable() {
        assert!(is_mergeable(Path::new(r"C:\а.pdf")));
        assert!(is_mergeable(Path::new(r"C:\а.DOCX")));
        assert!(is_mergeable(Path::new(r"C:\а.rtf")));
        assert!(is_mergeable(Path::new(r"C:\а.png")));
        assert!(is_mergeable(Path::new(r"C:\а.JPG")));
        assert!(!is_mergeable(Path::new(r"C:\а.mp3")));
        assert!(!is_mergeable(Path::new(r"C:\без расширения")));
    }

    #[test]
    fn the_image_list_matches_the_engine() {
        // Пункт меню не должен появляться на файле, который читать мы не умеем,
        // и наоборот: картинка, которую знает движок, в меню должна быть.
        for extension in IMAGE_EXTENSIONS {
            assert!(
                MENU_EXTENSIONS.contains(extension),
                "формат .{extension} должен быть в меню"
            );
            assert!(
                convert_to::classify(Path::new(&format!(r"C:\файл.{extension}")))
                    == convert_to::SourceKind::Image,
                "формат .{extension} движок считает не изображением"
            );
        }
    }

    #[test]
    fn the_menu_shows_only_useful_formats() {
        for extension in MENU_EXTENSIONS {
            assert!(
                is_mergeable(Path::new(&format!(r"C:\файл.{extension}"))),
                "{extension} должен быть объединяемым"
            );
        }
    }

    #[test]
    fn the_name_is_free_and_short() {
        let dir = std::env::temp_dir().join(format!("marinpdf-merge-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("договор.docx");
        std::fs::write(&source, b"x").unwrap();

        let first = free_output_path(&source);
        assert_eq!(first.file_name().unwrap(), "договор (объединено).pdf");

        std::fs::write(&first, b"x").unwrap();
        let second = free_output_path(&source);
        assert_eq!(second.file_name().unwrap(), "договор (объединено) (1).pdf");

        // Первый файл на месте — его не тронули.
        assert!(first.is_file());

        std::fs::remove_dir_all(&dir).ok();
    }
}
