//! Поиск QR-кодов на странице документа.
//!
//! ## Зачем это нужно
//!
//! Книга, собранная в PDF, может нести QR-коды: ссылку на аудио, на видео,
//! на страницу издателя. В самом PDF это обычные картинки, и человек, который
//! открыл книгу на компьютере, по QR-коду не пойдёт — ему нужен телефон или
//! камера. Поэтому просмотрщик умеет распознавать коды прямо на листе,
//! показывать их рамкой и открывать зашитый адрес по щелчку.
//!
//! ## Где ищется
//!
//! Там, где человек указал: в рамке, которую он растянул на листе
//! ([`region_codes`]). Искать коды на каждой странице при прокрутке было бы
//! дорого — поиск стоит целого рендера листа, — а коды на листе без них
//! подавляющее большинство. Теперь платит только тот, кто ищет.
//!
//! ## Как ищется
//!
//! Область растеризуется движком, переводится в серый и разбирается крейтом
//! `rqrr`: тот ищет опорные точки — углы кодов — и читает то, что между ними.
//! Рамка отдаётся в **долях листа** (0..1): лист на экране может быть любого
//! размера, а координаты в пунктах от размера не зависят.
//!
//! Повёрнутый лист ничего не ломает: PDFium рисует страницу уже развёрнутой,
//! с учётом `/Rotate`, поэтому рамка получается сразу в экранных координатах.
//!
//! ## Мелкий код
//!
//! Код в 20 мм на листе A4 — это около 120 пикселей при 150 dpi, а модулей в
//! нём несколько десятков. Для чтения этого мало. Поэтому область рисуется
//! сначала в обычном разрешении, а если код не нашёлся — ещё раз, в
//! повышенном: один лишний рендер куда дешевле, чем незамеченная ссылка.
//!
//! В области дело ещё проще, чем на целом листе: код в ней занимает куда
//! больше места, и движок читает его с первого раза.
//!
//! ## Почему картинка режется на куски
//!
//! Область ищется не только целиком, но и по кускам. Причина — в том, как
//! движок готовит картинку к поиску: он выравнивает фон окном, ширина
//! которого — восьмая часть ширины картинки. На большой картинке это окно
//! широкое, и мелкий код в нём теряется: на книге «Тактика врача-терапевта»
//! при 150 dpi находились три кода из восьми, при 300 dpi — три (и то другие),
//! а при 600 dpi — все восемь. Тот же код, вырезанный из того же листа, с
//! запасом пустого поля вокруг, читался всегда.
//!
//! Поэтому картинка режется на куски: каждый кусок ищется сам, и находки
//! собираются вместе. Куски берутся в полстраницы, а шаг — в треть: куски
//! перекрываются на трети листа, и код, попавший на границу, целиком
//! оказывается в одном из них.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::info;
use crate::ops::BoxRect;
use crate::pdfium_engine;

/// Найденный код: рамка на листе и то, что в нём зашито.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrHit {
    /// Левый край, доля ширины листа.
    pub x: f32,
    /// Верхний край, доля высоты листа.
    pub y: f32,
    /// Ширина, доля ширины листа.
    pub width: f32,
    /// Высота, доля высоты листа.
    pub height: f32,
    /// Что зашито в код.
    pub value: String,
}

/// Разрешение, на котором область ищется сначала.
pub const REGION_DPI: u32 = 300;

/// Разрешение запасного рендера: для мелких кодов первого не хватает.
pub const REGION_RETRY_DPI: u32 = 600;

/// Находит QR-коды на растре листа.
///
/// Растр приводится к серому: чёрное — ноль, белое — 255.
pub fn detect(image: &image::DynamicImage) -> Vec<QrHit> {
    detect_gray(&image.to_luma8())
}

