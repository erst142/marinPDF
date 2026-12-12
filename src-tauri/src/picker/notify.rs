//! Плашка о взятом цвете и буфер обмена.
//!
//! Цвет, взятый из чужой программы, некому вернуть: приложение может быть
//! свёрнуто, а интерфейс — не на экране. Поэтому такой цвет сразу уходит в
//! буфер обмена и показывается системной плашкой: человек видит его, где
//! бы ни находился.

use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_INFO, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, WINDOW_EX_STYLE, WINDOW_STYLE,
};

/// `CF_UNICODETEXT`: текст в буфере обмена.
///
/// Константа живёт в `Win32::System::Ole`, но ради одного числа тянть
/// весь COM-модуль незачем.
const CF_UNICODETEXT: u32 = 13;

/// Окно, которому принадлежит значок в трее: без окна системная плашка
/// не показывается.
pub struct Host {
    /// Окно-владелец значка.
    hwnd: HWND,
}

impl Host {
    /// Невидимое окно для значка.
    pub fn new() -> Option<Host> {
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            // Предупреждённый класс «STATIC» — самый простой: своего класса
            // регистрировать не нужно, а окно всё равно невидимое.
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let hwnd = CreateWindowExW(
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
                Some(windows::Win32::Foundation::HINSTANCE(module.0)),
                None,
            )
            .ok()?;
            Some(Host { hwnd })
        }
    }

    /// Значок в трее с текстом.
    fn data(&self, text: &str) -> NOTIFYICONDATAW {
        let mut tip = [0u16; 128];
        for (slot, unit) in tip.iter_mut().zip("marinPDF".encode_utf16()) {
            *slot = unit;
        }
        let mut info = [0u16; 256];
        for (slot, unit) in info.iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
        let mut title = [0u16; 64];
        for (slot, unit) in title.iter_mut().zip("marinPDF — пипетка".encode_utf16()) {
            *slot = unit;
        }
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_INFO | NIF_TIP,
            szTip: tip,
            szInfo: info,
            szInfoTitle: title,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        }
    }

    /// Показать плашку с текстом.
    pub fn show(&self, text: &str) {
        let data = self.data(text);
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return;
            }
        }
        // Значок живёт вместе с плашкой: без него Windows не показывает
        // сообщение. Убираем его отдельным потоком — наблюдатель не должен
        // стоять.
        //
        // Окно в поток не отдаётся: дескрипторы окон нельзя делить между
        // потоками, поэтому передаём его как число и собираем заново.
        let hwnd = self.hwnd.0 as usize;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(6));
            unsafe {
                let data = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: HWND(hwnd as *mut core::ffi::c_void),
                    uID: 1,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
        });
    }
}

/// Положить текст в буфер обмена.
pub fn clipboard(text: &str) -> bool {
    unsafe {
        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, bytes) else {
            let _ = CloseClipboard();
            return false;
        };
        let target = GlobalLock(memory);
        if target.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, target as *mut u8, bytes);
        let _ = GlobalUnlock(memory);
        let _ = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0)));
        let _ = CloseClipboard();
        true
    }
}
