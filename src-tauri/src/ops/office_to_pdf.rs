//! Конвертация офисных документов в PDF из командной строки.
//!
//! ## Зачем отдельный режим
//!
//! Пункт контекстного меню Проводника зовёт программу строкой
//! `marinpdf.exe --convert-to-pdf "C:\путь\файл.docx"`. Окно редактора при
//! этом поднимать нельзя: человек нажал пункт в проводнике и ждёт PDF рядом с
//! файлом, а не новый экран редактора. Поэтому режим разбирается **до**
//! инициализации Tauri — иначе WebView2 успел бы подняться, а окно —
//! мигнуть.
//!
//! Что именно делается и как показывается ход работы — в
//! [`crate::ops::shell_job`]: там задание из проводника, окно прогресса и
//! итог.
//!
//! ## Какие форматы
//!
//! Все три семейства Microsoft Office: Word (`.doc`, `.docx`, `.docm`,
//! `.dot`, `.dotx`, `.dotm`, `.rtf`), Excel (`.xls`, `.xlsx`, `.xlsm`,
//! `.xlsb`, `.xlt`, `.xltx`) и PowerPoint (`.ppt`, `.pptx`, `.pptm`, `.pps`,
//! `.ppsx`, `.pot`, `.potx`). Конвертирует их один и тот же движок, и
//! человек ждёт от пункта меню одного: «сделай PDF».
//!
//! ## Куда кладётся результат
//!
//! Рядом с исходником: `документ.docx` → `документ.pdf`. Если такой файл
//! уже есть, подбирается свободное имя — `документ (1).pdf`,
//! `документ (2).pdf`. Молча перезаписывать чужой PDF нельзя: человек может
//! держать рядом выверенную версию.
//!
//! ## Кто конвертирует
//!
//! Движок выбирает [`crate::ops::office`]: Microsoft Office через COM, затем
//! LibreOffice, затем Р7-Офис. Если не установлен ни один — понятная ошибка
//! с указанием, что поставить.

use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::ops::office::{self, OfficeEngineId};
use crate::util;

/// Ключ запуска из контекстного меню проводника.
pub const FLAG: &str = "--convert-to-pdf";

/// Что человек попросил конвертировать.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertRequest {
    /// Файлы, выбранные в проводнике.
    pub files: Vec<PathBuf>,
}

/// Разбирает аргументы запуска (без имени программы).
///
/// Поддержаны две формы: `--convert-to-pdf "файл"` и
/// `--convert-to-pdf="файл"`. Файлов может быть несколько — Проводник так
/// не передаёт, но человек может вызвать команду из командной строки.
pub fn parse_request<I: IntoIterator<Item = String>>(args: I) -> Option<ConvertRequest> {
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
                if !rest.trim().is_empty() {
                    files.push(PathBuf::from(rest));
                }
                continue;
            }
            continue;
        }
        if !arg.trim().is_empty() {
            files.push(PathBuf::from(arg));
        }
    }

    if !seen {
        return None;
    }
    Some(ConvertRequest { files })
}

/// Конвертирует один файл и возвращает путь к готовому PDF.
pub fn convert_file(input: &Path) -> AppResult<PathBuf> {
    if !input.is_file() {
        return Err(AppError::msg(format!(
            "Файл не найден: {}",
            util::path_str(input)
        )));
    }
    let target = free_output_path(input);
    // Пишем во временный файл рядом и только потом ставим на место: если
    // конвертация сорвалась, рядом с документом не остаётся обрезка PDF.
    util::write_via_temp(&target, |temp| {
        office::convert(input, temp, OfficeEngineId::Auto).map_err(|error| hint(error, input))?;
        Ok(())
    })?;
    Ok(target)
}

/// Какое приложение Microsoft Office открывает этот формат.
///
/// Нужно для подсказки: человеку, который кликнул пункт меню над файлом
/// Excel, нужен ответ про Excel, а не про Word.
fn ms_app(extension: &str) -> Option<&'static str> {
    match extension {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "rtf" => Some("Word"),
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" => Some("Excel"),
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" => Some("PowerPoint"),
        _ => None,
    }
}

