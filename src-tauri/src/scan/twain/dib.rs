//! Разбор картинки, полученной «родной» передачей TWAIN.
//!
//! В этом режиме источник отдаёт не файл и не поток, а **дескриптор блока
//! глобальной памяти** с упакованным DIB: заголовок, за ним палитра, за ней
//! пиксели. Формат древний, но описан однозначно, и разобрать его надёжнее,
//! чем полагаться на файловую передачу, которую поддерживает не всякий
//! источник.
//!
//! ## Три места, где обычно текут гигабайты
//!
//! 1. **Блок принадлежит нам.** После `MSG_GET` владение переходит к
//!    приложению: если не освободить, каждый лист навсегда съедает свои сто
//!    мегабайт. Здесь за это отвечает [`NativeImage`] — освобождение стоит в
//!    `Drop`, поэтому работает и при ошибке разбора, и при панике.
//! 2. **Блокировка парная.** `GlobalLock` увеличивает счётчик, и без
//!    `GlobalUnlock` блок нельзя ни переместить, ни освободить. Внутри —
//!    отдельная маленькая обёртка ровно для этого.
//! 3. **Разбор не должен верить заголовку.** Ширина, высота и число бит
//!    приходят из чужого кода. Прежде чем считать смещения, все размеры
//!    проверяются на вменяемость и сверяются с фактическим размером блока:
//!    иначе испорченный заголовок превращается в чтение за пределами буфера.
//!
//! ## Строки идут снизу вверх
//!
//! У DIB положительная высота означает, что первая строка в памяти — **нижняя**
//! строка изображения. Забыть об этом легко, а на скане это выглядит как
//! перевёрнутый лист, и списывают такое обычно на сканер.

#![cfg(windows)]

use image::{DynamicImage, GrayImage, RgbImage};
use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

use crate::error::{AppError, AppResult};

/// Заголовок DIB. Объявлен здесь, а не взят из системных биндингов, чтобы
/// разбор не зависел от того, как их когда-нибудь переименуют.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct BitmapInfoHeader {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bit_count: u16,
    compression: u32,
    size_image: u32,
    x_pels_per_meter: i32,
    y_pels_per_meter: i32,
    clr_used: u32,
    clr_important: u32,
}

/// Без сжатия.
const BI_RGB: u32 = 0;
/// Цветовые каналы заданы масками — вместо палитры лежат три числа.
const BI_BITFIELDS: u32 = 3;

/// Заголовок `BITMAPINFOHEADER`: маски каналов идут следом за ним.
const BITMAP_INFO_HEADER: usize = 40;
/// Заголовок `BITMAPV4HEADER`: маски каналов лежат внутри заголовка.
const BITMAP_V4_HEADER: usize = 108;

/// Канал по своей маске: сдвиг и предел.
///
/// Маска задаёт, где в пикселе лежит канал и сколько бит он занимает, —
/// порядок байтов тут ни при чём.
struct Channel {
    mask: u32,
    shift: u32,
    max: u32,
}

impl Channel {
    /// Канал по маске. `None` — маска пустая: такого канала нет.
    fn new(mask: u32) -> Option<Channel> {
        if mask == 0 {
            return None;
        }
        let shift = mask.trailing_zeros();
        let bits = mask.count_ones();
        // 32 бита — предел: сдвиг на столько бит ушёл бы за край слова.
        let max = if bits >= 32 { u32::MAX } else { (1u32 << bits) - 1 };
        Some(Channel { mask, shift, max })
    }

    /// Значение канала из пикселя, растянутое до восьми бит.
    fn value(&self, pixel: u32) -> u8 {
        let raw = (pixel & self.mask) >> self.shift;
        // Предел канала должен стать белым, а не 254-м серым, поэтому делим
        // с округлением. Считаем в 64 бита: умножение на 255 на широком
        // канале иначе переполнилось бы.
        (((raw as u64 * 255) + (self.max as u64 / 2)) / self.max as u64) as u8
    }
}

/// Маски каналов: как цвет записан в пикселе.
struct ChannelMasks {
    red: Channel,
    green: Channel,
    blue: Channel,
}

/// Блок глобальной памяти с картинкой, полученный от источника.
pub struct NativeImage {
    handle: HGLOBAL,
}

impl NativeImage {
    /// Принимает дескриптор во владение.
    ///
    /// # Безопасность
    ///
    /// Дескриптор обязан быть настоящим блоком глобальной памяти, полученным
    /// от `DAT_IMAGENATIVEXFER`, и больше нигде не использоваться: с этого
    /// момента освобождать его будет обёртка.
    pub unsafe fn from_handle(handle: HGLOBAL) -> Option<NativeImage> {
        if handle.0.is_null() {
            return None;
        }
        Some(NativeImage { handle })
    }

