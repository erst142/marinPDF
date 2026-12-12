//! Лупа: маленькое нативное окно поверх всех окон.
//!
//! ## Почему своё окно, а не подсказка в интерфейсе
//!
//! Подсказка внутри WebView2 видна только пока видно окно приложения.
//! Пипетка нужна как раз там, где окна нет: в браузере, в Word, на
//! рабочем столе. Поэтому лупа — отдельное окно Win32: всегда сверху,
//! всегда на том мониторе, где курсор.
//!
//! ## Как рисуется
//!
//! Окно слоёное (`WS_EX_LAYERED`), картинка заливается в него через
//! `UpdateLayeredWindow`. Внутри — растр, который рисует GDI: снимок
//! экрана растягивается с `COLORONCOLOR` (соседние пиксели не смешиваются —
//! иначе лупа мылила бы цвет), поверх идёт рамка центрального пикселя и
//! плашка с цветом и подсказкой.

use std::sync::OnceLock;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, FillRect, GetStockObject,
    GetTextExtentPoint32W, LineTo, MoveToEx, Rectangle, SelectObject, SetBkMode,
    SetStretchBltMode, SetTextColor, StretchBlt, TextOutW, AC_SRC_ALPHA, AC_SRC_OVER,
    BLENDFUNCTION, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLORONCOLOR, DEFAULT_CHARSET,
    DEFAULT_PITCH, FF_MODERN, FW_NORMAL, HBRUSH, HGDIOBJ, HFONT, NULL_BRUSH, OUT_DEFAULT_PRECIS,
    PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, SetWindowPos, ShowWindow, UpdateLayeredWindow,
    HWND_TOPMOST, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, ULW_ALPHA, WM_NCHITTEST, WNDCLASSW,
    WNDCLASS_STYLES, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};

use super::sample;

/// Сколько пикселей экрана показывает лупа.
pub const GRID: i32 = 15;

/// Во сколько раз пиксель больше настоящего.
const ZOOM: i32 = 8;

/// Высота плашки под сеткой: цвет, проба и подсказка.
const PANEL: i32 = 44;

/// Ширина карточки.
const CARD_WIDTH: i32 = GRID * ZOOM;

/// Высота карточки.
const CARD_HEIGHT: i32 = GRID * ZOOM + PANEL;

/// Насколько лупа отходит от курсора.
const GAP: i32 = 18;

/// Фон карточки.
const CARD_BG: (u8, u8, u8) = (0x1c, 0x1c, 0x22);

/// Клетка за краем экрана: пикселя там нет.
const OUTSIDE: (u8, u8, u8) = (0x30, 0x30, 0x3a);

/// Линии сетки.
const GRID_LINE: (u8, u8, u8) = (0x44, 0x44, 0x52);

/// Цвет текста.
const TEXT: (u8, u8, u8) = (0xf2, 0xf2, 0xf7);

/// Приглушённый текст.
const MUTED: (u8, u8, u8) = (0x9c, 0x9c, 0xac);

/// Полуразмер сетки: центральная клетка.
pub const HALF: i32 = GRID / 2;

/// `COLORREF` из трёх каналов: у GDI порядок обратный.
fn colorref(rgb: (u8, u8, u8)) -> COLORREF {
    COLORREF(((rgb.2 as u32) << 16) | ((rgb.1 as u32) << 8) | (rgb.0 as u32))
}

/// Имя класса окна: одно на всё время работы программы.
fn class_name() -> PCWSTR {
    // Строка в `OnceLock` лежит как есть: `PCWSTR` нельзя делить между
    // потоками, а указатель — можно.
    static NAME: OnceLock<&'static [u16]> = OnceLock::new();
    let name = NAME.get_or_init(|| {
        let wide: Vec<u16> = "marinPDF.Loupe\0".encode_utf16().collect();
        Box::leak(wide.into_boxed_slice())
    });
    PCWSTR(name.as_ptr())
}

/// Обработчик окна: рисовать тут нечего, картинку заливает ядро.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCHITTEST {
        // Мыши не нужно: лупа ничего не принимает, всё делает крюк.
        return LRESULT(-1);
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

/// Зарегистрировать класс окна — один раз за жизнь программы.
fn ensure_class() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| unsafe {
        let Ok(module) = GetModuleHandleW(None) else {
            return;
        };
        let class = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: HINSTANCE(module.0),
            hIcon: Default::default(),
            hCursor: Default::default(),
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: class_name(),
        };
        RegisterClassW(&class);
    });
}

