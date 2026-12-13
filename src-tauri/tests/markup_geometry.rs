//! Фигура в файле занимает ровно то место, которое нарисовали.
//!
//! Экран и файл показывают одну и ту же фигуру, и разойтись им нельзя:
//! человек рисует прямоугольник, потом смотрит на страницу, перерисованную
//! по записанному файлу, и должен увидеть ту же фигуру — того же размера и
//! с тем же краем. Раньше экранная рамка расходилась с ядром: рамка в CSS
//! рисуется снаружи содержимого, и фигура на экране выходила на толщину
//! линии шире, чем в файле, — а после перерисовки страницы ещё и уменьшалась
//! на глаз.
//!
//! ## Что считается эталоном
//!
//! Ядро рисует фигуру оператором `S`: обводка идёт по центру пути, и
//! половина её толщины уходит наружу, половина — внутрь. Заливка кладётся на
//! сам прямоугольник, и обводка перекрывает её по краю. Значит:
//!
//! * нарисованный прямоугольник занимает в файле ровно свои границы плюс
//!   половина толщины линии наружу;
//! * заливка видна там же, где прямоугольник, но на толщину линии уже.
//!
//! Экран рисует то же самое: путь по прямоугольнику, обводка по центру
//! пути (`MarkupShapes` в `PageView.tsx` — SVG с `stroke-width`, ровно
//! как оператор `S`).
//!
//! Проверка идёт по пикселям готовой страницы: её считает PDFium, то есть
//! ровно тот движок, которым смотрит файл человек.
//!
//! Запуск:
//! 'cargo test --manifest-path src-tauri\Cargo.toml --test markup_geometry'

use std::path::{Path, PathBuf};

use marinpdf_lib::ops::{annotate, info};
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::{pdfium_engine, util};