    /// Разбирает содержимое в обычное изображение.
    pub fn decode(&self) -> AppResult<DynamicImage> {
        let available = unsafe { GlobalSize(self.handle) };
        if available < std::mem::size_of::<BitmapInfoHeader>() {
            return Err(AppError::msg(
                "Источник вернул слишком маленький блок памяти — картинки в нём нет.",
            ));
        }

        let _lock = Lock::acquire(self.handle)?;
        let base = _lock.pointer as *const u8;

        // Заголовок читаем побайтовой копией: выравнивание блока нам не
        // обещали, а обычное разыменование на невыровненном адресе — это
        // неопределённое поведение, а не просто медленное чтение.
        let header: BitmapInfoHeader = unsafe { std::ptr::read_unaligned(base as *const _) };

        decode_dib(base, available, header)
    }
}

impl Drop for NativeImage {
    fn drop(&mut self) {
        // Блок наш — освобождаем. Ошибку показывать некому и незачем: она
        // означает лишь, что кто-то ещё держит блокировку.
        let _ = unsafe { GlobalFree(Some(self.handle)) };
    }
}

/// Парная блокировка блока памяти.
struct Lock {
    handle: HGLOBAL,
    pointer: *mut core::ffi::c_void,
}

impl Lock {
    fn acquire(handle: HGLOBAL) -> AppResult<Lock> {
        let pointer = unsafe { GlobalLock(handle) };
        if pointer.is_null() {
            return Err(AppError::msg(
                "Не удалось получить доступ к памяти с изображением от сканера.",
            ));
        }
        Ok(Lock { handle, pointer })
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = unsafe { GlobalUnlock(self.handle) };
    }
}