/// Дополняет отказ подсказкой: для файлов Office нужен установленный редактор.
///
/// Диспетчер офисных пакетов говорит «ни одного офисного пакета» — это верно,
/// но человеку, который кликнул пункт меню, нужен конкретный ответ: что
/// поставить — Word, Excel или PowerPoint.
fn hint(error: AppError, input: &Path) -> AppError {
    let extension = input
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let Some(app) = ms_app(&extension) else {
        return error;
    };
    match error {
        AppError::ToolMissing(text) => AppError::ToolMissing(format!(
            "{text} Для файлов {app} нужен установленный Microsoft {app} или LibreOffice."
        )),
        other => other,
    }
}

/// Свободное имя результата рядом с исходником.
///
/// `документ.pdf`, `документ (1).pdf`, `документ (2).pdf`… Счётчик в имени
/// начинается с единицы: так файл выглядит продолжением первого, а не
/// заменой второго.
pub fn free_output_path(input: &Path) -> PathBuf {
    let dir = input
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = input
        .file_stem()
        .map(|stem| util::sanitize_file_stem(&stem.to_string_lossy()))
        .unwrap_or_else(|| "document".into());

    let mut candidate = dir.join(format!("{stem}.pdf"));
    let mut n = 1;
    while candidate.exists() {
        candidate = dir.join(format!("{} ({n}).pdf", shorten(&stem, n)));
        n += 1;
        if n > 9999 {
            break;
        }
    }
    candidate
}

/// Укорачивает основу имени, чтобы «документ (12).pdf» влезло в 255 символов.
fn shorten(stem: &str, n: usize) -> String {
    let suffix = format!(" ({n}).pdf");
    let limit = 255 - suffix.chars().count();
    if stem.chars().count() <= limit {
        return stem.to_string();
    }
    stem.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_file() {
        let request = parse_request(["--convert-to-pdf".to_string(), r"C:\Документы\отчёт.docx".to_string()])
            .expect("запрос разобран");
        assert_eq!(request.files.len(), 1);
        assert_eq!(request.files[0], PathBuf::from(r"C:\Документы\отчёт.docx"));
    }

    #[test]
    fn parses_several_files() {
        let request = parse_request([
            "--convert-to-pdf".to_string(),
            r"C:\a.docx".to_string(),
            r"C:\b.doc".to_string(),
        ])
        .expect("запрос разобран");
        assert_eq!(request.files.len(), 2);
        assert_eq!(request.files[1], PathBuf::from(r"C:\b.doc"));
    }

    #[test]
    fn parses_inline_form() {
        let request = parse_request([r"--convert-to-pdf=C:\Документы\отчёт.docx".to_string()])
            .expect("запрос разобран");
        assert_eq!(request.files.len(), 1);
        assert_eq!(request.files[0], PathBuf::from(r"C:\Документы\отчёт.docx"));
    }

    #[test]
    fn without_flag_there_is_no_request() {
        assert!(parse_request([r"C:\a.docx".to_string()]).is_none());
        assert!(parse_request(Vec::<String>::new()).is_none());
    }

    #[test]
    fn flag_without_file_is_empty_request() {
        let request = parse_request(["--convert-to-pdf".to_string()]).expect("запрос разобран");
        assert!(request.files.is_empty());
    }

    #[test]
    fn free_name_does_not_overwrite() {
        let dir = std::env::temp_dir().join(format!("marinpdf-word-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("документ.docx");
        std::fs::write(&source, b"x").unwrap();

        let first = free_output_path(&source);
        assert_eq!(first.file_name().unwrap(), "документ.pdf");

        std::fs::write(&first, b"x").unwrap();
        let second = free_output_path(&source);
        assert_eq!(second.file_name().unwrap(), "документ (1).pdf");

        std::fs::write(&second, b"x").unwrap();
        let third = free_output_path(&source);
        assert_eq!(third.file_name().unwrap(), "документ (2).pdf");

        // Первый файл на месте — его не тронули.
        assert!(first.is_file());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn long_names_are_shortened() {
        let stem = "я".repeat(300);
        let short = shorten(&stem, 12);
        let name = format!("{short} (12).pdf");
        assert!(name.chars().count() <= 255, "имя не должно быть длиннее 255 символов");
    }

    #[test]
    fn the_hint_names_the_right_application() {
        // Подсказка должна говорить про то приложение, файл которого человек
        // и открывал: Excel — про Excel, а не про Word.
        assert_eq!(ms_app("docx"), Some("Word"));
        assert_eq!(ms_app("rtf"), Some("Word"));
        assert_eq!(ms_app("xlsx"), Some("Excel"));
        assert_eq!(ms_app("pptx"), Some("PowerPoint"));
        assert_eq!(ms_app("png"), None);
    }
}
