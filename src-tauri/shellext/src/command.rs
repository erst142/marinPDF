//! Сам пункт меню: заголовок, значок, доступность и действие.
//!
//! Оболочка спрашивает оболочку-команду по одному разу на каждое действие:
//! заголовок, значок, состояние (показывать ли пункт) и, наконец, Invoke.
//! Всё это происходит на потоке интерфейса Проводника, поэтому здесь не должно
//! быть ничего тяжёлого: ни файлов читать, ни программу запускать. Запуск —
//! только в `Invoke`, и тоже без ожидания.

use windows::core::{implement, GUID, HSTRING, PWSTR, Ref};
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::UI::Shell::{
    ECS_ENABLED, ECS_HIDDEN, IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, SHStrDupW,
};

use crate::{guard, paths};

/// Подпись пункта меню.
///
/// Та же строка, что у глагола в классическом меню: человек видит одно и то же
/// название в обоих меню — иначе это выглядит как два разных дела.
pub const LABEL: &str = "Конвертировать в PDF (marinPDF)";

/// Расширения файлов, для которых пункт имеет смысл.
///
/// Это форматы Microsoft Office — все три семейства: Word, Excel и
/// PowerPoint. Конвертирует их один и тот же движок, и человек ждёт от
/// пункта меню одного: «сделай PDF».
///
/// Оболочка отфильтрует и сама (в манифесте пакета стоят `desktop5:ItemType`
/// с этими расширениями), но проверка здесь тоже нужна: пункт не должен
/// появляться на файле, который мы всё равно не умеем конвертировать.
///
/// Список повторяет `ops::explorer::OFFICE_EXTENSIONS` в ядре: DLL лежит
/// отдельно и в ядро не встроена. Расхождение ловит тест в `explorer.rs` —
/// он сверяет и этот список, и манифест пакета.
pub const EXTENSIONS: &[&str] = &[
    // Word
    "doc", "docx", "docm", "dot", "dotx", "dotm", "rtf",
    // Excel
    "xls", "xlsx", "xlsm", "xlsb", "xlt", "xltx",
    // PowerPoint
    "ppt", "pptx", "pptm", "pps", "ppsx", "pot", "potx",
];

/// Подпись пункта объединения.
///
/// Та же строка, что у глагола в классическом меню: человек видит одно и
/// то же название в обоих меню — иначе это выглядит как два разных дела.
pub const MERGE_LABEL: &str = "Объединить поддерживаемые файлы";

/// Расширения файлов, которые можно объединить.
///
/// Те же, что и в классическом меню: PDF, офисные документы и картинки.
pub const MERGE_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "doc", "docm", "rtf", "odt", "txt", "xlsx", "xls", "pptx", "ppt",
    "jpg", "jpeg", "png", "bmp", "gif", "tif", "tiff", "webp",
];

/// Каноническое имя команды.
///
/// Оболочка кладёт его в историю и в «закреплённое» меню; имя должно быть
/// устойчивым, иначе закреплённое переедет.
const CANONICAL: GUID = GUID::from_values(
    0x2d84c1b9,
    0x7e35,
    0x4f60,
    [0x9a, 0x12, 0x5b, 0x8e, 0x33, 0x77, 0x0c, 0x41],
);

/// Каноническое имя команды объединения.
const MERGE_CANONICAL: GUID = GUID::from_values(
    0x6b1e4c73,
    0x2a95,
    0x4d18,
    [0x8f, 0x36, 0xd2, 0x4c, 0x90, 0x57, 0x1a, 0xb3],
);

/// Команда контекстного меню.
#[implement(IExplorerCommand)]
pub struct ConvertCommand;

impl IExplorerCommand_Impl for ConvertCommand_Impl {
    fn GetTitle(&self, _items: Ref<'_, IShellItemArray>) -> windows::core::Result<PWSTR> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("GetTitle", || unsafe { SHStrDupW(&HSTRING::from(LABEL)) })
    }

    fn GetIcon(&self, _items: Ref<'_, IShellItemArray>) -> windows::core::Result<PWSTR> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("GetIcon", || {
            // Значок берём у самой программы: отдельной картинки ради пункта меню
            // заводить незачем, а свой значок у приложения уже есть.
            let exe = paths::program_path().ok_or_else(|| {
                windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    "marinPDF: не удалось найти программу для значка пункта меню",
                )
            })?;
            let icon = format!("{},0", exe.to_string_lossy());
            unsafe { SHStrDupW(&HSTRING::from(icon)) }
        })
    }

    fn GetToolTip(&self, _items: Ref<'_, IShellItemArray>) -> windows::core::Result<PWSTR> {
        // Подсказка не нужна: заголовок всё говорит сам.
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
        Ok(CANONICAL)
    }

    fn GetState(&self, items: Ref<'_, IShellItemArray>, _op: windows::core::BOOL) -> windows::core::Result<u32> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("GetState", || {
            // Пункт показываем только там, где конвертация имеет смысл. Иначе
            // человек увидит «Конвертировать в PDF» над файлом, который не
            // конвертируется, и нажмёт — а получит ошибку.
            //
            // Пустого выделения (список не пришёл) — тоже «прячем»: показывать
            // пункт не над чем.
            let supported = match items.ok() {
                Ok(items) => paths::selection_is_supported(items),
                Err(_) => false,
            };
            if supported {
                Ok(ECS_ENABLED.0 as u32)
            } else {
                Ok(ECS_HIDDEN.0 as u32)
            }
        })
    }

    fn Invoke(
        &self,
        items: Ref<'_, IShellItemArray>,
        _context: Ref<'_, IBindCtx>,
    ) -> windows::core::Result<()> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("Invoke", || {
            // Запуск — без ожидания: оболочка не должна висеть, пока конвертируется.
            let files = paths::selection_paths(items.ok()?);
            paths::run_conversion(&files)
        })
    }

    fn GetFlags(&self) -> windows::core::Result<u32> {
        // `ECF_DEFAULT` — пункт сам по себе, без выделения галочкой.
        Ok(0)
    }

    fn EnumSubCommands(&self) -> windows::core::Result<windows::Win32::UI::Shell::IEnumExplorerCommand> {
        // Подменю нет: одна команда — одна строка в меню.
        Err(E_NOTIMPL.into())
    }
}