/// Собственно разбор. Вынесен отдельно, чтобы его можно было проверить
/// тестами на собранном вручную буфере, без сканера и без Windows-дескрипторов.
fn decode_dib(base: *const u8, available: usize, header: BitmapInfoHeader) -> AppResult<DynamicImage> {
    if header.size < 40 {
        return Err(AppError::msg(format!(
            "Неизвестный формат заголовка изображения (размер {})",
            header.size
        )));
    }

    let width = header.width;
    // Отрицательная высота означает, что строки идут сверху вниз.
    let top_down = header.height < 0;
    let height = header.height.unsigned_abs() as usize;
    let width = if width > 0 { width as usize } else { 0 };

    if width == 0 || height == 0 {
        return Err(AppError::msg("Сканер вернул пустое изображение"));
    }
    // Предел на всякий случай: лист A4 в 1200 dpi — это 14 тысяч точек.
    if width > 200_000 || height > 200_000 {
        return Err(AppError::msg(format!(
            "Неправдоподобный размер изображения: {width}×{height}"
        )));
    }

    let bits = header.bit_count as usize;
    if !matches!(bits, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err(AppError::msg(format!(
            "Сканер прислал {bits} бит на пиксель — такой формат не поддерживается."
        )));
    }
    if header.compression != BI_RGB && header.compression != BI_BITFIELDS {
        return Err(AppError::msg(
            "Сканер прислал сжатое изображение; включите передачу без сжатия \
             в настройках драйвера.",
        ));
    }

    // При `BI_BITFIELDS` вместо палитры идут маски каналов: что в пикселе
    // красный, а что зелёный, задают они, а не порядок байтов.
    let bitfields = header.compression == BI_BITFIELDS;

    // Палитра идёт сразу за заголовком. Её длина задаётся полем `clr_used`,
    // а при нуле — полной глубиной, но только для форматов с палитрой.
    let palette_entries = if bitfields {
        0
    } else if bits <= 8 {
        if header.clr_used > 0 {
            (header.clr_used as usize).min(1 << bits)
        } else {
            1 << bits
        }
    } else {
        0
    };

    let header_size = header.size as usize;
    let palette_offset = header_size;
    // У `BITMAPINFOHEADER` маски идут следом за заголовком, у V4 и V5 —
    // лежат внутри него. В обоих случаях они занимают место между
    // заголовком и пикселями — на этом и сдвигается начало растра.
    let masks_bytes = if bitfields && header_size < BITMAP_V4_HEADER {
        3 * 4
    } else {
        0
    };
    let masks = if bitfields {
        read_channel_masks(base, available, header_size)?
    } else {
        None
    };
    let pixels_offset = palette_offset + palette_entries * 4 + masks_bytes;

    // Шаг строки: каждая выравнивается на границу четырёх байтов.
    let stride = ((width * bits + 31) / 32) * 4;
    let needed = pixels_offset + stride * height;
    if needed > available {
        return Err(AppError::msg(format!(
            "Изображение от сканера обрезано: нужно {needed} байт, получено {available}"
        )));
    }

    let palette: Vec<[u8; 3]> = if bits <= 8 && !bitfields {
        (0..palette_entries)
            .map(|index| {
                let at = palette_offset + index * 4;
                let entry = unsafe { std::slice::from_raw_parts(base.add(at), 4) };
                // В DIB порядок каналов обратный: синий, зелёный, красный.
                [entry[2], entry[1], entry[0]]
            })
            .collect()
    } else {
        Vec::new()
    };

    // Оттенки серого узнаём по самой палитре, а не по числу бит: сканер
    // отдаёт полутона восемью битами с серой палитрой, и держать такой лист
    // цветным — это втрое больше памяти и втрое больше места в PDF.
    let grayscale = !palette.is_empty()
        && palette
            .iter()
            .all(|colour| colour[0] == colour[1] && colour[1] == colour[2]);

    let row_at = |y: usize| -> &[u8] {
        // При положительной высоте первая строка в памяти — нижняя.
        let source_row = if top_down { y } else { height - 1 - y };
        let at = pixels_offset + source_row * stride;
        unsafe { std::slice::from_raw_parts(base.add(at), stride) }
    };

    if grayscale || bits == 1 {
        // Пиксели пишутся прямо в буфер картинки, а не через `put_pixel`:
        // на листе A4 в 300 dpi это семнадцать миллионов вызовов с проверкой
        // границ на каждом.
        let mut data = vec![0u8; width * height];
        for y in 0..height {
            let row = row_at(y);
            let target = &mut data[y * width..(y + 1) * width];
            for x in 0..width {
                let value = sample_index(row, x, bits);
                target[x] = palette
                    .get(value)
                    .map(|colour| colour[0])
                    // Палитры нет — считаем, что нуль это чёрный, а предел белый.
                    .unwrap_or(if value == 0 { 0 } else { 255 });
            }
        }
        let out = GrayImage::from_raw(width as u32, height as u32, data)
            .ok_or_else(|| AppError::msg("Сканер вернул изображение неверного размера"))?;
        return Ok(DynamicImage::ImageLuma8(out));
    }

    let stride = width * 3;
    let mut data = vec![0u8; stride * height];

    // 24 бита — это те же три байта на пиксель, только в обратном порядке
    // каналов. Строка копируется целиком одним движением, а каналы меняются
    // местами уже на месте: так на миллион пикселей не остаётся ни одного
    // вызова с проверкой границ.
    if bits == 24 {
        for y in 0..height {
            let row = row_at(y);
            let target = &mut data[y * stride..(y + 1) * stride];
            target.copy_from_slice(&row[..stride]);
            for pixel in target.chunks_exact_mut(3) {
                pixel.swap(0, 2);
            }
        }
        let out = RgbImage::from_raw(width as u32, height as u32, data)
            .ok_or_else(|| AppError::msg("Сканер вернул изображение неверного размера"))?;
        return Ok(DynamicImage::ImageRgb8(out));
    }

    // 32 бита: четыре байта на пиксель, из них цвет занимает три, а четвёртый
    // — неиспользуемый. Порядок каналов задают маски, а без них (обычный
    // `BI_RGB`) — обратный, как и в 24 битах.
    if bits == 32 {
        for y in 0..height {
            let row = row_at(y);
            let target = &mut data[y * stride..(y + 1) * stride];
            for x in 0..width {
                let at = x * 4;
                let colour = match &masks {
                    Some(masks) => {
                        let pixel = u32::from_le_bytes([
                            row[at], row[at + 1], row[at + 2], row[at + 3],
                        ]);
                        [
                            masks.red.value(pixel),
                            masks.green.value(pixel),
                            masks.blue.value(pixel),
                        ]
                    }
                    None => [row[at + 2], row[at + 1], row[at]],
                };
                target[x * 3] = colour[0];
                target[x * 3 + 1] = colour[1];
                target[x * 3 + 2] = colour[2];
            }
        }
        let out = RgbImage::from_raw(width as u32, height as u32, data)
            .ok_or_else(|| AppError::msg("Сканер вернул изображение неверного размера"))?;
        return Ok(DynamicImage::ImageRgb8(out));
    }

    for y in 0..height {
        let row = row_at(y);
        let target = &mut data[y * stride..(y + 1) * stride];
        for x in 0..width {
            let colour = match bits {
                4 | 8 => {
                    let index = sample_index(row, x, bits);
                    palette.get(index).copied().unwrap_or([0, 0, 0])
                }
                16 => {
                    let at = x * 2;
                    let packed = u16::from_le_bytes([row[at], row[at + 1]]) as u32;
                    match &masks {
                        Some(masks) => [
                            masks.red.value(packed),
                            masks.green.value(packed),
                            masks.blue.value(packed),
                        ],
                        // Без масок — пять бит на канал, старший бит не
                        // используется.
                        None => {
                            let red = ((packed >> 10) & 0x1f) as u8;
                            let green = ((packed >> 5) & 0x1f) as u8;
                            let blue = (packed & 0x1f) as u8;
                            // Растягиваем пять бит до восьми так, чтобы белое осталось белым.
                            [
                                red << 3 | red >> 2,
                                green << 3 | green >> 2,
                                blue << 3 | blue >> 2,
                            ]
                        }
                    }
                }
                _ => unreachable!("форматы 24 и 32 разобраны выше"),
            };
            target[x * 3] = colour[0];
            target[x * 3 + 1] = colour[1];
            target[x * 3 + 2] = colour[2];
        }
    }

    let out = RgbImage::from_raw(width as u32, height as u32, data)
        .ok_or_else(|| AppError::msg("Сканер вернул изображение неверного размера"))?;
    Ok(DynamicImage::ImageRgb8(out))
}

