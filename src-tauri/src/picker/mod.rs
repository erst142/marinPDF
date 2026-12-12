//! Пипетка: цвет с экрана — из любой программы.
//!
//! ## Что изменилось
//!
//! Своя пипетка на GDI читает цвет с экрана напрямую, без посредника.
//! Раньше подсказка с цветом рисовалась внутри WebView2, и за пределами
//! окна приложения её не было видно: пипетка выглядела привязанной к
//! документу. Теперь лупа — отдельное окно Win32 поверх всех окон, и
//! работает она с любым монитором и любой программой.
//!
//! ## Жесты
//!
//! * **внутри окна marinPDF** — левая кнопка берёт цвет;
//! * **вне окна** — левая кнопка проходит насквозь (переключать окна и
//!   вкладки), цвет берёт средняя кнопка или левая при зажатой «Ё»;
//! * средняя кнопка и «Ё» гасятся, пока пипетка активна: иначе колесо
//!   закрывало бы вкладку браузера, а «ё» печаталась бы в чужом поле
//!   ввода;
//! * `Enter` — взять, `Esc` — отмена, стрелки — сдвиг курсора на пиксель
//!   (`Shift` — на десять);
//! * колесо внутри окна — размер пробы: 1×1, 3×3, 5×5;
//! * `Ctrl+Alt+C` — включить пипетку из любой программы.
//!
//! ## Поток
//!
//! Всё живёт в одном потоке наблюдателе: он держит горячую клавишу и
//! сессии выбора. Крюк мыши и крюк клавиатуры ставятся на время сессии и
//! снимаются сразу после — постоянного фонового хука клавиатуры в
//! программе нет.

pub mod magnifier;
pub mod notify;
pub mod sample;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    VK_DOWN, VK_ESCAPE, VK_LEFT, VK_OEM_3, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EnumWindows, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible, PeekMessageW,
    PostThreadMessageW, SetCursorPos, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    HC_ACTION, HHOOK, MSG, PM_REMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_HOTKEY, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEWHEEL,
    WINDOW_LONG_PTR_INDEX, WS_EX_LAYERED,
};

/// Номер горячей клавиши `Ctrl+Alt+C`.
const HOTKEY_ID: i32 = 0x71;

/// Индекс расширенного стиля окна: в крейте такой константы нет.
const GWLP_EXSTYLE: WINDOW_LONG_PTR_INDEX = WINDOW_LONG_PTR_INDEX(-20);

/// Клавиши пипетки — виртуальные коды обычными числами.
const KEY_ESCAPE: i32 = VK_ESCAPE.0 as i32;
const KEY_RETURN: i32 = VK_RETURN.0 as i32;
const KEY_LEFT: i32 = VK_LEFT.0 as i32;
const KEY_RIGHT: i32 = VK_RIGHT.0 as i32;
const KEY_UP: i32 = VK_UP.0 as i32;
const KEY_DOWN: i32 = VK_DOWN.0 as i32;
const KEY_SHIFT: i32 = VK_SHIFT.0 as i32;

/// «Ё» по физическому коду: в русской раскладке это «ё», в английской «~».
const KEY_OEM_3: i32 = VK_OEM_3.0 as i32;

/// Сообщение «пора начинать выбор».
const WM_APP_PICK: u32 = WM_APP + 1;

/// Подсказка в лупе, когда курсор над окном приложения.
const HINT_INSIDE: &str = "ЛКМ — взять цвет";

/// Подсказка в лупе, когда курсор над чужой программой.
const HINT_OUTSIDE: &str = "СКМ или Ё+ЛКМ — взять цвет";

/// Итог сессии выбора.
enum Outcome {
    /// Цвет выбран.
    Picked(String),
    /// Человек отменил выбор.
    Cancelled,
    /// Что-то сломалось.
    Failed(String),
}

/// Куда девать выбранный цвет.
enum Destination {
    /// Команда из интерфейса ждёт ответа.
    Caller(Sender<Result<Option<String>, String>>),
    /// Глобальный жест: цвет уходит в буфер, в плашку и в «последние цвета».
    Global,
}

/// Запрос, ждущий пипетки.
static REQUEST: Mutex<Option<Destination>> = Mutex::new(None);

/// Номер потока наблюдателя: ему шлют сообщение, когда нужен выбор.
static WATCHER: OnceLock<u32> = OnceLock::new();

/// Цвет, взятый глобальным жестом: интерфейс заберёт его, когда оживёт.
static PENDING: Mutex<Option<String>> = Mutex::new(None);

