//! Отправка документа наружу: системное окно обмена и почта.
//!
//! ## Почему не `navigator.share` в WebView2
//!
//! Веб-интерфейс обмена в WebView2 работает с текстом и ссылками, но не с
//! файлами: `navigator.canShare({ files })` там отвечает отказом, а без файла
//! отправлять нечего — весь смысл кнопки в том, чтобы приложить PDF. Значит,
//! путь один: системный вызов.
//!
//! ## Два пути, и оба нужны
//!
//! **Основной** — то самое окно «Поделиться», что открывается по Win+H из
//! «Проводника»: почта, мессенджеры, «Отправить на устройство поблизости».
//! Оно живёт в WinRT и обычному окну Win32 напрямую не доступно, поэтому в
//! системе есть интерфейс-переходник `IDataTransferManagerInterop`: он
//! связывает диспетчер обмена с конкретным дескриптором окна
//! (`GetForWindow`) и показывает панель над ним (`ShowShareUIForWindow`).
//! Приложению остаётся подписаться на запрос данных и положить в пакет файл.
//!
//! **Запасной** — классический `MAPISendMailW`: открывает почтовый клиент по
//! умолчанию с уже прикреплённым вложением. Нужен там, где системное окно
//! обмена недоступно (сборки Windows Server без оболочки, урезанные образы,
//! отключённая политикой панель) и где пользователь просто хочет письмо.
//!
//! ## Три места, где легко ошибиться
//!
//! * **Поток.** `ShowShareUIForWindow` показывает панель над окном, а запрос
//!   данных приходит в очередь сообщений **того потока, который её показал**.
//!   Вызванная из рабочего потока, она либо ничего не покажет, либо покажет
//!   пустую панель: обработчик некому вызвать. Поэтому команда переносит
//!   работу в главный поток приложения.
//! * **Ожидание файла.** `IAsyncOperation::get` в `windows-future` ждёт на
//!   событии и очередь сообщений **не прокачивает**. В потоке окна это верный
//!   способ подвесить интерфейс, поэтому файл открывается в отдельном потоке,
//!   в многопоточной модели COM.
//! * **Перенос объекта между потоками.** Обработчик обязан быть `Send`, а
//!   объекты WinRT принадлежат своей квартире COM. Законный способ один —
//!   `AgileReference`: она переносится куда угодно и отдаёт объект уже на
//!   месте.

use std::path::Path;

use serde::Serialize;

use crate::error::{AppError, AppResult};

/// Каким способом документ ушёл наружу.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ShareMethod {
    /// Системное окно обмена Windows 10/11.
    System,
    /// Почтовый клиент по умолчанию с вложением.
    Mail,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareOutcome {
    pub method: ShareMethod,
    /// Пояснение, когда пришлось отступить с основного пути на запасной.
    pub note: Option<String>,
}

/// Показывает системное окно обмена.
///
/// **Только из потока, которому принадлежит окно.** Панель шлёт запрос данных
/// в очередь сообщений того потока, который её открыл; вызванная из рабочего
/// потока, она останется пустой. Кто в каком потоке работает — знает уже
/// оболочка приложения, поэтому выбор пути и переключение потоков живут в
/// слое команд, а не здесь.
pub fn system_share(path: &Path, window: isize, title: &str) -> AppResult<()> {
    ensure_present(path)?;
    platform::system_share(path, window, title)
}

/// Открывает почтовый клиент по умолчанию с вложенным документом.
///
/// Наоборот, **не** из потока окна: с флагом `MAPI_DIALOG` вызов не
/// возвращается, пока пользователь не закроет окно письма, и в главном потоке
/// это выглядело бы как зависшее приложение.
pub fn mail_share(path: &Path, window: isize, subject: &str) -> AppResult<()> {
    ensure_present(path)?;
    platform::mail_share(path, subject, window)
}

fn ensure_present(path: &Path) -> AppResult<()> {
    if path.is_file() {
        return Ok(());
    }
    Err(AppError::msg(format!(
        "Файл «{}» не найден: сохраните документ перед отправкой",
        path.display()
    )))
}