/// Шрифт: высота со знаком минус — это высота знака в логических пикселях.
fn font(height: i32, family: &str) -> HFONT {
    let wide: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
    let leaked: &'static [u16] = Box::leak(wide.into_boxed_slice());
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_MODERN.0 as u32 | DEFAULT_PITCH.0 as u32,
            PCWSTR(leaked.as_ptr()),
        )
    }
}

/// Лупа: окно поверх всех окон с увеличенным куском экрана.
pub struct Magnifier {
    /// Окно.
    hwnd: HWND,
    /// Контекст с картинкой.
    dc: windows::Win32::Graphics::Gdi::HDC,
    /// Битмап картинки.
    dib: windows::Win32::Graphics::Gdi::HBITMAP,
    /// Что было выбрано до битмапа: вернуть при снятии.
    previous: HGDIOBJ,
    /// Пиксели картинки.
    bits: *mut u8,
    /// Шрифт для цвета.
    hex_font: HFONT,
    /// Шрифт для подсказки.
    hint_font: HFONT,
}

impl Magnifier {
    /// Создать окно лупы.
    pub fn new() -> Option<Magnifier> {
        unsafe {
            ensure_class();
            let module = GetModuleHandleW(None).ok()?;
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOPMOST
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                class_name(),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                CARD_WIDTH,
                CARD_HEIGHT,
                None,
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
            .ok()?;

            let screen = windows::Win32::Graphics::Gdi::GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let dc = windows::Win32::Graphics::Gdi::CreateCompatibleDC(Some(screen));
            windows::Win32::Graphics::Gdi::ReleaseDC(None, screen);
            if dc.is_invalid() {
                return None;
            }

            let info = windows::Win32::Graphics::Gdi::BITMAPINFO {
                bmiHeader: windows::Win32::Graphics::Gdi::BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>()
                        as u32,
                    biWidth: CARD_WIDTH,
                    biHeight: -CARD_HEIGHT,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: windows::Win32::Graphics::Gdi::BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [windows::Win32::Graphics::Gdi::RGBQUAD::default(); 1],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(dib) = windows::Win32::Graphics::Gdi::CreateDIBSection(
                Some(dc),
                &info,
                windows::Win32::Graphics::Gdi::DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) else {
                let _ = windows::Win32::Graphics::Gdi::DeleteDC(dc);
                return None;
            };
            let previous = SelectObject(dc, HGDIOBJ(dib.0));

            Some(Magnifier {
                hwnd,
                dc,
                dib,
                previous,
                bits: bits as *mut u8,
                hex_font: font(-14, "Consolas"),
                hint_font: font(-13, "Segoe UI"),
            })
        }
    }

    /// Прямоугольник карточки.
    fn card() -> RECT {
        RECT {
            left: 0,
            top: 0,
            right: CARD_WIDTH,
            bottom: CARD_HEIGHT,
        }
    }

    /// Перерисовать лупу и поставить её рядом с курсором.
    ///
    /// `cursor` — экранные координаты курсора: по ним лупа знает, где
    /// центр и куда встать, чтобы не закрывать сам пиксель.
    pub fn update(
        &mut self,
        capture: &sample::Capture,
        cursor: POINT,
        color: Option<sample::Rgb>,
        probe: sample::Probe,
        hint: &str,
    ) {
        unsafe {
            let dc = self.dc;
            // Подложка.
            let brush = CreateSolidBrush(colorref(CARD_BG));
            FillRect(dc, &Self::card(), brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));

            // Снимок экрана: растягиваем без сглаживания, иначе соседние
            // пиксели смешались бы и лупа мылила бы цвет.
            let _ = SetStretchBltMode(dc, COLORONCOLOR);
            let _ = StretchBlt(
                dc,
                0,
                0,
                GRID * ZOOM,
                GRID * ZOOM,
                Some(capture.dc()),
                0,
                0,
                GRID,
                GRID,
                SRCCOPY,
            );

            // Клетки за краем экрана: пикселя там нет, и чёрным они
            // выглядели бы как настоящий цвет.
            let frame = capture.frame();
            let outside = CreateSolidBrush(colorref(OUTSIDE));
            for row in 0..GRID {
                for column in 0..GRID {
                    let x = cursor.x - HALF + column;
                    let y = cursor.y - HALF + row;
                    let inside = x >= frame.valid.left
                        && x < frame.valid.right
                        && y >= frame.valid.top
                        && y < frame.valid.bottom;
                    if inside {
                        continue;
                    }
                    let cell = RECT {
                        left: column * ZOOM,
                        top: row * ZOOM,
                        right: (column + 1) * ZOOM,
                        bottom: (row + 1) * ZOOM,
                    };
                    FillRect(dc, &cell, outside);
                }
            }
            let _ = DeleteObject(outside.into());

            // Линии сетки: по ним видно, где пиксель, а где его край.
            let pen = CreatePen(PS_SOLID, 1, colorref(GRID_LINE));
            let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
            for index in 1..GRID {
                let offset = index * ZOOM;
                let _ = MoveToEx(dc, offset, 0, None);
                let _ = LineTo(dc, offset, GRID * ZOOM);
                let _ = MoveToEx(dc, 0, offset, None);
                let _ = LineTo(dc, GRID * ZOOM, offset);
            }
            let _ = SelectObject(dc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));

            // Рамка центрального пикселя: чёрный ободок, поверх белый —
            // так рамка видна на любом фоне.
            let center = RECT {
                left: HALF * ZOOM,
                top: HALF * ZOOM,
                right: (HALF + 1) * ZOOM,
                bottom: (HALF + 1) * ZOOM,
            };
            let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let halo = CreatePen(PS_SOLID, 3, colorref((0x08, 0x08, 0x0c)));
            let old_pen = SelectObject(dc, HGDIOBJ(halo.0));
            let _ = Rectangle(dc, center.left, center.top, center.right, center.bottom);
            let _ = SelectObject(dc, old_pen);
            let _ = DeleteObject(HGDIOBJ(halo.0));
            let mark = CreatePen(PS_SOLID, 1, colorref(TEXT));
            let old_pen = SelectObject(dc, HGDIOBJ(mark.0));
            let _ = Rectangle(dc, center.left, center.top, center.right, center.bottom);
            let _ = SelectObject(dc, old_pen);
            let _ = DeleteObject(HGDIOBJ(mark.0));
            let _ = SelectObject(dc, old_brush);

            // Плашка: образец цвета, шестизначный код и размер пробы.
            let panel = RECT {
                left: 0,
                top: GRID * ZOOM,
                right: CARD_WIDTH,
                bottom: CARD_HEIGHT,
            };
            let brush = CreateSolidBrush(colorref(CARD_BG));
            FillRect(dc, &panel, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));