/// Идёт ли сейчас сессия выбора.
static SESSION: AtomicBool = AtomicBool::new(false);

/// Цвет под курсором: его показывает подсказка внутри окна приложения.
static UNDER_CURSOR: AtomicU32 = AtomicU32::new(0);

/// Читался ли цвет под курсором.
static HAS_COLOR: AtomicBool = AtomicBool::new(false);

/// Отметки крюка мыши.
///
/// Обработчик крюка не должен ждать: Windows снимает крюк, если он
/// задержался дольше полусекунды. Поэтому обработчик только ставит флаги,
/// а всю работу делает цикл сессии.
struct Flags {
    /// Левая кнопка: взять цвет.
    pick: AtomicBool,
    /// Средняя кнопка: взять цвет.
    pick_middle: AtomicBool,
    /// Колесо: 1 — вверх, -1 — вниз.
    wheel: AtomicI32,
}

static FLAGS: Flags = Flags {
    pick: AtomicBool::new(false),
    pick_middle: AtomicBool::new(false),
    wheel: AtomicI32::new(0),
};

/// Поднять наблюдателя: горячая клавиша должна работать сразу.
///
/// Вызывается при старте приложения, чтобы `Ctrl+Alt+C` была готова до
/// того, как человек ею воспользуется.
pub fn start() {
    let _ = ensure_watcher();
}

/// Взять цвет с экрана: ждёт выбора.
///
/// Отдаёт `Ok(Some(#rrggbb))`, если человек выбрал цвет, `Ok(None)`, если
/// отменил выбор клавишей `Esc`, и ошибку, если крюк поставить не удалось
/// (его могут запретить сторонние программы).
pub fn pick() -> Result<Option<String>, String> {
    let (reply, answer) = channel();
    {
        let mut slot = REQUEST.lock().unwrap();
        if slot.is_some() {
            return Err("пипетка уже выбирает цвет".to_string());
        }
        *slot = Some(Destination::Caller(reply));
    }

    let id = match ensure_watcher() {
        Ok(id) => id,
        Err(reason) => {
            *REQUEST.lock().unwrap() = None;
            return Err(reason);
        }
    };
    unsafe {
        if PostThreadMessageW(id, WM_APP_PICK, WPARAM(0), LPARAM(0)).is_err() {
            *REQUEST.lock().unwrap() = None;
            return Err("не удалось разбудить пипетку".to_string());
        }
    }

    match answer.recv_timeout(Duration::from_secs(600)) {
        Ok(result) => result,
        Err(_) => {
            *REQUEST.lock().unwrap() = None;
            Err("пипетка не ответила".to_string())
        }
    }
}

/// Цвет, взятый глобальным жестом, пока интерфейс его не забрал.
///
/// Цвет из чужой программы некому вернуть сразу: приложение может быть
/// свёрнуто. Он копируется в буфер обмена и показывается плашкой, а
/// интерфейс забирает его, когда человек вернётся к окну.
pub fn take_pending() -> Option<String> {
    PENDING.lock().unwrap().take()
}

/// Цвет под курсором прямо сейчас: `#rrggbb` либо `None`.
pub fn color_under_cursor() -> Option<String> {
    if !HAS_COLOR.load(Ordering::Relaxed) {
        return None;
    }
    Some(hex(UNDER_CURSOR.load(Ordering::Relaxed)))
}

/// `#rrggbb` из `0xRRGGBB`.
fn hex(color: u32) -> String {
    format!("#{:06x}", color & 0xFF_FFFF)
}

/// Поток наблюдателя: держит горячую клавишу и сессии выбора.
fn watcher_loop(ready: Sender<u32>) {
    unsafe {
        // Очередь сообщений нужна до всего остального: без неё сообщение
        // из другого потока не доставится.
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_REMOVE);
        let id = GetCurrentThreadId();
        let _ = ready.send(id);

        let _hotkey = register_hotkey();
        let host = notify::Host::new();

        loop {
            let result = GetMessageW(&mut message, None, 0, 0);
            if result.0 <= 0 {
                break;
            }
            match message.message {
                WM_HOTKEY => session(Destination::Global, host.as_ref()),
                WM_APP_PICK => {
                    let request = REQUEST.lock().unwrap().take();
                    if let Some(destination) = request {
                        session(destination, host.as_ref());
                    }
                }
                _ => {}
            }
            let _ = TranslateMessage(&message);
            let _ = DispatchMessageW(&message);
        }
    }
}