/// Находит QR-коды на серой картинке.
///
/// Лист ищется и целиком, и по кускам: см. модульную документацию. Находки
/// собираются вместе, повторы отбрасываются.
pub fn detect_gray(gray: &image::GrayImage) -> Vec<QrHit> {
    let (width, height) = (gray.width(), gray.height());
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut hits = detect_one(gray);
    for tile in tiles(gray) {
        for hit in detect_one(&tile.image) {
            hits.push(QrHit {
                x: tile.left + hit.x * tile.width,
                y: tile.top + hit.y * tile.height,
                width: hit.width * tile.width,
                height: hit.height * tile.height,
                value: hit.value,
            });
        }
    }
    merge(hits)
}

/// Коды на одной картинке — без кусков.
///
/// Рамка отдаётся в долях этой картинки.
fn detect_one(gray: &image::GrayImage) -> Vec<QrHit> {
    let (width, height) = (gray.width(), gray.height());
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(
        width as usize,
        height as usize,
        |x, y| gray.get_pixel(x as u32, y as u32).0[0],
    );
    let grids = prepared.detect_grids();
    let mut hits: Vec<QrHit> = Vec::new();
    for grid in grids {
        let Ok((_, value)) = grid.decode() else {
            continue;
        };
        if value.trim().is_empty() {
            continue;
        }
        let bounds = grid.bounds;
        let min_x = bounds.iter().map(|point| point.x).min().unwrap_or(0) as f32;
        let max_x = bounds.iter().map(|point| point.x).max().unwrap_or(0) as f32;
        let min_y = bounds.iter().map(|point| point.y).min().unwrap_or(0) as f32;
        let max_y = bounds.iter().map(|point| point.y).max().unwrap_or(0) as f32;
        hits.push(QrHit {
            x: min_x / width as f32,
            y: min_y / height as f32,
            width: (max_x - min_x) / width as f32,
            height: (max_y - min_y) / height as f32,
            value,
        });
    }
    hits
}