/// Отдельная временная папка на каждый сценарий: тесты идут параллельно и не
/// должны наступать друг другу на файлы.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Sandbox {
        let dir = std::env::temp_dir()
            .join("marinpdf-tests")
            .join(format!("{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        Sandbox { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn source(path: &Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

/// Ширина и высота листа A4 в пунктах.
const PAGE_WIDTH: f32 = 612.0;
const PAGE_HEIGHT: f32 = 792.0;

/// Пустой лист: на нём хорошо видно, что нарисовано.
fn blank_pdf(sandbox: &Sandbox) -> PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let path = sandbox.path("blank.pdf");
    doc.save(&path).expect("сохранить пустой лист");
    path
}

/// Границы области в пикселях картинки: левый верхний и правый нижний углы.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

/// Пиксели, отличные от белого, — то есть всё, что нарисовано.
fn painted_bounds(image: &image::DynamicImage) -> Option<Bounds> {
    let rgb = image.to_rgb8();
    let mut left = i32::MAX;
    let mut top = i32::MAX;
    let mut right = i32::MIN;
    let mut bottom = i32::MIN;
    for (x, y, pixel) in rgb.enumerate_pixels() {
        // Край фигуры сглажен, и самый крайний пиксель еле заметен: порог
        // отсекает шум, но не полосу края.
        if pixel.0[0] >= 250 && pixel.0[1] >= 250 && pixel.0[2] >= 250 {
            continue;
        }
        left = left.min(x as i32);
        top = top.min(y as i32);
        right = right.max(x as i32);
        bottom = bottom.max(y as i32);
    }
    if right < left {
        return None;
    }
    Some(Bounds {
        left: left as f32,
        top: top as f32,
        right: right as f32,
        bottom: bottom as f32,
    })
}

/// Пиксели заданного цвета — заливка фигуры.
fn color_bounds(image: &image::DynamicImage, color: [u8; 3]) -> Option<Bounds> {
    let rgb = image.to_rgb8();
    let mut left = i32::MAX;
    let mut top = i32::MAX;
    let mut right = i32::MIN;
    let mut bottom = i32::MIN;
    for (x, y, pixel) in rgb.enumerate_pixels() {
        let near = (pixel.0[0] as i32 - color[0] as i32).abs() < 24
            && (pixel.0[1] as i32 - color[1] as i32).abs() < 24
            && (pixel.0[2] as i32 - color[2] as i32).abs() < 24;
        if !near {
            continue;
        }
        left = left.min(x as i32);
        top = top.min(y as i32);
        right = right.max(x as i32);
        bottom = bottom.max(y as i32);
    }
    if right < left {
        return None;
    }
    Some(Bounds {
        left: left as f32,
        top: top as f32,
        right: right as f32,
        bottom: bottom as f32,
    })
}

/// Пиксель по координатам: белый — значит, тут ничего не нарисовано.
fn is_white(image: &image::DynamicImage, x: i32, y: i32) -> bool {
    let rgb = image.to_rgb8();
    let pixel = rgb.get_pixel(x.max(0) as u32, y.max(0) as u32).0;
    pixel[0] >= 250 && pixel[1] >= 250 && pixel[2] >= 250
}

/// Прямоугольник фигуры в экранных координатах: от левого верхнего угла.
fn rect() -> annotate::MarkupRect {
    annotate::MarkupRect {
        left: 100.0,
        top: 200.0,
        width: 200.0,
        height: 100.0,
    }
}

/// Толщина линии фигуры, в пунктах.
const LINE_WIDTH: f32 = 4.0;

/// Цвет контура: тёмно-синий.
const STROKE: &str = "#1c3866";
/// Цвет заливки: красный. От контура отличается, иначе границу заливки не
/// разглядеть.
const FILL: &str = "#e11d48";

fn shape(kind: annotate::MarkupKind, area: annotate::MarkupRect) -> annotate::MarkupItem {
    annotate::MarkupItem {
        kind,
        page: 1,
        id: None,
        rects: vec![area],
        strokes: Vec::new(),
        color: STROKE.into(),
        width: LINE_WIDTH,
        text: None,
        font_size: None,
        text_color: None,
        font_family: None,
        align: None,
        line_height: None,
        fill: Some(FILL.into()),
    }
}

/// Фигура в файле стоит там же, где её нарисовали.
///
/// Прямоугольник занимает ровно свои границы плюс половина толщины линии
/// наружу, а заливка видна на тех же границах минус толщина линии. Если
/// ядро сдвинет фигуру или растянет её, тест это поймает — а экран
/// (`MarkupShapes`) рисует ровно по этим правилам.
#[test]
fn a_figure_in_the_file_keeps_its_place() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("markup-geometry");
    let pdf = blank_pdf(&sandbox);
    let output = sandbox.path("marked.pdf");
    let area = rect();

    annotate::apply(
        &source(&pdf),
        &[shape(annotate::MarkupKind::Rect, area)],
        &output,
    )
    .expect("записать фигуру");

    // Считаем страницу тем же движком, которым её показывает просмотрщик.
    let image = info::render_page(&output, None, 1, 96).expect("растеризовать страницу");
    // Масштаб берём из самой картинки: движок вправе порезать разрешение под
    // бюджет пикселей, и тогда пункт на экране стоит не ровно столько.
    let scale = image.width() as f32 / PAGE_WIDTH;

    let left = area.left * scale;
    let top = area.top * scale;
    let right = (area.left + area.width) * scale;
    let bottom = (area.top + area.height) * scale;
    let half = LINE_WIDTH / 2.0 * scale;

    let painted = painted_bounds(&image).expect("фигура нарисована");
    assert!(
        (painted.left - (left - half)).abs() <= 1.5,
        "левый край фигуры {} px, а ждём {}: {:?}",
        painted.left,
        left - half,
        painted
    );
    assert!(
        (painted.top - (top - half)).abs() <= 1.5,
        "верхний край фигуры {} px, а ждём {}: {:?}",
        painted.top,
        top - half,
        painted
    );
    assert!(
        (painted.right - (right + half)).abs() <= 1.5,
        "правый край фигуры {} px, а ждём {}: {:?}",
        painted.right,
        right + half,
        painted
    );
    assert!(
        (painted.bottom - (bottom + half)).abs() <= 1.5,
        "нижний край фигуры {} px, а ждём {}: {:?}",
        painted.bottom,
        bottom + half,
        painted
    );

    // Заливка лежит на прямоугольнике, но обводка закрывает её по краю на
    // толщину линии.
    let fill = color_bounds(&image, [225, 29, 72]).expect("заливка нарисована");
    assert!(
        (fill.left - (left + half)).abs() <= 2.0,
        "левая граница заливки {} px, а ждём {}: {:?}",
        fill.left,
        left + half,
        fill
    );
    assert!(
        (fill.top - (top + half)).abs() <= 2.0,
        "верхняя граница заливки {} px, а ждём {}: {:?}",
        fill.top,
        top + half,
        fill
    );
    assert!(
        (fill.right - (right - half)).abs() <= 2.0,
        "правая граница заливки {} px, а ждём {}: {:?}",
        fill.right,
        right - half,
        fill
    );
    assert!(
        (fill.bottom - (bottom - half)).abs() <= 2.0,
        "нижняя граница заливки {} px, а ждём {}: {:?}",
        fill.bottom,
        bottom - half,
        fill
    );
}