/// Поднять поток наблюдателя и вернуть его номер.
fn ensure_watcher() -> Result<u32, String> {
    static START: OnceLock<()> = OnceLock::new();
    START.get_or_init(|| {
        let (ready, answered) = channel();
        let spawned = std::thread::Builder::new()
            .name("marinpdf-picker".to_string())
            .spawn(move || watcher_loop(ready));
        if spawned.is_err() {
            return;
        }
        if let Ok(id) = answered.recv_timeout(Duration::from_secs(5)) {
            let _ = WATCHER.set(id);
        }
    });
    WATCHER
        .get()
        .copied()
        .ok_or_else(|| "пипетка не поднялась".to_string())
}

/// Горячая клавиша `Ctrl+Alt+C`: включить пипетку из любой программы.
fn register_hotkey() -> Option<()> {
    let modifiers: HOT_KEY_MODIFIERS = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    unsafe { RegisterHotKey(None, HOTKEY_ID, modifiers, b'C' as u32).ok() }
}

/// Провести сессию выбора и разнести результат.
fn session(destination: Destination, host: Option<&notify::Host>) {
    let outcome = run_session();
    match destination {
        Destination::Caller(reply) => {
            let _ = reply.send(match outcome {
                Outcome::Picked(color) => Ok(Some(color)),
                Outcome::Cancelled => Ok(None),
                Outcome::Failed(reason) => Err(reason),
            });
        }
        Destination::Global => {
            if let Outcome::Picked(color) = outcome {
                notify::clipboard(&color);
                if let Some(host) = host {
                    host.show(&format!("Цвет взят: {color} — в буфере обмена"));
                }
                *PENDING.lock().unwrap() = Some(color);
            }
        }
    }
}

/// Сессия выбора цвета.
fn run_session() -> Outcome {
    let Some(mouse) = install_mouse_hook() else {
        return Outcome::Failed("не удалось перехватить мышь".to_string());
    };
    let Some(keyboard) = install_keyboard_hook() else {
        unsafe {
            let _ = UnhookWindowsHookEx(mouse);
        }
        return Outcome::Failed("не удалось перехватить клавиатуру".to_string());
    };
    let Some(mut loupe) = magnifier::Magnifier::new() else {
        unsafe {
            let _ = UnhookWindowsHookEx(mouse);
            let _ = UnhookWindowsHookEx(keyboard);
        }
        return Outcome::Failed("не удалось открыть лупу".to_string());
    };
    let Some(mut capture) = sample::Capture::new(magnifier::GRID, magnifier::GRID) else {
        unsafe {
            let _ = UnhookWindowsHookEx(mouse);
            let _ = UnhookWindowsHookEx(keyboard);
        }
        return Outcome::Failed("не удалось снять экран".to_string());
    };

    SESSION.store(true, Ordering::SeqCst);
    HAS_COLOR.store(false, Ordering::Relaxed);

    let mut probe = sample::Probe::Single;
    let keys = Keys::default();
    let mut last_arrow = Instant::now() - Duration::from_secs(1);
    let mut shown: Option<(i32, i32, sample::Probe, bool, Option<sample::Rgb>)> = None;

    let outcome = loop {
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_err() {
            break Outcome::Cancelled;
        }
        let inside = inside_own_window(point.x, point.y);

        // Снимок экрана и цвет под курсором.
        capture.grab(point.x - magnifier::HALF, point.y - magnifier::HALF);
        let color = sample::average(capture.frame(), probe, point.x, point.y);
        if let Some(color) = color {
            UNDER_CURSOR.store(
                ((color.r as u32) << 16) | ((color.g as u32) << 8) | color.b as u32,
                Ordering::Relaxed,
            );
            HAS_COLOR.store(true, Ordering::Relaxed);
        }

        // Лупу перерисовываем, только когда что-то изменилось: смена окна
        // compositor на каждый кадр не бесплатна.
        let state = (point.x, point.y, probe, inside, color);
        if shown != Some(state) {
            loupe.update(
                &capture,
                point,
                color,
                probe,
                if inside { HINT_INSIDE } else { HINT_OUTSIDE },
            );
            shown = Some(state);
        }

        // Клавиши.
        if keys.down(KEY_ESCAPE) {
            break Outcome::Cancelled;
        }
        if keys.down(KEY_RETURN) {
            break Outcome::Picked(take_color(&capture, probe, point.x, point.y));
        }

        // Стрелки двигают курсор на пиксель: в тонкую линию иначе не
        // попасть, а мышь для этого слишком грубая.
        let edges = [
            keys.down(KEY_LEFT),
            keys.down(KEY_RIGHT),
            keys.down(KEY_UP),
            keys.down(KEY_DOWN),
        ];
        let held = [
            keys.held(KEY_LEFT),
            keys.held(KEY_RIGHT),
            keys.held(KEY_UP),
            keys.held(KEY_DOWN),
        ];
        let mut arrow: Option<(i32, i32)> = None;
        for index in 0..edges.len() {
            if edges[index] {
                arrow = Some(ARROWS[index]);
                last_arrow = Instant::now();
                break;
            }
        }
        if arrow.is_none() && last_arrow.elapsed() >= Duration::from_millis(40) {
            for index in 0..held.len() {
                if held[index] {
                    arrow = Some(ARROWS[index]);
                    last_arrow = Instant::now();
                    break;
                }
            }
        }
        if let Some((dx, dy)) = arrow {
            let step = if keys.held(KEY_SHIFT) { 10 } else { 1 };
            unsafe {
                let _ = SetCursorPos(point.x + dx * step, point.y + dy * step);
            }
        }

        // Мышь.
        if FLAGS.pick.swap(false, Ordering::Relaxed)
            || FLAGS.pick_middle.swap(false, Ordering::Relaxed)
        {
            break Outcome::Picked(take_color(&capture, probe, point.x, point.y));
        }
        let wheel = FLAGS.wheel.swap(0, Ordering::Relaxed);
        if wheel != 0 {
            probe = probe.step(wheel > 0);
        }

        // Сообщения: горячая клавиша во время сессии — отмена.
        if pump_messages() {
            break Outcome::Cancelled;
        }
        std::thread::sleep(Duration::from_millis(8));
    };

    SESSION.store(false, Ordering::SeqCst);
    unsafe {
        let _ = UnhookWindowsHookEx(keyboard);
        let _ = UnhookWindowsHookEx(mouse);
    }
    loupe.hide();
    outcome
}

