//! Пипетка: цвет под курсором, взятый с экрана.
//!
//! ## Почему не `EyeDropper` браузера
//!
//! `EyeDropper` — API Chromium, и свою панель рисует интерфейсом браузера.
//! В WebView2 этого интерфейса нет: вызов отклоняется ошибкой, и кнопка в
//! ленте выглядит как «ничего не произошло». Своя пипетка читает цвет
//! напрямую из GDI — это тот же пиксель, что видит человек.
//!
//! ## Как устроено
//!
//! Глобальный крюк мыши (`WH_MOUSE_LL`) следит за курсором и читает цвет
//! под ним через `GetPixel`. Щелчок выбирает цвет и гасится: иначе под
//! курсором сработает чужая кнопка, а на нашем листе — ещё и рамка для
//! фигуры. `Esc` отменяет выбор.
//!
//! Крюк живёт в отдельном потоке со своей очередью сообщений: снять его
//! можно только из потока, который его поставил, — иначе Windows снимет его
//! сама при закрытии процесса, оставив висящий обработчик.
//!
//! ## Чего пипетка не делает
//!
//! Не показывает увеличенный образец: ради него пришлось бы рисовать
//! оверлей поверх всех окон, а человек и так видит тот пиксель, который
//! выбирает. Вместо лупы интерфейс показывает цвет под курсором — его читает
//! тот же крюк.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetCursorPos, PeekMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HC_ACTION, MSG, PM_REMOVE, WH_MOUSE_LL, WM_LBUTTONDOWN,
    WM_MOUSEMOVE,
};

/// Состояние пипетки: общее для потока крюка и для потока опроса.
///
/// Оно глобальное, а не в потоке: цвет под курсором спрашивает команда,
/// которая работает в другом потоке.
struct State {
    /// Цвет под курсором в формате `0xRRGGBB`.
    under_cursor: AtomicU32,
    /// Читан ли уже цвет под курсором.
    has_color: AtomicBool,
    /// Выбранный цвет в формате `0xRRGGBB`.
    picked: AtomicU32,
    /// Сделан ли выбор.
    has_picked: AtomicBool,
    /// Отменил ли человек выбор.
    cancelled: AtomicBool,
    /// Не поставился ли крюк.
    broken: AtomicBool,
}

fn state() -> &'static Arc<State> {
    static STATE: OnceLock<Arc<State>> = OnceLock::new();
    STATE.get_or_init(|| {
        Arc::new(State {
            under_cursor: AtomicU32::new(0),
            has_color: AtomicBool::new(false),
            picked: AtomicU32::new(0),
            has_picked: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            broken: AtomicBool::new(false),
        })
    })
}

/// Цвет под курсором прямо сейчас: `#rrggbb` либо `None`, если курсор
/// ещё не двигался и цвет не прочитан.
pub fn color_under_cursor() -> Option<String> {
    let state = state();
    if !state.has_color.load(Ordering::Relaxed) {
        return None;
    }
    Some(hex(state.under_cursor.load(Ordering::Relaxed)))
}

/// Взять цвет с экрана: ждёт щелчка по нужному пикселю.
///
/// Отдаёт `Ok(Some(#rrggbb))`, если человек выбрал цвет, `Ok(None)`, если
/// отменил выбор клавишей `Esc`, и ошибку, если крюк поставить не удалось
/// (его могут запретить сторонние программы).
pub fn pick() -> Result<Option<String>, String> {
    let state = state();
    state.has_color.store(false, Ordering::Relaxed);
    state.has_picked.store(false, Ordering::Relaxed);
    state.cancelled.store(false, Ordering::Relaxed);
    state.broken.store(false, Ordering::Relaxed);

    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        run_hook();
        let _ = done_tx.send(());
    });

    // Ждём, пока крюк выберет цвет или человек нажмёт Esc.
    loop {
        if state.has_picked.load(Ordering::Relaxed)
            || state.cancelled.load(Ordering::Relaxed)
            || state.broken.load(Ordering::Relaxed)
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    // Поток крюка сам заметит флаг и снимет крюк; ждём его, чтобы крюк
    // точно не остался висеть после возврата.
    let _ = done_rx.recv_timeout(Duration::from_secs(2));
    let _ = worker.join();

    if state.broken.load(Ordering::Relaxed) {
        return Err("не удалось перехватить мышь".to_string());
    }
    if state.cancelled.load(Ordering::Relaxed) || !state.has_picked.load(Ordering::Relaxed) {
        return Ok(None);
    }
    Ok(Some(hex(state.picked.load(Ordering::Relaxed))))
}

