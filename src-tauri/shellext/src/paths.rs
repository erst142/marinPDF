//! Путь к программе, выбранные файлы и запуск конвертации.
//!
//! Расширение живёт отдельно от программы: DLL лежит в папке установки, а
//! программа может быть перенесена. Поэтому путь к ней берём из реестра —
//! туда его кладёт установщик и ядро приложения, — а если там пусто, ищем
//! рядом с собой.

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
use windows::Win32::UI::Shell::{IShellItemArray, SIGDN_FILESYSPATH, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// Ветка реестра, где лежит путь к программе.
const PATH_KEY: &str = r"Software\marinPDF";

/// Имя значения с путём к программе.
const PATH_VALUE: &str = "ProgramPath";

/// Имя программы рядом с DLL.
const PROGRAM: &str = "marinpdf.exe";

/// Путь к программе: сперва реестр, потом папка рядом с DLL.
///
/// Путь из реестра берём только тогда, когда файл **есть**: программу могли
/// перенести, а ветка осталась. Без такой проверки `ShellExecuteW` тихо
/// ничего не сделает, и человек увидит меню, которое не работает.
pub fn program_path() -> Option<PathBuf> {
    registry_path()
        .filter(|path| path.is_file())
        .or_else(neighbour_path)
}

/// Читает путь к программе из реестра.
///
/// ## Почему здесь нет «первого вызова, спрашивающего размер»
///
/// `RegGetValueW` с пустым указателем на данные возвращает **размер значения
/// в байтах**, а не ноль: для строки «C:\Program Files\…\marinpdf.exe» это
/// сотня с лишним байт. Раньше здесь стояла проверка «результат не равен
/// `ERROR_SUCCESS`», и она срабатывала **всегда** — путь терялся, запасной
/// путь рядом с DLL не находился (в пакете MSIX лежит только DLL), и пункт
/// меню при нажатии не делал ничего: оболочка ошибку `Invoke` молча
/// проглатывает.
///
/// Поэтому размер спрашивается одним вызовом, и успехом считается именно
/// `ERROR_SUCCESS` — как и положено.
fn registry_path() -> Option<PathBuf> {
    let mut length: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(PATH_KEY),
            &HSTRING::from(PATH_VALUE),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut length),
        )
    };
    if status != ERROR_SUCCESS || length == 0 {
        return None;
    }

    let mut buffer = vec![0u16; (length as usize / 2) + 1];
    let mut written = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(PATH_KEY),
            &HSTRING::from(PATH_VALUE),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut core::ffi::c_void),
            Some(&mut written),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let end = buffer.iter().position(|&unit| unit == 0).unwrap_or(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..end]);
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

/// Ищет программу рядом с DLL: в той же папке и в родительской.
///
/// DLL кладёт установщик в `resources`, а программа лежит уровнем выше — так
/// же, как `pdfium.dll` и сам `marinpdf.exe`.
fn neighbour_path() -> Option<PathBuf> {
    let module = module_path()?;
    let folder = module.parent()?;
    for candidate in [folder.join(PROGRAM), folder.parent()?.join(PROGRAM)] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Путь к самой DLL.
fn module_path() -> Option<PathBuf> {
    // `GetModuleHandleExW` по адресу функции находит модуль, в котором она
    // объявлена, — то есть нашу DLL, а не хост (им может быть dllhost.exe).
    let mut handle = windows::Win32::Foundation::HMODULE(std::ptr::null_mut());
    // С флагом FROM_ADDRESS крейте ждёт не имя модуля, а адрес функции —
    // и находит по нему DLL, в которой функция объявлена.
    let address = module_path as *const () as *const u16;
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address),
            &mut handle,
        )
    };
    if ok.is_err() {
        return None;
    }
    let mut buffer = [0u16; 1024];
    let length = unsafe { GetModuleFileNameW(Some(handle), &mut buffer) } as usize;
    if length == 0 || length > buffer.len() {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..length]);
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

/// Файлы, выбранные в проводнике.
pub fn selection_paths(items: &IShellItemArray) -> Vec<PathBuf> {
    let count = unsafe { items.GetCount() }.unwrap_or(0);
    let mut files = Vec::with_capacity(count as usize);
    for index in 0..count {
        let Ok(item) = (unsafe { items.GetItemAt(index) }) else {
            continue;
        };
        let Ok(name) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
            continue;
        };
        let text = pwstr_to_string(name);
        // Строку выдала оболочка — освобождать её нам.
        unsafe { CoTaskMemFree(Some(name.as_ptr() as *const core::ffi::c_void)) };
        if let Some(text) = text {
            files.push(PathBuf::from(text));
        }
    }
    files
}

/// Показывать ли пункт для текущего выделения.
pub fn selection_is_supported(items: &IShellItemArray) -> bool {
    let files = selection_paths(items);
    !files.is_empty() && files.iter().all(|file| is_supported(file))
}