/// Направления стрелок.
const ARROWS: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

/// Цвет под точкой: если пикселя нет (край монитора), берём последний
/// известный.
fn take_color(
    capture: &sample::Capture,
    probe: sample::Probe,
    x: i32,
    y: i32,
) -> String {
    sample::average(capture.frame(), probe, x, y)
        .map(|color| color.hex())
        .unwrap_or_else(|| hex(UNDER_CURSOR.load(Ordering::Relaxed)))
}

/// Разобрать сообщения сессии. `true` — сессию надо прервать.
fn pump_messages() -> bool {
    let mut message = MSG::default();
    let mut cancel = false;
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if message.message == WM_HOTKEY {
                cancel = true;
            }
            let _ = TranslateMessage(&message);
            let _ = DispatchMessageW(&message);
        }
    }
    cancel
}

/// Обработчик крюка мыши.
unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = wparam.0 as u32;
        match message {
            WM_LBUTTONDOWN => {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                // Внутри окна приложения щелчок берёт цвет. Вне — проходит
                // насквозь: человек переключает окна и вкладки, а цвет берёт
                // средней кнопкой или с зажатой «Ё».
                if inside_own_window(point.x, point.y) || key_held(KEY_OEM_3) {
                    FLAGS.pick.store(true, Ordering::Relaxed);
                    return LRESULT(1);
                }
            }
            WM_LBUTTONUP => {
                // Отпускание гасим, если нажатие было наше: иначе чужое
                // окно получит щелчок без нажатия.
                if FLAGS.pick.load(Ordering::Relaxed) {
                    return LRESULT(1);
                }
            }
            WM_MBUTTONDOWN => {
                // Средняя кнопка гасится всегда: иначе колесо закрывало бы
                // вкладку браузера или открывало ссылку.
                FLAGS.pick_middle.store(true, Ordering::Relaxed);
                return LRESULT(1);
            }
            WM_MBUTTONUP => {
                return LRESULT(1);
            }
            WM_MOUSEWHEEL => {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                // Колесо меняет размер пробы только над окном приложения:
                // в чужой программе человек прокручивает страницу.
                if inside_own_window(point.x, point.y) {
                    let delta = (wparam.0 >> 16) as i16;
                    FLAGS.wheel.store(if delta >= 0 { 1 } else { -1 }, Ordering::Relaxed);
                    return LRESULT(1);
                }
            }
            _ => {}
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Обработчик крюка клавиатуры.
///
/// Крюк живёт только время сессии: вне её клавиши идут куда шли — «ё»
/// остаётся обычной буквой.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let message = wparam.0 as u32;
        if message == WM_KEYDOWN || message == WM_KEYUP {
            let key = (lparam.0 as u32) & 0xFF;
            // Гасим клавиши, которыми управляет пипетка: иначе «ё»
            // напечаталась бы в чужом поле ввода, а стрелки листали бы
            // чужой документ.
            if key == KEY_OEM_3 as u32
                || key == KEY_ESCAPE as u32
                || key == KEY_RETURN as u32
                || (KEY_LEFT as u32..=KEY_DOWN as u32).contains(&key)
            {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

/// Поставить крюк мыши.
fn install_mouse_hook() -> Option<HHOOK> {
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| windows::Win32::Foundation::HINSTANCE(m.0));
        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), module, 0).ok()
    }
}