/// `#rrggbb` из `0xRRGGBB`.
fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0xFF_FFFF)
}

/// Цвет пикселя на экране в формате `0xRRGGBB`.
fn color_at(x: i32, y: i32) -> Option<u32> {
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let pixel = GetPixel(hdc, x, y).0;
        ReleaseDC(None, hdc);
        // `CLR_INVALID` — пикселя нет (например, он закрыт другим окном).
        if pixel == 0xFFFF_FFFF {
            return None;
        }
        // `COLORREF` устроен как `0x00BBGGRR`, а человеку нужен RGB.
        let r = pixel & 0xFF;
        let g = (pixel >> 8) & 0xFF;
        let b = (pixel >> 16) & 0xFF;
        Some((r << 16) | (g << 8) | b)
    }
}

/// Прочитать цвет под курсором и запомнить его.
fn sample_under_cursor() {
    let mut point = POINT::default();
    unsafe {
        if GetCursorPos(&mut point).is_err() {
            return;
        }
    }
    let Some(color) = color_at(point.x, point.y) else {
        return;
    };
    let state = state();
    state.under_cursor.store(color, Ordering::Relaxed);
    state.has_color.store(true, Ordering::Relaxed);
}

/// Выбрать цвет под курсором.
fn choose() {
    let mut point = POINT::default();
    unsafe {
        if GetCursorPos(&mut point).is_err() {
            return;
        }
    }
    let Some(color) = color_at(point.x, point.y) else {
        return;
    };
    let state = state();
    state.picked.store(color, Ordering::Relaxed);
    state.has_picked.store(true, Ordering::Relaxed);
}

/// Обработчик крюка: вызывается Windows в потоке, который поставил крюк.
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = wparam.0 as u32;
        if message == WM_MOUSEMOVE {
            sample_under_cursor();
        } else if message == WM_LBUTTONDOWN {
            choose();
            // Щелчок поглощён: иначе он сработает там, где человек хотел
            // лишь взять цвет.
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Поток с крюком: ставит крюк, крутит очередь сообщений и снимает крюк.
fn run_hook() {
    let hook = unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| windows::Win32::Foundation::HINSTANCE(m.0));
        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0)
    };
    let Ok(hook) = hook else {
        // Крюк не поставился — пипетка работать не сможет.
        state().broken.store(true, Ordering::Relaxed);
        return;
    };

    let state = state();
    let mut message = MSG::default();
    loop {
        // Крюк low-level вызывается при разборе очереди сообщений, поэтому
        // очередь надо разбирать постоянно.
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe {
                let _ = TranslateMessage(&message);
                let _ = DispatchMessageW(&message);
            }
        }
        if state.has_picked.load(Ordering::Relaxed)
            || state.cancelled.load(Ordering::Relaxed)
            || state.broken.load(Ordering::Relaxed)
        {
            break;
        }
        if unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } as u16 & 0x8000 != 0 {
            state.cancelled.store(true, Ordering::Relaxed);
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    unsafe {
        let _ = UnhookWindowsHookEx(hook);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_is_written_as_six_hex_digits() {
        assert_eq!(hex(0x00FF_00), "#00ff00");
        assert_eq!(hex(0x123_456), "#123456");
        assert_eq!(hex(0x000_000), "#000000");
    }

    #[test]
    fn reading_a_screen_pixel_does_not_panic() {
        // Экран может быть недоступен (служба без сессии) — важно, что чтение
        // не падает, а просто не находит пикселя.
        let _ = color_at(0, 0);
    }
}
