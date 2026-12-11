//! COM-расширение оболочки Windows 11: пункты контекстного меню рядом с
//! Bandizip.
//!
//! ## Почему отдельная DLL
//!
//! Новое меню Windows 11 (то, что открывается правым щелчком без `Shift`)
//! показывает только команды, зарегистрированные через `IExplorerCommand`:
//! оболочка грузит COM-класс из пакета MSIX. Классическое меню
//! («Показать дополнительные параметры») смотрит в реестр — там живут наши
//! глаголы `marinPDF_ConvertToPDF` и `marinPDF_MergeToPDF`, и они работают как
//! раньше.
//!
//! Значит, для нового меню нужна DLL с COM-класом и MSIX-пакет, который её
//! регистрирует. DLL собирается отдельно (`scripts/build-shellext.ps1`),
//! пакет — там же.
//!
//! ## Две команды — две фабрики
//!
//! У каждого пункта меню свой CLSID: оболочка ищет класс по идентификатору из
//! манифеста пакета. Поэтому `DllGetClassObject` смотрит, какой CLSID просят,
//! и отдаёт фабрику нужной команды. Один класс на оба пункта нельзя: у них
//! разные заголовки, разные условия показа и разное действие.
//!
//! ## Чего DLL не делает
//!
//! Никакой конвертации: она показывает пункт и запускает программу с ключом
//! `--convert-to-pdf` или `--merge-to-pdf`. Работой занимается ядро — ровно как
//! для пунктов в классическом меню. Оболочка грузит расширение в своём
//! процессе, и тяжёлая работа внутри `Invoke` — это путь, на котором оболочка
//! замирает.

#![allow(non_snake_case)]

mod command;
mod paths;

use windows::core::{implement, BOOL, GUID, HRESULT, Interface, Ref};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
use windows::core::IUnknown;
use windows::Win32::UI::Shell::IExplorerCommand;

/// CLSID класса команды конвертации.
///
/// Тот же идентификатор стоит в манифесте пакета: `com:Class/@Id` и
/// `desktop5:Verb/@Clsid`. Расхождение — и оболочка не найдёт класс.
pub const CLSID: GUID = GUID::from_values(
    0x6f3b2a17,
    0x5c48,
    0x4d9e,
    [0x8b, 0x21, 0x7a, 0x0c, 0x5e, 0x3d, 0x91, 0x46],
);

/// CLSID класса команды объединения.
///
/// Отдельный идентификатор, потому что это отдельный пункт меню со своим
/// заголовком и своим условием показа (нужно выделено не меньше двух файлов).
/// В манифесте пакета он стоит рядом с `CLSID` — в том же `com:SurrogateServer`.
pub const MERGE_CLSID: GUID = GUID::from_values(
    0x9a41c6d8,
    0x3f27,
    0x4b85,
    [0xa0, 0x52, 0x9e, 0x1d, 0x63, 0xc4, 0x08, 0x7b],
);

/// Какая команда создаётся фабрикой классов.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandKind {
    /// Конвертация одного файла в PDF.
    Convert,
    /// Объединение выбранных файлов в один PDF.
    Merge,
}

/// Ловит панику на границе FFI.
///
/// ## Зачем
///
/// Через границу `extern "system"` паника разматывается как «чужой ABI» —
/// Rust обрывает процесс. В хосте расширения (это `dllhost.exe`) падение
/// означает, что оболочка теряет меню до перезапуска, а человек видит, что
/// Проводник сломался. Поэтому каждая точка входа извне заворачивается в эту
/// обёртку: паника становится ошибкой HRESULT, а оболочка живёт дальше.
pub(crate) fn guard<T>(
    what: &str,
    body: impl FnOnce() -> windows::core::Result<T>,
) -> windows::core::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(result) => result,
        Err(_) => Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            format!("marinPDF: сбой в {what}"),
        )),
    }
}

/// Точка входа DLL: оболочка просит фабрику классов.
///
/// Подпись — как в `DllGetClassObject(REFCLSID, REFIID, LPVOID*)`.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut core::ffi::c_void,
) -> HRESULT {
    // Паника через границу FFI обрывает хост расширения: ловим её и отдаём
    // ошибкой, оболочка продолжит работать.
    match guard("DllGetClassObject", || {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return Err(E_POINTER.into());
        }
        // Класс определяет, какую команду мы отдаём. Неизвестный CLSID — такого
        // у нас нет: оболочка ошиблась или пакет пересобран со старым манифестом.
        let kind = match unsafe { *rclsid } {
            CLSID => CommandKind::Convert,
            MERGE_CLSID => CommandKind::Merge,
            _ => return Err(CLASS_E_CLASSNOTAVAILABLE.into()),
        };
        // Просят интерфейс, которого у нас нет, — так не делаем.
        let wanted = unsafe { *riid };
        if wanted != IUnknown::IID && wanted != IClassFactory::IID {
            return Err(E_NOINTERFACE.into());
        }

        // `into_raw` переносит владение ссылкой вызывающему: счётчик ссылок
        // остаётся единицей, и вызывающий её снимет. С `as_raw` объект
        // освободился бы в конце функции — вместе с указателем, который мы только
        // что отдали.
        let factory: IClassFactory = ClassFactory { kind }.into();
        unsafe { *ppv = factory.into_raw() };
        Ok(S_OK)
    }) {
        Ok(code) => code,
        Err(error) => error.code(),
    }
}