/// Поставить крюк клавиатуры.
fn install_keyboard_hook() -> Option<HHOOK> {
    unsafe {
        let module = GetModuleHandleW(None).ok().map(|m| windows::Win32::Foundation::HINSTANCE(m.0));
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), module, 0).ok()
    }
}

/// Клавиша зажата прямо сейчас.
fn key_held(key: i32) -> bool {
    unsafe { GetAsyncKeyState(key) as u16 & 0x8000 != 0 }
}

/// Состояние клавиш: нужно отличать новое нажатие от удержания.
struct Keys {
    /// Что было нажато в прошлый раз.
    state: Mutex<[bool; 256]>,
}

impl Default for Keys {
    fn default() -> Keys {
        Keys {
            state: Mutex::new([false; 256]),
        }
    }
}

impl Keys {
    /// Клавиша нажата именно сейчас, а не была нажата раньше.
    fn down(&self, key: i32) -> bool {
        let pressed = key_held(key);
        let mut state = self.state.lock().unwrap();
        let index = key as usize;
        let was = state[index];
        state[index] = pressed;
        pressed && !was
    }

    /// Клавиша зажата прямо сейчас.
    fn held(&self, key: i32) -> bool {
        key_held(key)
    }
}

/// Прямоугольники наших окон.
///
/// Перечисление окон на каждый кадр лупы слишком дорого, поэтому список
/// обновляется раз в четверть секунды: окно за это время успевает
/// переехать или свернуться, но лупа не тормозит.
struct OwnWindows {
    /// Прямоугольники.
    rects: Vec<RECT>,
    /// Когда обновлён список.
    at: Instant,
}

static OWN: Mutex<Option<OwnWindows>> = Mutex::new(None);

/// Наши окна: в них щелчок означает «взять цвет».
fn own_rects() -> Vec<RECT> {
    let mut guard = OWN.lock().unwrap();
    let fresh = guard
        .as_ref()
        .map(|windows| windows.at.elapsed() < Duration::from_millis(250))
        .unwrap_or(false);
    if !fresh {
        *guard = Some(OwnWindows {
            rects: collect_own_windows(),
            at: Instant::now(),
        });
    }
    guard
        .as_ref()
        .map(|windows| windows.rects.clone())
        .unwrap_or_default()
}

/// Курсор над окном приложения?
fn inside_own_window(x: i32, y: i32) -> bool {
    own_rects()
        .iter()
        .any(|rect| x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom)
}

/// Перечислить окна нашего процесса.
fn collect_own_windows() -> Vec<RECT> {
    let mut rects: Vec<RECT> = Vec::new();
    unsafe {
        let _ = EnumWindows(
            Some(collect_window),
            LPARAM(&mut rects as *mut Vec<RECT> as isize),
        );
    }
    rects
}

/// Собрать окна нашего процесса.
unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut process = 0u32;
    let _ = GetWindowThreadProcessId(hwnd, Some(&mut process));
    if process != process_id() {
        return BOOL(1);
    }
    // Слоёные окна — это наша лупа, а не окно приложения.
    let style = GetWindowLongPtrW(hwnd, GWLP_EXSTYLE) as u32;
    if style & WS_EX_LAYERED.0 != 0 {
        return BOOL(1);
    }
    // Свёрнутое окно человек видит значком в панели задач: щелчок по
    // нему должен доходить до панели, а не брать цвет.
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_ok() {
        let list = &mut *(lparam.0 as *mut Vec<RECT>);
        list.push(rect);
    }
    BOOL(1)
}

/// Номер процесса.
fn process_id() -> u32 {
    static ID: OnceLock<u32> = OnceLock::new();
    *ID.get_or_init(|| unsafe { GetCurrentProcessId() })
}
