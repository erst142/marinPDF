//! Скрытое окно посредника.
//!
//! ## Зачем оно
//!
//! Протоколу TWAIN окно нужно дважды, и оба раза всерьёз.
//!
//! **Открытие диспетчера.** `MSG_OPENDSM` принимает дескриптор окна. Диспетчер
//! версии 2.x переживает здесь ноль, а вот устаревший `TWAIN_32.DLL` — тот
//! самый, что стоит в Windows с девяностых и через который только и виден
//! переходник `wiatwain.ds`, — на нулевой дескриптор отвечает отказом. Это не
//! придирка: диспетчер 1.x привязывает к окну свою обработку сообщений.
//!
//! **Окно драйвера.** `TW_USERINTERFACE.hParent` — владелец диалогов
//! источника.
//!
//! ## Почему своё, а не окно приложения
//!
//! Дескриптор главного окна marinPDF живёт в другом процессе и, что важнее,
//! принадлежит другому потоку. TWAIN же требует, чтобы окно принадлежало
//! **тому потоку, который вызывает `DSM_Entry`**: именно через его очередь
//! идёт весь обмен с источником (см. `session::wait_for_transfer`). Чужое
//! окно этого условия не выполняет ни при каких обстоятельствах.
//!
//! Плата за своё окно — окно драйвера не считается дочерним по отношению к
//! окну приложения и может уйти за него. Поэтому ядро перед запуском
//! посредника разрешает ему выходить на передний план
//! (`AllowSetForegroundWindow`).
//!
//! Окно обычное, а не «только для сообщений» (`HWND_MESSAGE`): последнее не
//! может быть владельцем видимых окон, а именно им ему и предстоит стать.
//! Показывать окно мы не показываем — оно создаётся без `WS_VISIBLE`.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, CW_USEDEFAULT, HMENU,
    WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPED,
};

use crate::error::{AppError, AppResult};

const CLASS_NAME: &str = "marinPDF.TwainWorker";

/// Окно, которое живёт ровно столько, сколько нужно сеансу.
pub struct HiddenWindow {
    handle: HWND,
}

impl HiddenWindow {
    pub fn create() -> AppResult<HiddenWindow> {
        let class: Vec<u16> = CLASS_NAME.encode_utf16().chain(Some(0)).collect();
        let instance: HINSTANCE = unsafe { GetModuleHandleW(None) }
            .map_err(|e| AppError::msg(format!("Не удалось получить дескриптор модуля: {e}")))?
            .into();

        let descriptor = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        // Ноль означает отказ, но повторная регистрация того же класса — тоже
        // ноль, а она безобидна. Разбирать эти случаи незачем: настоящий
        // отказ всё равно вылезет на создании окна.
        unsafe { RegisterClassW(&descriptor) };

        let handle = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                PCWSTR(class.as_ptr()),
                PCWSTR(class.as_ptr()),
                // Без `WS_VISIBLE`: окно существует, но его не видно.
                WS_OVERLAPPED,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                0,
                0,
                None,
                None::<HMENU>,
                Some(instance),
                None,
            )
        }
        .map_err(|e| AppError::msg(format!("Не удалось создать окно посредника: {e}")))?;

        Ok(HiddenWindow { handle })
    }

    /// Дескриптор в том виде, в каком его ждёт протокол.
    pub fn handle(&self) -> isize {
        self.handle.0 as isize
    }
}

impl Drop for HiddenWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.handle);
        }
    }
}

extern "system" fn procedure(
    window: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(window, message, w, l) }
}