/// Умеем ли мы такой файл.
fn is_supported(file: &Path) -> bool {
    let Some(extension) = file.extension().map(|value| value.to_string_lossy().to_lowercase()) else {
        return false;
    };
    crate::command::EXTENSIONS.contains(&extension.as_str())
}

/// Умеем ли мы объединить такой файл.
///
/// Список шире, чем у конвертации: объединить можно и готовый PDF, а
/// конвертировать — нечего.
pub fn is_mergeable(file: &Path) -> bool {
    let Some(extension) = file.extension().map(|value| value.to_string_lossy().to_lowercase()) else {
        return false;
    };
    crate::command::MERGE_EXTENSIONS.contains(&extension.as_str())
}

/// Запускает конвертацию выбранных файлов.
///
/// Программа разбирает `--convert-to-pdf` до инициализации окна, поэтому
/// запускать её можно обычным `ShellExecuteW`: лишнего окна не будет.
pub fn run_conversion(files: &[PathBuf]) -> windows::core::Result<()> {
    run_with(files, "--convert-to-pdf")
}

/// Запускает объединение выбранных файлов в один PDF.
pub fn run_merge(files: &[PathBuf]) -> windows::core::Result<()> {
    run_with(files, "--merge-to-pdf")
}

/// Запускает программу с ключом и списком файлов.
fn run_with(files: &[PathBuf], flag: &str) -> windows::core::Result<()> {
    if files.is_empty() {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "marinPDF: не выбрано ни одного файла",
        ));
    }
    let exe = program_path().ok_or_else(|| {
        windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            "marinPDF: не удалось найти программу для конвертации",
        )
    })?;

    // Каждый файл — отдельным аргументом в кавычках: в пути есть пробелы и
    // кириллица.
    let mut arguments = String::from(flag);
    for file in files {
        arguments.push_str(" \"");
        arguments.push_str(&file.to_string_lossy());
        arguments.push('"');
    }

    unsafe {
        // Порядок аргументов у `ShellExecuteW` — ловушка: за операцией, за
        // файлом, за параметрами. Раньше программа стояла на месте операции, а
        // команда с файлами — на месте файла, и оболочка искала на диске файл
        // с именем `--merge-to-pdf "C:\…"` — отвечала «файл не найден» и
        // молчала. Пункт меню в новом окне Проводника не делал ничего, а
        // классический работал: он зовёт программу через реестр, минуя этот
        // вызов.
        //
        // Операция — `None`: для исполняемого файла действие по умолчанию и
        // есть «открыть».
        let result = ShellExecuteW(
            None,
            None,
            &HSTRING::from(exe.to_string_lossy().as_ref()),
            &HSTRING::from(arguments),
            None,
            SW_SHOWNORMAL,
        );
        // `ShellExecuteW` возвращает число больше 32 при успехе, а при
        // неудаче — код ошибки. Раньше результат не смотрели вовсе, и неудачный
        // запуск был неотличим от успешного: человек нажимал пункт меню и не
        // видел ничего.
        let code = result.0 as isize;
        if code <= 32 {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                format!("marinPDF: не удалось запустить программу (код {code})"),
            ));
        }
    }
    Ok(())
}

/// Переводит строку оболочки в обычную.
pub fn pwstr_to_string(value: PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let length = unsafe { value.len() };
    let units = unsafe { std::slice::from_raw_parts(value.as_ptr(), length) };
    Some(String::from_utf16_lossy(units))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_path_is_empty_when_nothing_written() {
        // В тестовой среде ветки может не быть — и это нормально: значит,
        // сработает запасной путь «рядом с собой».
        if let Some(path) = registry_path() {
            assert!(path.is_absolute());
        }
    }

    #[test]
    fn supported_extensions_match_the_command() {
        for extension in crate::command::EXTENSIONS {
            let file = PathBuf::from(format!("C:\\папка\\документ.{extension}"));
            assert!(is_supported(&file), "{extension} должен поддерживаться");
        }
        assert!(!is_supported(Path::new(r"C:\папка\картинка.png")));
        assert!(!is_supported(Path::new(r"C:\папка\без расширения")));
    }

    #[test]
    fn extension_case_does_not_matter() {
        assert!(is_supported(Path::new(r"C:\папка\ДОКУМЕНТ.DOCX")));
    }

    #[test]
    fn mergeable_extensions_match_the_command() {
        for extension in crate::command::MERGE_EXTENSIONS {
            let file = PathBuf::from(format!("C:\\папка\\документ.{extension}"));
            assert!(is_mergeable(&file), "{extension} должен объединяться");
        }
        assert!(is_mergeable(Path::new(r"C:\папка\картинка.png")));
        assert!(!is_mergeable(Path::new(r"C:\папка\музыка.mp3")));
        assert!(!is_mergeable(Path::new(r"C:\папка\без расширения")));
    }
}