// ---------------------------------------------------------------------------
// Реализация для Windows
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::*;

    use std::sync::Mutex;

    use windows::ApplicationModel::DataTransfer::{DataRequestedEventArgs, DataTransferManager};
    use windows::Foundation::TypedEventHandler;
    use windows::Storage::{IStorageItem, StorageFile};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, COINIT,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows::Win32::System::Mapi::{
        MapiFileDescW, MapiMessageW, MAPI_DIALOG, MAPI_E_USER_ABORT, MAPI_LOGON_UI, SUCCESS_SUCCESS,
    };
    use windows::Win32::UI::Shell::IDataTransferManagerInterop;
    use windows::core::{factory, AgileReference, Interface, Ref, HSTRING, PCSTR, PCWSTR, PWSTR};
    use windows_collections::IIterable;

    /// Держит COM ровно столько, сколько нужно, и снимает его только если сам
    /// же и поднял.
    ///
    /// В главном потоке COM уже поднят оболочкой окна, и наш вызов лишь
    /// увеличивает счётчик — снять его обязаны мы. А вот при `RPC_E_CHANGED_MODE`
    /// (поток уже в другой модели) счётчик не менялся, и парный вызов был бы
    /// чужим: он снял бы инициализацию, которую делал кто-то другой.
    struct ComScope {
        owned: bool,
    }

    impl ComScope {
        fn enter(mode: COINIT) -> ComScope {
            let result = unsafe { CoInitializeEx(None, mode) };
            ComScope {
                owned: result.is_ok(),
            }
        }
    }

    impl Drop for ComScope {
        fn drop(&mut self) {
            if self.owned {
                unsafe { CoUninitialize() };
            }
        }
    }

    /// Подписка на запрос данных, оставленная от прошлого вызова.
    ///
    /// Диспетчер обмена у окна один и живёт вместе с ним, поэтому подписки
    /// копятся: без снятия предыдущей второе нажатие кнопки положило бы в
    /// пакет два файла, третье — три.
    static LAST_SUBSCRIPTION: Mutex<Option<(isize, i64)>> = Mutex::new(None);

    /// Открывает файл как объект WinRT — в стороннем потоке и в многопоточной
    /// модели COM.
    ///
    /// Наружу отдаётся не сам объект (он не `Send` и принадлежит своей
    /// квартире), а `AgileReference` — переносимая ссылка на него.
    fn resolve_file(path: &Path) -> AppResult<AgileReference<StorageFile>> {
        // WinRT принимает только полный путь. Канонизация его и даёт, но
        // добавляет расширенный префикс `\\?\`, которого WinRT не понимает.
        let full = std::fs::canonicalize(path)?;
        let text = crate::util::path_str(&full);
        let text = text
            .strip_prefix(r"\\?\")
            .unwrap_or(text.as_str())
            .to_string();
        let shown = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| text.clone());

        std::thread::spawn(move || -> AppResult<AgileReference<StorageFile>> {
            let _com = ComScope::enter(COINIT_MULTITHREADED);
            let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(text.as_str()))
                .and_then(|operation| operation.join())
                .map_err(|e| {
                    AppError::msg(format!("Windows не смогла открыть «{shown}» для отправки: {e}"))
                })?;
            // Ссылку берём здесь же, в родной квартире объекта: только она
            // законно переживёт переход в поток окна.
            AgileReference::new(&file)
                .map_err(|e| AppError::msg(format!("Файл не удалось передать в окно обмена: {e}")))
        })
        .join()
        .map_err(|_| AppError::msg("Поток подготовки файла к отправке аварийно завершился"))?
    }

    /// Показывает системное окно обмена. Только из потока окна.
    pub fn system_share(path: &Path, window: isize, title: &str) -> AppResult<()> {
        if window == 0 {
            return Err(AppError::msg("Окно приложения недоступно"));
        }

        let file = resolve_file(path)?;

        let _com = ComScope::enter(COINIT_APARTMENTTHREADED);
        let handle = HWND(window as *mut _);

        let interop = factory::<DataTransferManager, IDataTransferManagerInterop>()
            .map_err(|e| AppError::msg(format!("Системное окно обмена недоступно: {e}")))?;

        let manager: DataTransferManager = unsafe { interop.GetForWindow(handle) }
            .map_err(|e| AppError::msg(format!("Окно обмена не привязалось к окну: {e}")))?;

        // Снимаем то, что оставил прошлый вызов, — до того как подпишемся снова.
        if let Ok(mut slot) = LAST_SUBSCRIPTION.lock() {
            if let Some((owner, token)) = *slot {
                if owner == window {
                    let _ = manager.RemoveDataRequested(token);
                }
            }
            *slot = None;
        }

        let title = title.to_string();
        let token = manager
            .DataRequested(&TypedEventHandler::new(
                move |_: Ref<'_, DataTransferManager>, args: Ref<'_, DataRequestedEventArgs>| {
                    let Some(args) = args.as_ref() else {
                        return Ok(());
                    };
                    let package = args.Request()?.Data()?;

                    let properties = package.Properties()?;
                    properties.SetTitle(&HSTRING::from(title.as_str()))?;
                    properties.SetDescription(&HSTRING::from("Документ PDF из marinPDF"))?;

                    let item: IStorageItem = file.resolve()?.cast()?;
                    // Только для чтения: получатель забирает копию, а наш файл
                    // остаётся открытым в приложении.
                    package.SetStorageItems(&IIterable::<IStorageItem>::from(vec![Some(item)]), true)?;
                    Ok(())
                },
            ))
            .map_err(|e| AppError::msg(format!("Не удалось подготовить данные для обмена: {e}")))?;

        if let Ok(mut slot) = LAST_SUBSCRIPTION.lock() {
            *slot = Some((window, token));
        }

        unsafe { interop.ShowShareUIForWindow(handle) }
            .map_err(|e| AppError::msg(format!("Системное окно обмена не открылось: {e}")))
    }

    /// Сигнатура `MAPISendMailW` из `MAPI32.DLL`.
    type MapiSendMailW = unsafe extern "system" fn(
        session: usize,
        parent_window: usize,
        message: *mut MapiMessageW,
        flags: u32,
        reserved: u32,
    ) -> u32;

    /// Открывает почтовый клиент по умолчанию с вложенным файлом.
    ///
    /// Функция ищется в библиотеке на ходу, а не подключается на этапе сборки.
    /// `MAPI32.DLL` — переходник к тому клиенту, который зарегистрирован в
    /// системе; на машине без почтовой программы нужного вывода в нём просто
    /// нет, и жёсткая привязка не дала бы приложению даже запуститься.
    pub fn mail_share(path: &Path, subject: &str, window: isize) -> AppResult<()> {
        let library: Vec<u16> = "MAPI32.DLL".encode_utf16().chain(Some(0)).collect();
        // Ищем библиотеку только в системной папке. `MAPI32.DLL` в списке
        // KnownDLLs Windows не значится, а обычный поиск начинает с каталога
        // программы и текущего каталога — то есть первым делом нашёл бы
        // подложенную рядом копию.
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR(library.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(|e| AppError::msg(format!("Почтовая подсистема Windows недоступна: {e}")))?;

        let symbol = unsafe { GetProcAddress(module, PCSTR(c"MAPISendMailW".as_ptr() as *const u8)) }
            .ok_or_else(|| {
                AppError::msg(
                    "В системе не зарегистрирован почтовый клиент, умеющий принимать вложения.",
                )
            })?;
        // Библиотеку не выгружаем: почтовый клиент может держать её и после
        // возврата, а весит она копейки и остаётся на весь сеанс.
        let send: MapiSendMailW = unsafe { std::mem::transmute(symbol) };

        let mut subject_text: Vec<u16> = subject.encode_utf16().chain(Some(0)).collect();
        let mut body: Vec<u16> = "Документ во вложении.\r\n"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut full_path: Vec<u16> = crate::util::path_str(path)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        // Имя вложения задаём отдельно: файл может лежать во временной папке
        // правок, и получателю незачем видеть её содержимое в названии.
        let mut file_name: Vec<u16> = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "Документ.pdf".to_string())
            .encode_utf16()
            .chain(Some(0))
            .collect();

        let mut attachment = MapiFileDescW {
            ulReserved: 0,
            flFlags: 0,
            // -1: вложение не встраивается в текст письма, а идёт отдельно.
            nPosition: u32::MAX,
            lpszPathName: PWSTR(full_path.as_mut_ptr()),
            lpszFileName: PWSTR(file_name.as_mut_ptr()),
            lpFileType: std::ptr::null_mut(),
        };

        let mut message = MapiMessageW {
            lpszSubject: PWSTR(subject_text.as_mut_ptr()),
            lpszNoteText: PWSTR(body.as_mut_ptr()),
            nFileCount: 1,
            lpFiles: &mut attachment,
            ..Default::default()
        };

        let code = unsafe {
            send(
                0,
                window as usize,
                &mut message,
                MAPI_LOGON_UI | MAPI_DIALOG,
                0,
            )
        };

        match code {
            SUCCESS_SUCCESS => Ok(()),
            // Пользователь закрыл окно письма — это его право, а не сбой.
            MAPI_E_USER_ABORT => Ok(()),
            other => Err(AppError::msg(format!(
                "Почтовый клиент вернул ошибку {other}. Проверьте, что программа для почты \
                 выбрана в параметрах Windows «Приложения по умолчанию»."
            ))),
        }
    }
}

// ---------------------------------------------------------------------------
// Заглушки для остальных платформ
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
mod platform {
    use super::*;

    const UNSUPPORTED: &str =
        "Отправка документа средствами системы доступна только в Windows. Сохраните файл \
         и приложите его к письму вручную.";

    pub fn system_share(_path: &Path, _window: isize, _title: &str) -> AppResult<()> {
        Err(AppError::msg(UNSUPPORTED))
    }

    pub fn mail_share(_path: &Path, _subject: &str, _window: isize) -> AppResult<()> {
        Err(AppError::msg(UNSUPPORTED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_reported_before_any_system_call() {
        // Отправлять нечего — и об этом говорим сразу, не тревожа оболочку.
        for error in [
            system_share(Path::new("заведомо-нет-такого.pdf"), 0, "Документ")
                .expect_err("окно обмена обязано отвергнуть несуществующий файл"),
            mail_share(Path::new("заведомо-нет-такого.pdf"), 0, "Документ")
                .expect_err("почта обязана отвергнуть несуществующий файл"),
        ] {
            assert!(
                error.to_string().contains("не найден"),
                "сообщение должно объяснять причину, получили: {error}"
            );
        }
    }
}