/// Читает маски каналов из заголовка DIB.
///
/// У `BITMAPINFOHEADER` маски идут следом за заголовком, у V4 и V5 — лежат
/// внутри него. Порядок каналов у сканеров разный: одни пишут BGR, другие —
/// BGR с переставленными красным и зелёным, и по одному порядку байтов такой
/// скан читается неверно.
///
/// `None` — масок нет или они пустые: тогда остаётся прежний порядок байтов
/// (синий, зелёный, красный).
fn read_channel_masks(
    base: *const u8,
    available: usize,
    header_size: usize,
) -> AppResult<Option<ChannelMasks>> {
    let inside = header_size >= BITMAP_V4_HEADER;
    let at = if inside { BITMAP_INFO_HEADER } else { header_size };
    // У V4 и V5 четыре маски: последняя — альфа-канал. В PDF он не нужен
    // (страница непрозрачна), но место он занимает, и заголовок должен быть
    // целым.
    let count = if inside { 4 } else { 3 };
    if at + count * 4 > available {
        return Err(AppError::msg(
            "Сканер прислал обрезанный заголовок с масками каналов",
        ));
    }
    let read = |index: usize| -> u32 {
        let bytes = unsafe { std::slice::from_raw_parts(base.add(at + index * 4), 4) };
        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    };
    let _alpha = if inside { Some(read(3)) } else { None };
    match (
        Channel::new(read(0)),
        Channel::new(read(1)),
        Channel::new(read(2)),
    ) {
        (Some(red), Some(green), Some(blue)) => Ok(Some(ChannelMasks { red, green, blue })),
        _ => Ok(None),
    }
}