            let swatch = RECT {
                left: 6,
                top: GRID * ZOOM + 6,
                right: 24,
                bottom: GRID * ZOOM + 24,
            };
            let brush = CreateSolidBrush(color.map(|c| c.colorref()).unwrap_or(colorref((0x40, 0x40, 0x48))));
            FillRect(dc, &swatch, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let border = CreatePen(PS_SOLID, 1, colorref(GRID_LINE));
            let old_pen = SelectObject(dc, HGDIOBJ(border.0));
            let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(dc, swatch.left, swatch.top, swatch.right, swatch.bottom);
            let _ = SelectObject(dc, old_pen);
            let _ = SelectObject(dc, old_brush);
            let _ = DeleteObject(HGDIOBJ(border.0));

            let _ = SetBkMode(dc, TRANSPARENT);
            let hex = color.map(|c| c.hex()).unwrap_or_else(|| "—".to_string());
            let hex_text: Vec<u16> = hex.encode_utf16().collect();
            let old_font = SelectObject(dc, HGDIOBJ(self.hex_font.0));
            let _ = SetTextColor(dc, colorref(TEXT));
            let _ = TextOutW(dc, 30, GRID * ZOOM + 6, &hex_text);

            // Размер пробы — справа, чтобы не спорить с кодом цвета.
            let probe_text: Vec<u16> = probe.label().encode_utf16().collect();
            let mut size = SIZE { cx: 0, cy: 0 };
            let _ = GetTextExtentPoint32W(dc, &probe_text, &mut size);
            let _ = SetTextColor(dc, colorref(MUTED));
            let _ = TextOutW(dc, CARD_WIDTH - 6 - size.cx, GRID * ZOOM + 8, &probe_text);
            let _ = SelectObject(dc, old_font);

            // Подсказка жеста: строка подсказки всегда перед глазами.
            let hint_text: Vec<u16> = hint.encode_utf16().collect();
            let old_font = SelectObject(dc, HGDIOBJ(self.hint_font.0));
            let _ = SetTextColor(dc, colorref(MUTED));
            let _ = TextOutW(dc, 6, GRID * ZOOM + 26, &hint_text);
            let _ = SelectObject(dc, old_font);

            // Картинка непрозрачная: проставляем альфу целиком. GDI её не
            // трогает, а слоёному окну она нужна.
            let size = (CARD_WIDTH * CARD_HEIGHT * 4) as usize;
            let pixels = std::slice::from_raw_parts_mut(self.bits, size);
            for pixel in pixels.chunks_exact_mut(4) {
                pixel[3] = 255;
            }

            // Куда встать: рядом с курсором, но не на него.
            let screen = sample::virtual_screen();
            let mut left = cursor.x + GAP;
            let mut top = cursor.y + GAP;
            if left + CARD_WIDTH > screen.right {
                left = cursor.x - GAP - CARD_WIDTH;
            }
            if top + CARD_HEIGHT > screen.bottom {
                top = cursor.y - GAP - CARD_HEIGHT;
            }
            if left < screen.left {
                left = screen.left;
            }
            if top < screen.top {
                top = screen.top;
            }

            let position = POINT { x: left, y: top };
            let size = SIZE {
                cx: CARD_WIDTH,
                cy: CARD_HEIGHT,
            };
            let source = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&position),
                Some(&size),
                Some(self.dc),
                Some(&source),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                left,
                top,
                CARD_WIDTH,
                CARD_HEIGHT,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    /// Спрятать лупу.
    pub fn hide(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picker::sample::{Capture, Probe};

    /// Пиксель нарисованной карточки: `(R, G, B, A)`.
    fn card_pixel(magnifier: &Magnifier, x: i32, y: i32) -> (u8, u8, u8, u8) {
        let size = (CARD_WIDTH * CARD_HEIGHT * 4) as usize;
        let pixels = unsafe { std::slice::from_raw_parts(magnifier.bits, size) };
        let index = ((y * CARD_WIDTH + x) * 4) as usize;
        let pixel = &pixels[index..index + 4];
        // В буфере порядок `B`, `G`, `R`, `A`.
        (pixel[2], pixel[1], pixel[0], pixel[3])
    }

    /// Лупа показывает в центре сетки тот самый пиксель, что под курсором.
    #[test]
    fn в_центре_сетки_цвет_под_курсором() {
        let Some(mut capture) = Capture::new(GRID, GRID) else {
            return;
        };
        let screen = sample::virtual_screen();
        let point = POINT {
            x: (screen.left + screen.right) / 2,
            y: (screen.top + screen.bottom) / 2,
        };
        if !capture.grab(point.x - HALF, point.y - HALF) {
            return;
        }
        let Some(color) = sample::average(capture.frame(), Probe::Single, point.x, point.y) else {
            return;
        };
        let Some(mut loupe) = Magnifier::new() else {
            return;
        };
        loupe.update(&capture, point, Some(color), Probe::Single, "ЛКМ — взять цвет");

        let (r, g, b, a) = card_pixel(&loupe, HALF * ZOOM + ZOOM / 2, HALF * ZOOM + ZOOM / 2);
        assert_eq!(a, 255, "картинка непрозрачная: без альфы окно было бы чёрным");
        assert_eq!(
            (r, g, b),
            (color.r, color.g, color.b),
            "в центре сетки — цвет под курсором"
        );
    }

    /// Клетки за краем экрана рисуются иначе: пикселя там нет.
    #[test]
    fn за_краем_экрана_не_чёрный_пиксель() {
        let Some(mut capture) = Capture::new(GRID, GRID) else {
            return;
        };
        let screen = sample::virtual_screen();
        // Левый верхний угол экрана: часть сетки уходит за монитор.
        let point = POINT {
            x: screen.left,
            y: screen.top,
        };
        capture.grab(point.x - HALF, point.y - HALF);
        let Some(mut loupe) = Magnifier::new() else {
            return;
        };
        loupe.update(&capture, point, None, Probe::Single, "ЛКМ — взять цвет");
        let (r, g, b, _) = card_pixel(&loupe, 1, 1);
        assert!(
            (r, g, b) != (0, 0, 0),
            "клетка за краем экрана помечена, а не выглядит как чёрный пиксель"
        );
    }
}

impl Drop for Magnifier {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.hex_font.0));
            let _ = DeleteObject(HGDIOBJ(self.hint_font.0));
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
        }
    }
}
