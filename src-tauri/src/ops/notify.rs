//! Системное сообщение о результате работы из командной строки.
//!
//! Программа, запущенная из контекстного меню, работает без окна: человек
//! жмёт пункт в проводнике и ждёт результат рядом с файлом. Сказать ему об
//! этом можно только системным сообщением — воздушным шаром в трее, а если
//! значок недоступен, окном сообщения.
//!
//! Окно сообщения модальное: его надо закрыть. Но процесс, живущий только
//! ради этого окна, — это ровно тот висящий `marinpdf.exe`, от которого ждут,
//! что он исчезнет. Поэтому рядом стоит сторож: он снимает процесс, если
//! человек не закрыл окно.

/// Показывает результат: в консоль и человеку.
pub fn report(text: &str, failed: bool, exit_code: i32) {
    eprintln!("[marinPDF] {text}");
    notify(text, failed, exit_code);
}

/// Системное уведомление о результате.
///
/// Сначала пробуем воздушный шар в трее: человек читает его в центре задач,
/// нажимать ничего не надо, и программа уходит сама. Окно сообщения — запасной
/// путь, когда значок в трее недоступен.
#[cfg(windows)]
pub fn notify(text: &str, failed: bool, exit_code: i32) {
    if tray_balloon(text, failed) {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(20));
        std::process::exit(exit_code);
    });
    message_box(text, failed);
}

/// Вне Windows сообщать некуда.
#[cfg(not(windows))]
pub fn notify(_text: &str, _failed: bool, _exit_code: i32) {}

/// Воздушный шар в трее. Возвращает истину, если уведомление показано.
#[cfg(windows)]
fn tray_balloon(text: &str, failed: bool) -> bool {
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_INFO, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, WINDOW_EX_STYLE, WINDOW_STYLE,
    };
    use windows::core::PCWSTR;

    /// Кладёт текст в буфер Windows: последний байт — всегда ноль.
    fn fill<const N: usize>(value: &str) -> [u16; N] {
        let mut buffer = [0u16; N];
        for (slot, unit) in buffer.iter_mut().zip(value.encode_utf16().take(N - 1)) {
            *slot = unit;
        }
        buffer
    }

    unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return false;
        };
        // Значку нужно окно — чтобы он знал, куда деться, когда программа
        // закроется. Предупреждённый класс «STATIC» — самый простой: своего
        // класса регистрировать не нужно, а окно всё равно невидимое.
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let title: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        ) else {
            return false;
        };

        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_INFO,
            szTip: [0; 128],
            szInfo: fill(text),
            szInfoTitle: fill(if failed {
                "marinPDF — не удалось"
            } else {
                "marinPDF"
            }),
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };

        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            return false;
        }
        // Уведомление живёт, пока жив значок. Держим программу несколько
        // секунд, чтобы шар успел показаться, и убираем значок.
        std::thread::sleep(std::time::Duration::from_secs(6));
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        true
    }
}

/// Окно сообщения — запасной путь, когда уведомление в трее не вышло.
#[cfg(windows)]
fn message_box(text: &str, failed: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
    };
    use windows::core::PCWSTR;

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let body = wide(text);
    let caption = wide("marinPDF");
    let icon = if failed { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(body.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | icon,
        );
    }
}