/// Достаёт номер цвета для пикселя в строке с палитрой.
fn sample_index(row: &[u8], x: usize, bits: usize) -> usize {
    match bits {
        1 => {
            let byte = row.get(x / 8).copied().unwrap_or(0);
            // Старший бит — самый левый пиксель.
            ((byte >> (7 - (x % 8))) & 1) as usize
        }
        4 => {
            let byte = row.get(x / 2).copied().unwrap_or(0);
            if x % 2 == 0 {
                (byte >> 4) as usize
            } else {
                (byte & 0x0f) as usize
            }
        }
        _ => row.get(x).copied().unwrap_or(0) as usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Собирает DIB так, как его отдал бы сканер.
    fn build(width: i32, height: i32, bits: u16, palette: &[[u8; 3]], rows: &[Vec<u8>]) -> Vec<u8> {
        let stride = ((width as usize * bits as usize + 31) / 32) * 4;
        let mut buffer = Vec::new();

        let header = BitmapInfoHeader {
            size: 40,
            width,
            height,
            planes: 1,
            bit_count: bits,
            compression: BI_RGB,
            size_image: (stride * rows.len()) as u32,
            x_pels_per_meter: 11811,
            y_pels_per_meter: 11811,
            clr_used: palette.len() as u32,
            clr_important: 0,
        };
        buffer.extend_from_slice(unsafe {
            std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                std::mem::size_of::<BitmapInfoHeader>(),
            )
        });
        for colour in palette {
            buffer.extend_from_slice(&[colour[2], colour[1], colour[0], 0]);
        }
        for row in rows {
            let mut row = row.clone();
            row.resize(stride, 0);
            buffer.extend_from_slice(&row);
        }
        buffer
    }

    fn decode(buffer: &[u8]) -> AppResult<DynamicImage> {
        let header: BitmapInfoHeader = unsafe { std::ptr::read_unaligned(buffer.as_ptr() as *const _) };
        decode_dib(buffer.as_ptr(), buffer.len(), header)
    }

    #[test]
    fn rows_come_bottom_up() {
        // Две строки по два пикселя: нижняя белая, верхняя чёрная.
        let buffer = build(
            2,
            2,
            24,
            &[],
            &[
                vec![255, 255, 255, 255, 255, 255], // в памяти первая — нижняя
                vec![0, 0, 0, 0, 0, 0],
            ],
        );
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();

        assert_eq!(image.get_pixel(0, 0).0, [0, 0, 0], "сверху должна быть чёрная");
        assert_eq!(
            image.get_pixel(0, 1).0,
            [255, 255, 255],
            "снизу должна быть белая"
        );
    }

    #[test]
    fn negative_height_means_top_down() {
        let buffer = build(
            2,
            -2,
            24,
            &[],
            &[
                vec![255, 255, 255, 255, 255, 255], // теперь первая — верхняя
                vec![0, 0, 0, 0, 0, 0],
            ],
        );
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();
        assert_eq!(image.get_pixel(0, 0).0, [255, 255, 255]);
    }

    #[test]
    fn channels_are_swapped_from_bgr() {
        // Один красный пиксель: в DIB он записан как синий-зелёный-красный.
        let buffer = build(1, 1, 24, &[], &[vec![0, 0, 255]]);
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0], "красный обязан остаться красным");
    }

    #[test]
    fn bilevel_becomes_gray_not_colour() {
        // Чёрно-белый лист: два цвета в палитре, один бит на пиксель.
        let buffer = build(8, 1, 1, &[[0, 0, 0], [255, 255, 255]], &[vec![0b1010_1010]]);
        let image = decode(&buffer).expect("разбор должен пройти");
        let gray = match image {
            DynamicImage::ImageLuma8(gray) => gray,
            other => panic!("ждали полутоновое изображение, получили {other:?}"),
        };
        assert_eq!(gray.get_pixel(0, 0).0[0], 255, "старший бит — левый пиксель");
        assert_eq!(gray.get_pixel(1, 0).0[0], 0);
    }

    #[test]
    fn grayscale_palette_is_recognised() {
        let palette: Vec<[u8; 3]> = (0..=255u8).map(|v| [v, v, v]).collect();
        let buffer = build(2, 1, 8, &palette, &[vec![10, 200]]);
        let image = decode(&buffer).expect("разбор должен пройти");
        match image {
            DynamicImage::ImageLuma8(gray) => {
                assert_eq!(gray.get_pixel(0, 0).0[0], 10);
                assert_eq!(gray.get_pixel(1, 0).0[0], 200);
            }
            other => panic!("серая палитра обязана давать полутона, получили {other:?}"),
        }
    }

    #[test]
    fn truncated_buffer_is_refused_instead_of_read_past_the_end() {
        let rows: Vec<Vec<u8>> = (0..64).map(|_| vec![0u8; 192]).collect();
        let mut buffer = build(64, 64, 24, &[], &rows);
        buffer.truncate(100);
        let error = decode(&buffer).expect_err("обрезанный буфер обязан быть отвергнут");
        assert!(
            error.to_string().contains("обрезано"),
            "сообщение должно объяснять причину: {error}"
        );
    }

    #[test]
    fn nonsense_header_does_not_panic() {
        let rows: Vec<Vec<u8>> = (0..4).map(|_| vec![0u8; 12]).collect();
        let mut buffer = build(4, 4, 24, &[], &rows);
        // Портим ширину так, как это сделал бы сбойный драйвер.
        buffer[4..8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(decode(&buffer).is_err(), "неправдоподобный размер обязан быть отвергнут");
    }

    /// Собирает DIB с масками каналов: так его отдаёт сканер, когда цвет
    /// задан масками, а не порядком байтов.
    fn build_bitfields(
        width: i32,
        height: i32,
        bits: u16,
        masks: [u32; 3],
        rows: &[Vec<u8>],
    ) -> Vec<u8> {
        let stride = ((width as usize * bits as usize + 31) / 32) * 4;
        let mut buffer = Vec::new();

        let header = BitmapInfoHeader {
            size: BITMAP_INFO_HEADER as u32,
            width,
            height,
            planes: 1,
            bit_count: bits,
            compression: BI_BITFIELDS,
            size_image: (stride * rows.len()) as u32,
            x_pels_per_meter: 11811,
            y_pels_per_meter: 11811,
            clr_used: 0,
            clr_important: 0,
        };
        buffer.extend_from_slice(unsafe {
            std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                std::mem::size_of::<BitmapInfoHeader>(),
            )
        });
        // Маски идут следом за заголовком.
        for mask in masks {
            buffer.extend_from_slice(&mask.to_le_bytes());
        }
        for row in rows {
            let mut row = row.clone();
            row.resize(stride, 0);
            buffer.extend_from_slice(&row);
        }
        buffer
    }

    /// Собирает DIB с заголовком V4: маски лежат внутри заголовка.
    fn build_v4(
        width: i32,
        height: i32,
        masks: [u32; 4],
        rows: &[Vec<u8>],
    ) -> Vec<u8> {
        let stride = ((width as usize * 32 + 31) / 32) * 4;
        let mut buffer = vec![0u8; BITMAP_V4_HEADER];
        buffer[0..4].copy_from_slice(&(BITMAP_V4_HEADER as u32).to_le_bytes());
        buffer[4..8].copy_from_slice(&width.to_le_bytes());
        buffer[8..12].copy_from_slice(&height.to_le_bytes());
        buffer[12..14].copy_from_slice(&1u16.to_le_bytes());
        buffer[14..16].copy_from_slice(&32u16.to_le_bytes());
        buffer[16..20].copy_from_slice(&BI_BITFIELDS.to_le_bytes());
        for (index, mask) in masks.iter().enumerate() {
            let at = BITMAP_INFO_HEADER + index * 4;
            buffer[at..at + 4].copy_from_slice(&mask.to_le_bytes());
        }
        for row in rows {
            let mut row = row.clone();
            row.resize(stride, 0);
            buffer.extend_from_slice(&row);
        }
        buffer
    }

    /// Цвет берётся по маскам, а не по порядку байтов.
    #[test]
    fn bitfields_reads_colour_by_masks() {
        let buffer = build_bitfields(
            1,
            1,
            32,
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF],
            &[vec![0x00, 0x00, 0xFF, 0x00]],
        );
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();
        assert_eq!(
            image.get_pixel(0, 0).0,
            [255, 0, 0],
            "красный обязан остаться красным"
        );
    }

    /// Порядок байтов тут другой: тот же красный, но маски у сканера свои.
    /// По фиксированному порядку BGR вышел бы синий.
    #[test]
    fn bitfields_with_own_masks_are_not_read_as_bgr() {
        let buffer = build_bitfields(
            1,
            1,
            32,
            [0x0000_00FF, 0x0000_FF00, 0x00FF_0000],
            &[vec![0xFF, 0x00, 0x00, 0x00]],
        );
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();
        assert_eq!(
            image.get_pixel(0, 0).0,
            [255, 0, 0],
            "красный обязан остаться красным, а не посинеть"
        );
    }

    /// У заголовка V4 маски лежат внутри заголовка: растр начинается сразу
    /// после него, иначе картинка съехала бы на двенадцать байт.
    #[test]
    fn bitfields_in_header_v4_are_read_from_the_right_place() {
        let buffer = build_v4(
            1,
            1,
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000],
            &[vec![0x00, 0x00, 0xFF, 0x00]],
        );
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();
        assert_eq!(
            image.get_pixel(0, 0).0,
            [255, 0, 0],
            "красный обязан остаться красным"
        );
    }

    /// Пятнадцать бит на канал: маски задают, какой канал где лежит.
    #[test]
    fn bitfields_work_for_sixteen_bits() {
        let buffer = build_bitfields(
            1,
            1,
            16,
            [0x0000_7C00, 0x0000_03E0, 0x0000_001F],
            &[vec![0x00, 0x7C]],
        );
        let image = decode(&buffer).expect("разбор должен пройти").to_rgb8();
        assert_eq!(image.get_pixel(0, 0).0, [255, 0, 0]);
    }
}