/// Круг вписан в прямоугольник, а не заливает его целиком.
///
/// Эллипс в ядре — это четыре кривые Безье, вписанные в прямоугольник, и
/// углы прямоугольника остаются пустыми. Экран рисует то же самое
/// (`<ellipse>` с теми же полуосями), поэтому углы должны быть чистыми и
/// на экране, и в файле.
#[test]
fn an_ellipse_in_the_file_is_inscribed_in_its_rect() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("markup-ellipse");
    let pdf = blank_pdf(&sandbox);
    let output = sandbox.path("marked.pdf");
    let area = rect();

    annotate::apply(
        &source(&pdf),
        &[shape(annotate::MarkupKind::Ellipse, area)],
        &output,
    )
    .expect("записать круг");

    let image = info::render_page(&output, None, 1, 96).expect("растеризовать страницу");
    let scale = image.width() as f32 / PAGE_WIDTH;

    let left = area.left * scale;
    let top = area.top * scale;
    let right = (area.left + area.width) * scale;
    let bottom = (area.top + area.height) * scale;
    let half = LINE_WIDTH / 2.0 * scale;

    // По осям круг доходит до краёв прямоугольника, и обводка выходит за них
    // на половину толщины.
    let painted = painted_bounds(&image).expect("круг нарисован");
    assert!(
        (painted.left - (left - half)).abs() <= 1.5,
        "левый край круга {} px, а ждём {}: {:?}",
        painted.left,
        left - half,
        painted
    );
    assert!(
        (painted.right - (right + half)).abs() <= 1.5,
        "правый край круга {} px, а ждём {}: {:?}",
        painted.right,
        right + half,
        painted
    );
    assert!(
        (painted.top - (top - half)).abs() <= 1.5,
        "верхний край круга {} px, а ждём {}: {:?}",
        painted.top,
        top - half,
        painted
    );
    assert!(
        (painted.bottom - (bottom + half)).abs() <= 1.5,
        "нижний край круга {} px, а ждём {}: {:?}",
        painted.bottom,
        bottom + half,
        painted
    );

    // Углы прямоугольника остаются пустыми: круг вписан в него, а не залит.
    let inset = 6.0;
    for (x, y) in [
        (left + inset, top + inset),
        (right - inset, top + inset),
        (left + inset, bottom - inset),
        (right - inset, bottom - inset),
    ] {
        assert!(
            is_white(&image, x as i32, y as i32),
            "угол ({x}, {y}) залит, а круг вписан в прямоугольник"
        );
    }
}
