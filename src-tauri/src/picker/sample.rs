//! Снимок экрана и выборка цвета.
//!
//! ## Почему `BitBlt`, а не `GetPixel`
//!
//! `GetPixel` даёт один пиксель и требует `GetDC`/`ReleaseDC` на каждый
//! вызов. Лупа обновляется на каждое движение мыши, и на 4K это заметно по
//! отклику. `BitBlt` маленького квадрата в битмап даёт сразу всю картинку:
//! из неё и лупа рисуется, и среднее считается — без второго обращения к
//! экрану.
//!
//! ## Координаты — физические пиксели
//!
//! Приложение работает в режиме «per monitor aware», поэтому `GetCursorPos`
//! и снимок экрана говорят на одном языке: один и тот же физический пиксель.
//! Лупа показывает именно его, и на экране с масштабом 200 % человек видит
//! вдвое больше деталей, чем получает в цвете.

use windows::Win32::Foundation::{COLORREF, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetPixel,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, RGBQUAD, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// Прямоугольник всего рабочего стола.
///
/// На двух мониторах он может начинаться с отрицательной координаты —
/// второй монитор слева. Всё, что считает координаты, обязано помнить про
/// это: иначе пипетка «уезжает» за край и не видит второй монитор.
pub fn virtual_screen() -> RECT {
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        RECT {
            left,
            top,
            right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// Цвет пикселя экрана в формате `0xRRGGBB`.
pub fn color_at(x: i32, y: i32) -> Option<u32> {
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

/// Цвет: три канала.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb {
    /// Красный.
    pub r: u8,
    /// Зелёный.
    pub g: u8,
    /// Синий.
    pub b: u8,
}

impl Rgb {
    /// `#rrggbb` — так цвет показывают и в интерфейсе, и в буфере обмена.
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// `COLORREF` для GDI: у него порядок `0x00BBGGRR`.
    pub fn colorref(self) -> COLORREF {
        COLORREF(((self.b as u32) << 16) | ((self.g as u32) << 8) | (self.r as u32))
    }
}

/// Размер пробы: сколько пикселей усреднять вокруг курсора.
///
/// Размер выбирает колесо мыши. Один пиксель — точный цвет векторной
/// картинки и интерфейса; квадрат — для отсканированных листов, где один
/// пиксель ничего не значит: там цвет «прыгает» на шуме скана.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    /// Один пиксель под курсором.
    Single,
    /// Квадрат 3×3.
    Box3,
    /// Квадрат 5×5.
    Box5,
}

impl Probe {
    /// Полуразмер квадрата пробы в пикселях.
    pub fn radius(self) -> i32 {
        match self {
            Probe::Single => 0,
            Probe::Box3 => 1,
            Probe::Box5 => 2,
        }
    }

    /// Крупнее или мельче. Колесо вверх — мельче: так точность набирается
    /// «в сторону» своего исходного положения.
    pub fn step(self, up: bool) -> Probe {
        match (self, up) {
            // Мельче единичного пикселя некуда, и крупнее квадрата 5×5 — тоже.
            (Probe::Single, true) => Probe::Single,
            (Probe::Single, false) => Probe::Box3,
            (Probe::Box3, true) => Probe::Single,
            (Probe::Box3, false) => Probe::Box5,
            (Probe::Box5, true) => Probe::Box3,
            (Probe::Box5, false) => Probe::Box5,
        }
    }

    /// Подпись для лупы.
    pub fn label(self) -> &'static str {
        match self {
            Probe::Single => "1×1",
            Probe::Box3 => "3×3",
            Probe::Box5 => "5×5",
        }
    }
}

/// Кадр: кусок экрана в буфере `BGRA`.
#[derive(Clone)]
pub struct Frame {
    /// Экранные координаты левого верхнего угла кадра.
    pub left: i32,
    /// Экранные координаты верхнего края кадра.
    pub top: i32,
    /// Ширина кадра в пикселях.
    pub width: i32,
    /// Высота кадра в пикселях.
    pub height: i32,
    /// Прямоугольник кадра, реально попавший на экран: за его пределами
    /// пикселей нет (монитор кончился).
    pub valid: RECT,
    /// Пиксели: четыре байта на пиксель — `B`, `G`, `R`, `A`.
    pub pixels: Vec<u8>,
}

impl Frame {
    /// Пустой кадр заданного размера.
    fn empty(width: i32, height: i32) -> Frame {
        Frame {
            left: 0,
            top: 0,
            width,
            height,
            valid: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// Пиксель по экранным координатам.
    pub fn pixel(&self, x: i32, y: i32) -> Option<Rgb> {
        if x < self.valid.left
            || x >= self.valid.right
            || y < self.valid.top
            || y >= self.valid.bottom
        {
            return None;
        }
        let index = (((y - self.top) * self.width + (x - self.left)) * 4) as usize;
        if index + 2 >= self.pixels.len() {
            return None;
        }
        Some(Rgb {
            b: self.pixels[index],
            g: self.pixels[index + 1],
            r: self.pixels[index + 2],
        })
    }

    /// Переписать пиксели из битмапа.
    fn copy_from(&mut self, bits: *const u8) {
        let size = (self.width * self.height * 4) as usize;
        if self.pixels.len() != size {
            self.pixels = vec![0; size];
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bits, self.pixels.as_mut_ptr(), size);
        }
    }
}

/// Квадрат экрана, снятый в битмап.
///
/// Битмап переиспользуется от снимка к снимку: создавать и удалять его на
/// каждом движении мыши — лишняя работа с ядром.
pub struct Capture {
    /// Контекст с битмапом.
    dc: HDC,
    /// Сам битмап.
    dib: HBITMAP,
    /// Что было выбрано до снимка: вернуть при снятии.
    previous: HGDIOBJ,
    /// Пиксели битмапа.
    bits: *mut u8,
    /// Последний кадр.
    frame: Frame,
}

impl Capture {
    /// Битмап заданного размера.
    pub fn new(width: i32, height: i32) -> Option<Capture> {
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return None;
            }
            let dc = CreateCompatibleDC(Some(screen));
            ReleaseDC(None, screen);
            if dc.is_invalid() {
                return None;
            }

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Отрицательная высота — строки сверху вниз: так буфер
                    // читается как картинка, а не как столбец наоборот.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                bmiColors: [RGBQUAD::default(); 1],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let previous = SelectObject(dc, HGDIOBJ(dib.0));

            Some(Capture {
                dc,
                dib,
                previous,
                bits: bits as *mut u8,
                frame: Frame::empty(width, height),
            })
        }
    }

    /// Контекст с битмапом: из него лупа растягивает снимок.
    pub fn dc(&self) -> HDC {
        self.dc
    }

    /// Последний кадр.
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Снять квадрат экрана с левым верхним углом в `(left, top)`.
    ///
    /// Часть кадра за краем экрана просто не снимается: в кадре она
    /// остаётся чёрной, и лупа рисует такие клетки иначе — как «край
    /// монитора», а не как чёрный пиксель.
    pub fn grab(&mut self, left: i32, top: i32) -> bool {
        let screen = virtual_screen();
        let clip_left = left.max(screen.left);
        let clip_top = top.max(screen.top);
        let clip_right = (left + self.frame.width).min(screen.right);
        let clip_bottom = (top + self.frame.height).min(screen.bottom);
        self.frame.left = left;
        self.frame.top = top;

        if clip_right <= clip_left || clip_bottom <= clip_top {
            self.frame.valid = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            return false;
        }
        self.frame.valid = RECT {
            left: clip_left,
            top: clip_top,
            right: clip_right,
            bottom: clip_bottom,
        };

        unsafe {
            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return false;
            }
            // `CAPTUREBLT` здесь не нужен: слоёные окна в снимок не
            // попадают, а лупа — как раз слоёное окно. С ним снимок видел бы
            // сам себя.
            let ok = BitBlt(
                self.dc,
                clip_left - left,
                clip_top - top,
                clip_right - clip_left,
                clip_bottom - clip_top,
                Some(screen_dc),
                clip_left,
                clip_top,
                SRCCOPY,
            )
            .is_ok();
            ReleaseDC(None, screen_dc);
            if ok {
                self.frame.copy_from(self.bits);
            }
            ok
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        unsafe {
            let _ = SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Усреднённый цвет пробы вокруг точки.
///
/// Пиксели за краем экрана в среднем не участвуют: иначе у края монитора
/// цвет затягивало бы чёрным.
pub fn average(frame: &Frame, probe: Probe, x: i32, y: i32) -> Option<Rgb> {
    let radius = probe.radius();
    let mut sum = (0u32, 0u32, 0u32);
    let mut count = 0u32;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let Some(pixel) = frame.pixel(x + dx, y + dy) else {
                continue;
            };
            sum.0 += u32::from(pixel.r);
            sum.1 += u32::from(pixel.g);
            sum.2 += u32::from(pixel.b);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some(Rgb {
        r: (sum.0 / count) as u8,
        g: (sum.1 / count) as u8,
        b: (sum.2 / count) as u8,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кадр с заданными пикселями.
    fn frame_with(pixels: &[u8], width: i32, height: i32, valid: RECT) -> Frame {
        Frame {
            left: 0,
            top: 0,
            width,
            height,
            valid,
            pixels: pixels.to_vec(),
        }
    }

    #[test]
    fn a_color_is_written_as_six_hex_digits() {
        assert_eq!(Rgb { r: 0, g: 255, b: 0 }.hex(), "#00ff00");
        assert_eq!(Rgb { r: 0x12, g: 0x34, b: 0x56 }.hex(), "#123456");
        assert_eq!(Rgb { r: 0, g: 0, b: 0 }.hex(), "#000000");
    }

    #[test]
    fn colorref_keeps_the_gdi_order() {
        // У GDI порядок каналов обратный: `0x00BBGGRR`.
        assert_eq!(
            Rgb { r: 0x11, g: 0x22, b: 0x33 }.colorref(),
            COLORREF(0x0033_2211)
        );
    }

    #[test]
    fn the_probe_grows_and_shrinks() {
        assert_eq!(Probe::Single.radius(), 0);
        assert_eq!(Probe::Box3.radius(), 1);
        assert_eq!(Probe::Box5.radius(), 2);
        // Колесо вверх делает пробу мельче, вниз — крупнее.
        assert_eq!(Probe::Box3.step(true), Probe::Single);
        assert_eq!(Probe::Box3.step(false), Probe::Box5);
        assert_eq!(Probe::Single.step(false), Probe::Box3);
        assert_eq!(Probe::Box5.step(true), Probe::Box3);
    }

    #[test]
    fn one_pixel_probe_takes_the_pixel_itself() {
        let frame = frame_with(
            &[0x10, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0xFF],
            2,
            1,
            RECT {
                left: 0,
                top: 0,
                right: 2,
                bottom: 1,
            },
        );
        let color = average(&frame, Probe::Single, 0, 0).expect("цвет есть");
        assert_eq!(color, Rgb { r: 0x30, g: 0x20, b: 0x10 });
    }

    #[test]
    fn a_box_probe_averages_its_pixels() {
        // Два пикселя: 0x10 и 0x30 по красному каналу.
        let frame = frame_with(
            &[0x00, 0x00, 0x10, 0xFF, 0x00, 0x00, 0x30, 0xFF],
            2,
            1,
            RECT {
                left: 0,
                top: 0,
                right: 2,
                bottom: 1,
            },
        );
        let color = average(&frame, Probe::Box3, 0, 0).expect("цвет есть");
        // Среднее по двум пикселям: (0x10 + 0x30) / 2 = 0x20.
        assert_eq!(color, Rgb { r: 0x20, g: 0, b: 0 });
    }

    #[test]
    fn pixels_outside_the_screen_do_not_join_the_average() {
        // В кадре один пиксель, а проба накрывает три: за краем экрана
        // пикселей нет, и среднее считается только по одному.
        let frame = frame_with(
            &[0x00, 0x00, 0x40, 0xFF],
            1,
            1,
            RECT {
                left: 0,
                top: 0,
                right: 1,
                bottom: 1,
            },
        );
        let color = average(&frame, Probe::Box3, 0, 0).expect("цвет есть");
        assert_eq!(color, Rgb { r: 0x40, g: 0, b: 0 });
    }

    #[test]
    fn reading_a_screen_pixel_does_not_panic() {
        // Экран может быть недоступен (служба без сессии) — важно, что
        // чтение не падает, а просто не находит пикселя.
        let _ = color_at(0, 0);
    }
}
