//! SVG-иллюстрации: рисуем в растр.
//!
//! В EPUB иллюстрация часто лежит инлайном — тегом `<svg>` прямо в разметке
//! главы. PDF такой картинки не понимает: там картинка — это либо JPEG, либо
//! PNG. Значит, SVG надо нарисовать и положить в документ растром.
//!
//! Рисуем на своём коде (`resvg`), без внешних программ: приложение офлайн,
//! и программа-рисователь на чужой машине не появится.
//!
//! ## Чего мы не делаем
//!
//! Текст внутри SVG не рисуется: вместе с ним пришлось бы тянуть шрифты
//! (`fontdb`), а иллюстрации в книгах — это картинки, а не надписи. Картинка
//! без текста — обычное дело, и книга от этого не теряет.

use std::sync::OnceLock;

/// Ширина растра в пикселях.
///
/// Полоса набора — около 482 пункта, это примерно 640 пикселей при 96 dpi.
/// Рисуем вдвое мельче натуральной ширины: книга идёт в PDF, а не в печать,
/// но запас нужен на масштабирование при просмотре.
const WIDTH: u32 = 1280;

/// Потолок по высоте: вытянутая картинка не должна съесть книгу.
const MAX_HEIGHT: u32 = 4096;

/// Разбор SVG: дерево элементов.
///
/// Опции собираются один раз: дерево читается для каждой иллюстрации, а
/// разбор опций — тоже работа.
fn options() -> &'static resvg::usvg::Options<'static> {
    static OPTIONS: OnceLock<resvg::usvg::Options<'static>> = OnceLock::new();
    OPTIONS.get_or_init(resvg::usvg::Options::default)
}

/// Рисует SVG и отдаёт PNG.
///
/// `None` — разобрать не удалось или рисовать нечего. Битая иллюстрация не
/// должна ронять книгу: без неё книга просто останется без картинки.
pub fn rasterize(markup: &str) -> Option<Vec<u8>> {
    let tree = resvg::usvg::Tree::from_str(markup, options()).ok()?;
    let size = tree.size();
    if !size.width().is_finite() || !size.height().is_finite() {
        return None;
    }
    if size.width() <= 0.0 || size.height() <= 0.0 {
        return None;
    }

    // Масштаб: по ширине, но не выше потолка по высоте и не мельче натурала.
    let scale = (WIDTH as f32 / size.width())
        .min(MAX_HEIGHT as f32 / size.height())
        .min(4.0);
    let width = (size.width() * scale).round().max(1.0) as u32;
    let height = (size.height() * scale).round().max(1.0) as u32;

    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    let transform = resvg::usvg::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    pixmap.encode_png().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Простая иллюстрация рисуется и не пуста.
    #[test]
    fn квадрат_рисуется() {
        let markup = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#336699"/></svg>"##;
        let png = rasterize(markup).expect("SVG должен нарисоваться");
        assert!(png.len() > 100, "PNG подозрительно пуст: {} байт", png.len());
        assert_eq!(&png[1..4], b"PNG", "это должен быть PNG");
    }

    /// Мусор вместо SVG — не ошибка, а отсутствие картинки.
    #[test]
    fn мусор_не_рисуется() {
        assert!(rasterize("не svg вовсе").is_none());
        assert!(rasterize("<svg").is_none());
    }

    /// Иллюстрация с пропорциями не вытягивается в полосу: высота остаётся
    /// пропорциональной ширине.
    #[test]
    fn пропорции_сохраняются() {
        let markup = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10"><rect width="20" height="10" fill="black"/></svg>"#;
        let png = rasterize(markup).expect("SVG должен нарисоваться");
        // Ширина и высота читаются из заголовка PNG: IHDR.
        let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert!(width > height, "широкий рисунок должен остаться широким");
        assert!(
            (width as f64 / height as f64 - 2.0).abs() < 0.1,
            "пропорции должны сохраниться: {width}×{height}"
        );
    }
}