/// Кусок страницы: картинка и её место на листе (в долях листа).
#[derive(Debug)]
struct Tile {
    image: image::GrayImage,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

/// Кус, на который режется страница.
///
/// Кус — половина листа по каждой оси, а шаг — треть: куски перекрываются на
/// трети листа, и код, попавший на границу, целиком оказывается в одном из
/// них. Пустое поле вокруг кода (тихая зона) в кусе тоже остаётся: без неё
/// движок код не читает вовсе.
fn tiles(gray: &image::GrayImage) -> Vec<Tile> {
    let (width, height) = (gray.width(), gray.height());
    let tile_w = (width / 2).max(1);
    let tile_h = (height / 2).max(1);
    let step_x = (width / 3).max(1);
    let step_y = (height / 3).max(1);
    let mut out: Vec<Tile> = Vec::new();
    let mut top = 0u32;
    while top < height {
        let mut left = 0u32;
        while left < width {
            let right = (left + tile_w).min(width);
            let bottom = (top + tile_h).min(height);
            if right > left && bottom > top {
                let image = image::imageops::crop_imm(gray, left, top, right - left, bottom - top)
                    .to_image();
                out.push(Tile {
                    image,
                    left: left as f32 / width as f32,
                    top: top as f32 / height as f32,
                    width: (right - left) as f32 / width as f32,
                    height: (bottom - top) as f32 / height as f32,
                });
            }
            left += step_x;
        }
        top += step_y;
    }
    out
}

/// Сливает повторы: один и тот же код находится и на всей странице, и в куске.
fn merge(hits: Vec<QrHit>) -> Vec<QrHit> {
    let mut out: Vec<QrHit> = Vec::new();
    for hit in hits {
        match out.iter().position(|other| same_code(other, &hit)) {
            // Пустых значений в находках не бывает: коды, которые не
            // прочитались, отбрасываются при поиске. Поэтому из двух находок
            // одного кода оставляем первую — обе с содержимым, и различаться
            // они могут только рамкой.
            Some(_) => {}
            None => out.push(hit),
        }
    }
    out
}

/// Один и тот же код? Совпадение по рамке: больше половины меньшей.
fn same_code(a: &QrHit, b: &QrHit) -> bool {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    if right <= left || bottom <= top {
        return false;
    }
    let intersection = (right - left) * (bottom - top);
    let smaller = (a.width * a.height).min(b.width * b.height);
    smaller > 0.0 && intersection / smaller > 0.5
}

/// Ищет QR-коды в области листа.
///
/// `region` — прямоугольник в пунктах от левого верхнего угла **видимой**
/// страницы: тех же координатах, в которых нарисован прямоугольник на листе.
/// Рамки найденных кодов возвращаются в долях листа, как и раньше: лист на
/// экране может быть любого размера, а координаты в пунктах от размера не
/// зависят.
///
/// Сначала область рисуется в обычном разрешении; если код не нашёлся — ещё
/// раз, в повышенном. Второй рендер нужен только для мелких кодов, а на
/// области без кодов он не делается вовсе.
pub fn region_codes(
    path: &Path,
    password: Option<&str>,
    page_number: u32,
    region: BoxRect,
) -> AppResult<Vec<QrHit>> {
    let (page_width, page_height) = {
        // Документ открываем здесь и сразу отпускаем: ниже область рисуется
        // движком отдельно, а два живых дескриптора одного файла — верный
        // способ получить невнятную ошибку движка на ровном месте.
        let doc = pdfium_engine::open(path, password)?;
        let total = doc.pages().len() as u32;
        if page_number == 0 || page_number > total {
            return Err(AppError::msg(format!(
                "Страница {page_number} отсутствует (всего {total})"
            )));
        }
        let page = doc.pages().get((page_number - 1) as i32)?;
        // Размер берём у развёрнутой страницы: с `/Rotate` ширина и высота
        // меняются местами, и рамка на экране именно такая.
        (page.width().value, page.height().value)
    };

    // Область подрезаем по листу: рамку тянут мышью, и вылезти за край она
    // может запросто — особенно снизу, где страница кончается раньше жеста.
    let left = region.x.max(0.0).min(page_width);
    let top = region.y.max(0.0).min(page_height);
    let right = (region.x + region.width).max(0.0).min(page_width);
    let bottom = (region.y + region.height).max(0.0).min(page_height);
    let area = BoxRect {
        x: left,
        y: top,
        width: (right - left).max(1.0),
        height: (bottom - top).max(1.0),
    };

    let (hits, area_width, area_height) =
        codes_in_area(path, password, page_number, area, REGION_DPI)?;
    let hits = if hits.is_empty() {
        codes_in_area(path, password, page_number, area, REGION_RETRY_DPI)?.0
    } else {
        hits
    };

    // Находки пришли в долях области — переносим их в доли листа.
    Ok(hits
        .into_iter()
        .map(|hit| into_page(hit, &area, area_width, area_height, page_width, page_height))
        .collect())
}

/// Находка из области — в долях листа.
///
/// Смещение области и её размер задают, где находка оказалась на листе, а
/// размер листа — в каких долях это выражается.
fn into_page(
    hit: QrHit,
    area: &BoxRect,
    area_width: f32,
    area_height: f32,
    page_width: f32,
    page_height: f32,
) -> QrHit {
    QrHit {
        x: (area.x + hit.x * area_width) / page_width,
        y: (area.y + hit.y * area_height) / page_height,
        width: hit.width * area_width / page_width,
        height: hit.height * area_height / page_height,
        value: hit.value,
    }
}

/// Коды внутри области: рамки в долях области и её размер в пунктах.
///
/// Размер берём по нарисованной картинке: движок подрезает область по листу,
/// и пункты считать надо по тому, что он нарисовал, а не по заказанному.
fn codes_in_area(
    path: &Path,
    password: Option<&str>,
    page_number: u32,
    area: BoxRect,
    dpi: u32,
) -> AppResult<(Vec<QrHit>, f32, f32)> {
    let (image, dpi) = info::render_page_region(path, password, page_number, area, Some(dpi))?;
    let width = image.width() as f32 * 72.0 / dpi as f32;
    let height = image.height() as f32 * 72.0 / dpi as f32;
    Ok((detect(&image), width, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::book::qr;

    /// Картинка с QR-кодом: тот же код, что рисует книга, — модулями.
    fn qr_image(text: &str, scale: usize, quiet: usize) -> image::DynamicImage {
        let matrix = qr::matrix(text).expect("код строится");
        let side = ((matrix.width + quiet * 2) * scale) as u32;
        let mut gray = image::GrayImage::from_pixel(side, side, image::Luma([255u8]));
        for row in 0..matrix.width {
            for column in 0..matrix.width {
                if !matrix.at(column, row) {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = ((column + quiet) * scale + dx) as u32;
                        let y = ((row + quiet) * scale + dy) as u32;
                        gray.put_pixel(x, y, image::Luma([0u8]));
                    }
                }
            }
        }
        image::DynamicImage::ImageLuma8(gray)
    }

    #[test]
    fn код_находится_и_читается() {
        let image = qr_image("https://example.org/track.mp3", 6, 4);
        let hits = detect(&image);
        assert_eq!(hits.len(), 1, "код должен найтись: {hits:?}");
        assert_eq!(hits[0].value, "https://example.org/track.mp3");
        // Рамка — в долях листа, то есть от нуля до единицы.
        assert!(hits[0].x >= 0.0 && hits[0].x < 1.0, "{hits:?}");
        assert!(hits[0].width > 0.0 && hits[0].width <= 1.0, "{hits:?}");
        assert!(hits[0].height > 0.0 && hits[0].height <= 1.0, "{hits:?}");
    }

    #[test]
    fn пустая_страница_без_кодов_даёт_пустой_список() {
        let image = image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
            200,
            200,
            image::Luma([255u8]),
        ));
        assert!(detect(&image).is_empty());
    }