/// Можно ли выгружать DLL.
///
/// Объекты живут недолго и живут в оболочке, а не у нас, поэтому считать их
/// нечем: возвращаем «да», как делает большинство простых серверов.
#[no_mangle]
pub extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

/// Фабрика классов: по запросу создаёт нужную команду.
///
/// Команда зашита в фабрику при создании: `DllGetClassObject` уже знает, какой
/// CLSID запросили, и передаёт сюда вид команды. Сама фабрика — одна на оба
/// случая, потому что отличаться в ней больше нечем.
#[implement(IClassFactory)]
struct ClassFactory {
    kind: CommandKind,
}

impl IClassFactory_Impl for ClassFactory_Impl {
    fn CreateInstance(
        &self,
        _outer: Ref<'_, IUnknown>,
        riid: *const GUID,
        ppv: *mut *mut core::ffi::c_void,
    ) -> windows::core::Result<()> {
        // Граница COM: паника здесь обрушила бы хост расширения.
        guard("CreateInstance", || {
            if riid.is_null() || ppv.is_null() {
                return Err(E_POINTER.into());
            }
            // Объект отдаётся с одной ссылкой — её снимет вызывающий.
            let wanted = unsafe { *riid };
            if wanted != IUnknown::IID && wanted != IExplorerCommand::IID {
                return Err(E_NOINTERFACE.into());
            }
            let command: IExplorerCommand = match self.kind {
                CommandKind::Convert => command::ConvertCommand.into(),
                CommandKind::Merge => command::MergeCommand.into(),
            };
            unsafe { *ppv = command.into_raw() };
            Ok(())
        })
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Interface;

    /// Создаёт объект команды через фабрику — как это делает оболочка.
    fn create_command(clsid: &GUID) -> windows::core::Result<IExplorerCommand> {
        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { DllGetClassObject(clsid, &IClassFactory::IID, &mut raw) };
        assert_eq!(hr, S_OK, "фабрика классов должна отдаться");
        let factory: IClassFactory = unsafe { IClassFactory::from_raw(raw) };
        unsafe { factory.CreateInstance(None) }
    }

    #[test]
    fn factory_refuses_unknown_class() {
        let other = GUID::from_values(1, 2, 3, [0; 8]);
        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { DllGetClassObject(&other, &IClassFactory::IID, &mut raw) };
        assert_eq!(hr, CLASS_E_CLASSNOTAVAILABLE);
        assert!(raw.is_null());
    }

    #[test]
    fn factory_makes_a_command() {
        let command = create_command(&CLSID).expect("команда создана");
        assert!(!Interface::as_raw(&command).is_null());
    }

    #[test]
    fn factory_makes_a_merge_command() {
        let command = create_command(&MERGE_CLSID).expect("команда создана");
        assert!(!Interface::as_raw(&command).is_null());
    }

    #[test]
    fn title_is_the_menu_label() {
        let command = create_command(&CLSID).expect("команда создана");
        let title = unsafe { command.GetTitle(None) }.expect("заголовок есть");
        let text = super::paths::pwstr_to_string(title).expect("строка читается");
        assert_eq!(text, command::LABEL);
        unsafe {
            windows::Win32::System::Com::CoTaskMemFree(Some(title.as_ptr() as *const core::ffi::c_void));
        }
    }

    #[test]
    fn merge_title_is_its_own_label() {
        let command = create_command(&MERGE_CLSID).expect("команда создана");
        let title = unsafe { command.GetTitle(None) }.expect("заголовок есть");
        let text = super::paths::pwstr_to_string(title).expect("строка читается");
        assert_eq!(text, command::MERGE_LABEL);
        unsafe {
            windows::Win32::System::Com::CoTaskMemFree(Some(title.as_ptr() as *const core::ffi::c_void));
        }
    }

    #[test]
    fn class_ids_are_different() {
        // Один CLSID на два пункта означал бы, что оболочка покажет только
        // один из них, а второй пункт в меню не появится вовсе.
        assert_ne!(CLSID, MERGE_CLSID);
    }
}
