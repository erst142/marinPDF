//! Тестовые файлы DjVu, собранные кодировщиком самого `djvu-rs`.
//!
//! Чужие книги в тестах не нужны, а свои документы туда и вовсе нельзя. Всё,
//! что проверяется, — маска, текстовый слой, поворот, оглавление, фон — здесь
//! задаётся явно, и тест знает, где что должно оказаться.

#![allow(dead_code)]

use djvu_rs::djvm::{DjvmSpool, DjvmStreamWriter};
use djvu_rs::djvu_encode::PageEncoder;
use djvu_rs::metadata::DjVuMetadata;
use djvu_rs::text::{Rect, TextLayer, TextZone, TextZoneKind};
use djvu_rs::{Bitmap, DjVuBookmark, Pixmap};

/// Слово на странице: текст и рамка в пикселях. Под рамкой рисуется чёрный
/// брусок — «напечатанное» слово, которое потом ищется на растре.
#[derive(Clone, Copy)]
pub struct Ink {
    pub text: &'static str,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

pub const fn ink(text: &'static str, x: u32, y: u32, w: u32, h: u32) -> Ink {
    Ink { text, x, y, w, h }
}

fn zone(kind: TextZoneKind, x: u32, y: u32, w: u32, h: u32, text: String, children: Vec<TextZone>) -> TextZone {
    TextZone {
        kind,
        rect: Rect { x, y, width: w, height: h },
        text,
        children,
    }
}

fn bounds(words: &[Ink]) -> (u32, u32, u32, u32) {
    let x0 = words.iter().map(|w| w.x).min().unwrap_or(0);
    let y0 = words.iter().map(|w| w.y).min().unwrap_or(0);
    let x1 = words.iter().map(|w| w.x + w.w).max().unwrap_or(0);
    let y1 = words.iter().map(|w| w.y + w.h).max().unwrap_or(0);
    (x0, y0, x1 - x0, y1 - y0)
}

/// Штриховая страница: бруски под словами и, если `with_text`, слой
/// «страница → абзац → строки → слова».
pub fn bilevel_page(width: u32, height: u32, dpi: u16, lines: &[&[Ink]], with_text: bool) -> Vec<u8> {
    let mut mask = Bitmap::new(width, height);
    for word in lines.iter().flat_map(|line| line.iter()) {
        for y in word.y..word.y + word.h {
            for x in word.x..word.x + word.w {
                mask.set(x, y, true);
            }
        }
    }
    let mut encoder = PageEncoder::from_bitmap(&mask).with_dpi(dpi);
    if with_text {
        encoder = encoder.with_text_layer(text_layer(width, height, lines));
    }
    let page = encoder.encode().expect("закодировать штриховую страницу");
    with_symbol_dictionary(&page, &mask)
}

/// Штриховая страница с готовой маской — для проверок, которым мало брусков:
/// нужны буквы, их почти-копии, растровые точки.
pub fn bilevel_page_with_mask(mask: &Bitmap, dpi: u16) -> Vec<u8> {
    let page = PageEncoder::from_bitmap(mask)
        .with_dpi(dpi)
        .encode()
        .expect("закодировать штриховую страницу");
    with_symbol_dictionary(&page, mask)
}

/// Штриховая страница в том виде, в каком её пишет сам `PageEncoder`: маска
/// одним прямым растром. Лист крупнее 64 млн пикселей его же декодер
/// раскодировать не берётся — ради этого случая функция и нужна.
pub fn bilevel_page_direct(width: u32, height: u32, dpi: u16) -> Vec<u8> {
    let mut mask = Bitmap::new(width, height);
    for y in height / 4..height / 4 + 40 {
        for x in width / 4..width * 3 / 4 {
            mask.set(x, y, true);
        }
    }
    PageEncoder::from_bitmap(&mask)
        .with_dpi(dpi)
        .encode()
        .expect("закодировать штриховую страницу")
}

/// Подменяет маску страницы на закодированную словарём символов.
///
/// `PageEncoder` пишет штриховую страницу одним прямым растром, нарезанным на
/// плитки, — а настоящие кодировщики (`cjb2`, `minidjvu`) раскладывают
/// страницу на связные компоненты и повторяющиеся буквы, как
/// `encode_jb2_dict`, — так и здесь. Прямой растр в A4 в 600 dpi — 34,8
/// миллиона пикселей, и предохранитель декодера (64 миллиона на лист) он
/// теперь проходит, но страница получается заметно крупнее.
fn with_symbol_dictionary(page: &[u8], mask: &Bitmap) -> Vec<u8> {
    use djvu_rs::iff::{self, Chunk};
    let mut file = iff::parse(page).expect("разобрать страницу");
    let Chunk::Form { children, .. } = &mut file.root else {
        panic!("страница — не FORM");
    };
    for child in children.iter_mut() {
        if let Chunk::Leaf { id, data } = child {
            if id == b"Sjbz" {
                *data = djvu_rs::jb2_encode::encode_jb2_dict(mask);
            }
        }
    }
    iff::emit(&file)
}

fn text_layer(width: u32, height: u32, lines: &[&[Ink]]) -> TextLayer {
    let mut text = String::new();
    let mut line_zones = Vec::new();
    for line in lines {
        let line_text = line.iter().map(|w| w.text).collect::<Vec<_>>().join(" ");
        let words = line
            .iter()
            .map(|w| zone(TextZoneKind::Word, w.x, w.y, w.w, w.h, w.text.into(), vec![]))
            .collect();
        let (x, y, w, h) = bounds(line);
        line_zones.push(zone(TextZoneKind::Line, x, y, w, h, line_text.clone(), words));
        text.push_str(&line_text);
        text.push('\n');
    }
    let all: Vec<Ink> = lines.iter().flat_map(|l| l.iter().copied()).collect();
    let (x, y, w, h) = bounds(&all);
    let para = zone(TextZoneKind::Para, x, y, w, h, text.trim_end().into(), line_zones);
    let page = zone(TextZoneKind::Page, 0, 0, width, height, text.clone(), vec![para]);
    TextLayer { text, zones: vec![page] }
}

/// Лист книжного скана, собранный по слоям вручную — так его пишут DjVuLibre
/// и Document Express: бумага `BG44` втрое мельче листа, штриховая маска
/// `Sjbz` в полном разрешении, цвет краски `FG44` в двенадцать раз мельче.
///
/// Свой `PageEncoder` так не умеет: цвет краски он пишет палитрой `FGbz`
/// (вариант `FG44` авторы рассматривали и отклонили). А в настоящих книгах —
/// и во всём публичном корпусе `djvu-rs` — передний план как раз `FG44`,
/// поэтому лист собирается из чанков напрямую.
///
/// Бумага темнеет книзу, краска слева синяя, справа красная: так видно и
/// подмену слоёв местами, и потерю цвета, и сдвиг маски.
pub fn scan_page(width: u32, height: u32, dpi: u16, lines: &[&[Ink]]) -> Vec<u8> {
    scan_sheet(width, height, dpi, lines, true)
}

/// Тот же лист, но без слоя переднего плана: краска чёрная. Так выглядят
/// сканы, где цвет текста не выделяли, и в PDF такой лист ложится маской с
/// заливкой, а не картинкой с трафаретом.
pub fn scan_page_black_ink(width: u32, height: u32, dpi: u16, lines: &[&[Ink]]) -> Vec<u8> {
    scan_sheet(width, height, dpi, lines, false)
}

fn scan_sheet(width: u32, height: u32, dpi: u16, lines: &[&[Ink]], coloured: bool) -> Vec<u8> {
    use djvu_rs::iff::{self, Chunk, DjvuFile};

    let mut mask = Bitmap::new(width, height);
    for word in lines.iter().flat_map(|line| line.iter()) {
        for y in word.y..word.y + word.h {
            for x in word.x..word.x + word.w {
                mask.set(x, y, true);
            }
        }
    }

    let paper = {
        let (w, h) = (width.div_ceil(3), height.div_ceil(3));
        let mut pixmap = Pixmap::white(w, h);
        for y in 0..h {
            let shade = (y * 24 / h.max(1)) as u8;
            for x in 0..w {
                pixmap.set_rgb(x, y, 236 - shade, 226 - shade, 202 - shade);
            }
        }
        pixmap
    };
    let ink = {
        let (w, h) = (width.div_ceil(12), height.div_ceil(12));
        let mut pixmap = Pixmap::white(w, h);
        for y in 0..h {
            for x in 0..w {
                if x < w / 2 {
                    pixmap.set_rgb(x, y, 20, 40, 150);
                } else {
                    pixmap.set_rgb(x, y, 150, 30, 20);
                }
            }
        }
        pixmap
    };

    let options = djvu_rs::iw44_encode::Iw44EncodeOptions::default();
    let leaf = |id: &[u8; 4], data: Vec<u8>| Chunk::Leaf { id: *id, data };
    let mut children = vec![
        leaf(b"INFO", djvu_rs::chunk_encode::encode_info(width as u16, height as u16, dpi)),
        leaf(b"Sjbz", djvu_rs::jb2_encode::encode_jb2_dict(&mask)),
    ];
    if coloured {
        for body in djvu_rs::iw44_encode::encode_iw44_color(&ink, &options) {
            children.push(leaf(b"FG44", body));
        }
    }
    for body in djvu_rs::iw44_encode::encode_iw44_color(&paper, &options) {
        children.push(leaf(b"BG44", body));
    }

    iff::emit(&DjvuFile {
        root: Chunk::Form {
            secondary_id: *b"DJVU",
            // Длина пересчитывается при записи; здесь она только задаёт
            // чётность выравнивания последнего чанка.
            length: 0,
            children,
        },
    })
}

/// Цветная страница: левая половина красная, правая — плавный переход.
/// Кодировщик раскладывает её на фон, маску и палитру — как настоящий скан
/// журнала.
pub fn colour_page(width: u32, height: u32, dpi: u16) -> Vec<u8> {
    let mut pixmap = Pixmap::white(width, height);
    for y in 0..height {
        for x in 0..width {
            if x < width / 2 {
                pixmap.set_rgb(x, y, 200, 40, 40);
            } else {
                pixmap.set_rgb(x, y, 40, (y * 255 / height) as u8, 200);
            }
        }
    }
    PageEncoder::from_pixmap(&pixmap)
        .with_dpi(dpi)
        .encode()
        .expect("закодировать цветную страницу")
}

/// Метка на цветном листе: тёмный квадрат в родных пикселях страницы.
/// По их центрам тест и ловит сдвиг картинки.
#[derive(Clone, Copy)]
pub struct Mark {
    pub x: u32,
    pub y: u32,
    pub size: u32,
}

pub const fn mark(x: u32, y: u32, size: u32) -> Mark {
    Mark { x, y, size }
}

/// Цветной лист с метками: светлый фон из трёх областей, полоса средней
/// яркости и тёмные квадраты в заданных местах.
///
/// Кодировщик разложит это ровно так, как раскладывает скан журнала: светлое
/// уйдёт в фон `BG44`, тёмные квадраты — в маску `Sjbz` с палитрой `FGbz`.
/// Фон в DjVu лежит с прореживанием 1:12 и сам по себе сдвиг покажет слабо,
/// а метки на маске — резкие, и их центр считается с точностью до долей
/// пикселя.
pub fn marked_colour_page(width: u32, height: u32, dpi: u16, marks: &[Mark]) -> Vec<u8> {
    let mut pixmap = Pixmap::white(width, height);
    for y in 0..height {
        for x in 0..width {
            let (r, g, b) = if x < width / 3 {
                (235, 205, 190)
            } else if x < width * 2 / 3 {
                (200, 225, 240)
            } else {
                (225, 190 + (y * 50 / height) as u8, 200)
            };
            pixmap.set_rgb(x, y, r, g, b);
        }
    }
    // Полоса средней яркости: у фона тоже должно быть чем разойтись, если
    // масштаб уедет. Яркость выше порога двоичной разметки (128), поэтому
    // полоса остаётся фоном и в маску не попадает.
    for y in height / 4..height / 4 + height / 20 {
        for x in 0..width {
            pixmap.set_rgb(x, y, 170, 150, 110);
        }
    }
    for (index, mark) in marks.iter().enumerate() {
        // Половина меток чёрные, половина тёмно-красные: краска в DjVu
        // цветная, и палитра переднего плана в этом участвует.
        let (r, g, b) = if index % 2 == 0 { (0, 0, 0) } else { (140, 10, 10) };
        for y in mark.y..(mark.y + mark.size).min(height) {
            for x in mark.x..(mark.x + mark.size).min(width) {
                pixmap.set_rgb(x, y, r, g, b);
            }
        }
    }
    PageEncoder::from_pixmap(&pixmap)
        .with_dpi(dpi)
        .encode()
        .expect("закодировать лист с метками")
}

/// Ставит странице поворот в заголовке `INFO`. Коды из спецификации DjVu:
/// 1 — нет поворота, 5 — на четверть по часовой, 2 — на пол-оборота,
/// 6 — на четверть против часовой.
pub fn set_rotation(page: &mut [u8], code: u8) {
    let at = page
        .windows(4)
        .position(|w| w == b"INFO")
        .expect("у страницы есть INFO")
        + 8;
    // Ширина, высота, две версии, dpi, гамма — флаги десятым байтом.
    page[at + 9] = (page[at + 9] & !7) | code;
}

/// Многостраничный DjVu: страницы по порядку, оглавление и сведения.
/// Имена компонентов — `p0001.djvu`, `p0002.djvu`… как у DjVuLibre.
pub fn book(pages: &[Vec<u8>], bookmarks: &[DjVuBookmark], meta: Option<DjVuMetadata>) -> Vec<u8> {
    let mut writer = DjvmStreamWriter::new(Vec::new(), DjvmSpool::Memory).expect("писатель DJVM");
    for (index, page) in pages.iter().enumerate() {
        writer
            .add_component(&format!("p{:04}.djvu", index + 1), 1, page)
            .expect("добавить страницу");
    }
    if !bookmarks.is_empty() {
        let navm = djvu_rs::navm_encode::encode_navm(bookmarks).expect("закодировать оглавление");
        writer.add_document_chunk(*b"NAVM", &navm).expect("добавить оглавление");
    }
    if let Some(meta) = meta {
        let data = djvu_rs::metadata::encode_metadata(&meta);
        writer.add_document_chunk(*b"METa", &data).expect("добавить сведения");
    }
    writer.finish().expect("собрать DJVM")
}

pub fn bookmark(title: &str, url: &str, children: Vec<DjVuBookmark>) -> DjVuBookmark {
    DjVuBookmark {
        title: title.into(),
        url: url.into(),
        children,
    }
}