/// Команда объединения выбранных файлов в один PDF.
///
/// Отличие от конвертации — в выделении: оболочка отдаёт сразу всё, что
/// выделено, и пункт имеет смысл, когда выделено хотя бы два файла.
#[implement(IExplorerCommand)]
pub struct MergeCommand;

impl IExplorerCommand_Impl for MergeCommand_Impl {
    fn GetTitle(&self, _items: Ref<'_, IShellItemArray>) -> windows::core::Result<PWSTR> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("GetTitle", || unsafe { SHStrDupW(&HSTRING::from(MERGE_LABEL)) })
    }

    fn GetIcon(&self, _items: Ref<'_, IShellItemArray>) -> windows::core::Result<PWSTR> {
        // Значок берём у самой программы — отдельной картинки ради пункта меню
        // заводить незачем, а свой значок у приложения уже есть.
        let exe = paths::program_path().ok_or_else(|| {
            windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                "marinPDF: не удалось найти программу для значка пункта меню",
            )
        })?;
        let icon = format!("{},0", exe.to_string_lossy());
        unsafe { SHStrDupW(&HSTRING::from(icon)) }
    }

    fn GetToolTip(&self, _items: Ref<'_, IShellItemArray>) -> windows::core::Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
        Ok(MERGE_CANONICAL)
    }

    fn GetState(
        &self,
        items: Ref<'_, IShellItemArray>,
        _op: windows::core::BOOL,
    ) -> windows::core::Result<u32> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("GetState", || {
            // Объединять имеет смысл, когда выделено хотя бы два файла и все они
            // объединяемые. Один файл — это конвертация, а не объединение.
            let files = match items.ok() {
                Ok(items) => paths::selection_paths(items),
                Err(_) => Vec::new(),
            };
            if files.len() >= 2 && files.iter().all(|file| paths::is_mergeable(file)) {
                Ok(ECS_ENABLED.0 as u32)
            } else {
                Ok(ECS_HIDDEN.0 as u32)
            }
        })
    }

    fn Invoke(
        &self,
        items: Ref<'_, IShellItemArray>,
        _context: Ref<'_, IBindCtx>,
    ) -> windows::core::Result<()> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("Invoke", || {
            // Запуск — без ожидания: оболочка не должна висеть, пока объединяется.
            let files = paths::selection_paths(items.ok()?);
            paths::run_merge(&files)
        })
    }

    fn GetFlags(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn EnumSubCommands(&self) -> windows::core::Result<windows::Win32::UI::Shell::IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Расширения, объявленные в манифесте пакета для указанного глагола.
    ///
    /// Оболочка читает список из манифеста: расширение, которого там нет, в
    /// меню не появится. DLL и манифест живут рядом, но список расширений
    /// продублирован — поэтому сверяем их здесь.
    fn manifest_extensions(verb: &str) -> Vec<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("windows")
            .join("shellext")
            .join("AppxManifest.xml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("не прочитан манифест пакета: {error}"));

        let mut out = Vec::new();
        let mut rest = text.as_str();
        while let Some(start) = rest.find("<desktop5:ItemType") {
            let after = &rest[start..];
            let Some(end) = after.find("</desktop5:ItemType>") else {
                break;
            };
            let block = &after[..end];
            if block.contains(&format!("Id=\"{verb}\"")) {
                if let Some(at) = block.find("Type=\".") {
                    let tail = &block[at + "Type=\".".len()..];
                    if let Some(quote) = tail.find('"') {
                        out.push(tail[..quote].to_string());
                    }
                }
            }
            rest = &after[end + "</desktop5:ItemType>".len()..];
        }
        out
    }

    #[test]
    fn label_is_in_russian_and_names_the_app() {
        assert!(LABEL.contains("Конвертировать"));
        assert!(LABEL.contains("marinPDF"));
    }

    #[test]
    fn extensions_are_lowercase_and_without_dot() {
        for extension in EXTENSIONS {
            assert!(!extension.starts_with('.'), "расширение пишется без точки");
            assert_eq!(*extension, extension.to_lowercase());
        }
    }

    #[test]
    fn the_manifest_knows_every_conversion_format() {
        let declared = manifest_extensions("marinPDFConvertToPDF");
        for extension in EXTENSIONS {
            assert!(
                declared.iter().any(|item| item == extension),
                "формат .{extension} не объявлен в манифесте пакета"
            );
        }
    }

    #[test]
    fn the_manifest_knows_every_mergeable_format() {
        let declared = manifest_extensions("marinPDFMergeToPDF");
        for extension in MERGE_EXTENSIONS {
            assert!(
                declared.iter().any(|item| item == extension),
                "формат .{extension} не объявлен в манифесте пакета"
            );
        }
    }
}