    /// Мелкий код на большом листе.
    ///
    /// Так выглядит код в книге: 20 мм на листе A4 — при 150 dpi это около
    /// ста пикселей. Раньше он терялся: движок выравнивает фон окном в
    /// восьмую часть ширины картинки, и на большом листе мелкий код в этом
    /// окне не читается. В своём куске — читается, поэтому лист ищется по
    /// кускам.
    #[test]
    fn мелкий_код_на_большом_листе_находится() {
        let text = "https://example.org/meditsina";
        let matrix = qr::matrix(text).expect("код строится");
        let quiet = 4usize;
        let scale = 3usize;
        // Лист — как страница книги.
        let mut gray = image::GrayImage::from_pixel(1240, 1956, image::Luma([255u8]));
        // Код — в левом верхнем углу.
        for row in 0..matrix.width {
            for column in 0..matrix.width {
                if !matrix.at(column, row) {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = ((column + quiet) * scale + dx) as u32;
                        let y = ((row + quiet) * scale + dy) as u32;
                        gray.put_pixel(x, y, image::Luma([0u8]));
                    }
                }
            }
        }
        let hits = detect_gray(&gray);
        assert_eq!(hits.len(), 1, "мелкий код должен находиться: {hits:?}");
        assert_eq!(hits[0].value, text);
        // Рамка — в долях листа: код у левого края, в верхней трети.
        assert!(hits[0].x < 0.2, "{hits:?}");
        assert!(hits[0].y < 0.2, "{hits:?}");
    }

    /// Куски покрывают лист целиком и перекрываются.
    ///
    /// Перекрытие нужно, чтобы код, попавший на границу, целиком оказался в
    /// одном из кусков: без запаса пустого поля вокруг кода движок его не
    /// читает.
    #[test]
    fn куски_покрывают_лист_и_перекрываются() {
        let gray = image::GrayImage::from_pixel(1200, 1800, image::Luma([255u8]));
        let pieces = tiles(&gray);
        assert!(!pieces.is_empty(), "куски должны быть");
        for piece in &pieces {
            assert!(piece.left >= 0.0 && piece.left + piece.width <= 1.001, "{piece:?}");
            assert!(piece.top >= 0.0 && piece.top + piece.height <= 1.001, "{piece:?}");
        }
        // Каждая точка листа попадает хотя бы в один кус.
        for probe in [
            (0.0f32, 0.0f32),
            (0.5, 0.5),
            (0.99, 0.99),
            (0.33, 0.67),
            (0.67, 0.33),
        ] {
            assert!(
                pieces.iter().any(|piece| {
                    probe.0 >= piece.left
                        && probe.0 <= piece.left + piece.width
                        && probe.1 >= piece.top
                        && probe.1 <= piece.top + piece.height
                }),
                "точка {probe:?} не попала ни в один кус"
            );
        }
        // А перекрытие есть: кусков больше, чем три на ось.
        assert!(pieces.len() >= 9, "кусков должно быть не меньше девяти: {}", pieces.len());
    }

    /// Один и тот же код не должен попасть в список дважды.
    ///
    /// Код находится и на листе целиком, и в куске, где он попался.
    #[test]
    fn повтор_одного_кода_не_двоится() {
        let text = "https://example.org/meditsina";
        let matrix = qr::matrix(text).expect("код строится");
        let quiet = 4usize;
        let scale = 6usize;
        let mut gray = image::GrayImage::from_pixel(1240, 1956, image::Luma([255u8]));
        for row in 0..matrix.width {
            for column in 0..matrix.width {
                if !matrix.at(column, row) {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = ((column + quiet) * scale + dx) as u32;
                        let y = ((row + quiet) * scale + dy) as u32;
                        gray.put_pixel(x, y, image::Luma([0u8]));
                    }
                }
            }
        }
        let hits = detect_gray(&gray);
        assert_eq!(hits.len(), 1, "код должен быть один: {hits:?}");
        assert_eq!(hits[0].value, text);
    }

    /// Находка из области переносится в доли листа.
    ///
    /// Код нашли в области — а показать его надо на листе, и рамка должна
    /// лечь туда же, где код стоит на самом деле: сдвиг области и её размер
    /// не должны потеряться.
    #[test]
    fn находка_из_области_переносится_в_доли_листа() {
        let area = BoxRect {
            x: 100.0,
            y: 200.0,
            width: 200.0,
            height: 400.0,
        };
        // Код занимает четверть области по ширине и половину по высоте.
        let hit = QrHit {
            x: 0.25,
            y: 0.5,
            width: 0.25,
            height: 0.5,
            value: "https://example.org".to_string(),
        };
        let moved = into_page(hit, &area, area.width, area.height, 600.0, 800.0);
        // Слева — 100 + 0.25·200 = 150 пунктов, то есть четверть листа.
        assert!((moved.x - 0.25).abs() < 1e-6, "{moved:?}");
        // Сверху — 200 + 0.5·400 = 400 пунктов, то есть половина листа.
        assert!((moved.y - 0.5).abs() < 1e-6, "{moved:?}");
        // Ширина кода — 50 пунктов из 600, высота — 200 из 800.
        assert!((moved.width - 50.0 / 600.0).abs() < 1e-6, "{moved:?}");
        assert!((moved.height - 200.0 / 800.0).abs() < 1e-6, "{moved:?}");
        assert_eq!(moved.value, "https://example.org");
    }

    /// Область — часть листа: код в ней остаётся в пределах листа.
    #[test]
    fn находка_из_области_не_выходит_за_лист() {
        let area = BoxRect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 300.0,
        };
        let hit = QrHit {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            value: "https://example.org".to_string(),
        };
        let moved = into_page(hit, &area, area.width, area.height, 600.0, 900.0);
        assert!(moved.x >= 0.0 && moved.x + moved.width <= 1.001, "{moved:?}");
        assert!(moved.y >= 0.0 && moved.y + moved.height <= 1.001, "{moved:?}");
    }

    /// Настоящий лист с настоящим кодом: ищем его областью.
    ///
    /// Путь целиком: книга с карточкой ссылки → PDF → область на листе →
    /// распознанный код. И заодно главное свойство области: код вне её
    /// границ не находится — иначе рамка на листе ничего не значила бы.
    #[test]
    fn код_находится_в_области_и_только_в_ней() {
        if !crate::pdfium_engine::is_available() {
            eprintln!("PDFium недоступен — проверка пропущена");
            return;
        }
        use crate::book::model::{Block, Book, Chapter, MediaKind};

        let url = "https://example.org/photo-1.jpg";
        let mut book = Book::default();
        book.chapters.push(Chapter {
            title: Some("Глава".to_string()),
            blocks: vec![Block::Media {
                kind: MediaKind::Link,
                url: Some(url.to_string()),
                name: None,
                title: None,
            }],
        });
        let out = std::env::temp_dir().join("marinpdf-qr-region-test.pdf");
        crate::book::render::book_to_pdf(&book, &out, &crate::book::render::BookLayout::default(), None)
            .expect("собрать PDF");
        // Размер листа берём у документа: рамка в пунктах, а лист может быть
        // любого формата.
        let (width, height) = {
            let doc = pdfium_engine::open(&out, None).expect("открыть PDF");
            let page = doc.pages().get(0).expect("страница");
            (page.width().value, page.height().value)
        };

        let whole = BoxRect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        };
        let hits = region_codes(&out, None, 1, whole).expect("искать код на листе");
        assert_eq!(hits.len(), 1, "на листе должен быть ровно один код: {hits:?}");
        assert_eq!(hits[0].value, url);
        // Рамка кода — в долях листа, то есть от нуля до единицы.
        assert!(hits[0].x >= 0.0 && hits[0].x < 1.0, "{hits:?}");
        assert!(hits[0].width > 0.0 && hits[0].width <= 1.0, "{hits:?}");

        // Та же находка из угла: рамка задаёт область, а код на листе лежит
        // там же — значит доли должны совпасть до мелочи.
        let corner = BoxRect {
            x: 0.0,
            y: 0.0,
            width: width * 0.25,
            height: height * 0.25,
        };
        let in_corner = region_codes(&out, None, 1, corner).expect("искать код в углу");
        assert_eq!(in_corner.len(), 1, "код должен лежать в углу: {in_corner:?}");
        assert!((in_corner[0].x - hits[0].x).abs() < 1e-3, "{in_corner:?} и {hits:?}");
        assert!((in_corner[0].y - hits[0].y).abs() < 1e-3, "{in_corner:?} и {hits:?}");
        assert!(
            (in_corner[0].width - hits[0].width).abs() < 1e-3,
            "{in_corner:?} и {hits:?}"
        );

        // А в квадранте напротив кода его нет: рамка ограничивает поиск.
        let center_x = hits[0].x + hits[0].width / 2.0;
        let center_y = hits[0].y + hits[0].height / 2.0;
        let (qx, qy) = if center_x < 0.5 && center_y < 0.5 {
            (0.6, 0.6)
        } else {
            (0.05, 0.05)
        };
        let opposite = BoxRect {
            x: width * qx,
            y: height * qy,
            width: width * 0.35,
            height: height * 0.35,
        };
        let outside = region_codes(&out, None, 1, opposite).expect("искать код напротив");
        assert!(
            outside.is_empty(),
            "в квадранте напротив кода кода быть не должно: {outside:?}"
        );

        let _ = std::fs::remove_file(&out);
    }
}
