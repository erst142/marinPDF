//! Сквозные сценарии редактора: каждый доводится до файла на диске, и
//! результат перечитывается **другим движком** — PDFium, а не `lopdf`, которым
//! он записан. Отдельный файл, а не `pipeline.rs`: сценарии редактора живут
//! своей жизнью и не должны мешать соседям.

use std::path::{Path, PathBuf};

use marinpdf_lib::editor::{self, annot, content, flow, image as editor_image, layout::TextAlign, lines, review, text, ViewRect};
use marinpdf_lib::ops::{convert_to, info, layout, organize, SourceRef};
use marinpdf_lib::{pdfdoc, pdfium_engine, util};
use pdfium_render::prelude::*;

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

fn save_jpeg(path: &Path, width: u32, height: u32, colour: [u8; 3]) {
    image::RgbImage::from_pixel(width, height, image::Rgb(colour))
        .save_with_format(path, image::ImageFormat::Jpeg)
        .expect("сохранить JPEG");
}

/// Документ из одной картинки — одна картинка на странице.
fn image_pdf(sandbox: &Sandbox, width: u32, height: u32, colour: [u8; 3]) -> PathBuf {
    let picture = sandbox.path("source.png");
    image::RgbImage::from_pixel(width, height, image::Rgb(colour))
        .save(&picture)
        .expect("сохранить PNG");
    let output = sandbox.path("images.pdf");
    convert_to::images_to_pdf(&[util::path_str(&picture)], &Default::default(), &output)
        .expect("собрать PDF из картинки");
    output
}

fn text_pdf(sandbox: &Sandbox, text: &str) -> PathBuf {
    let output = sandbox.path("text.pdf");
    convert_to::text_to_pdf(text, &Default::default(), &output).expect("собрать текстовый PDF");
    output
}

/// Цвет пикселя страницы в точке интерфейса (пункты, начало сверху слева).
fn pixel_at(page: &image::RgbImage, dpi: u32, x: f32, y: f32) -> [u8; 3] {
    let scale = dpi as f32 / 72.0;
    let px = ((x * scale) as u32).min(page.width() - 1);
    let py = ((y * scale) as u32).min(page.height() - 1);
    page.get_pixel(px, py).0
}

fn is_red(p: [u8; 3]) -> bool {
    p[0] > 200 && p[1] < 70 && p[2] < 70
}

fn page_text(path: &Path, page: u16) -> String {
    let document = pdfium_engine::open(path, None).expect("PDFium открывает результат");
    let text = document
        .pages()
        .get(page as i32)
        .expect("страница")
        .text()
        .expect("текстовый слой")
        .chars()
        .iter()
        .filter_map(|c| c.unicode_char())
        .collect::<String>();
    text
}

// ---------------------------------------------------------------------------
// Фикстура: всё неудобное сразу
// ---------------------------------------------------------------------------

/// `tests/editor_fixture/awkward.pdf` собран вручную, со своими смещениями в
/// xref, — так в нём есть то, чего наши генераторы не пишут:
///
/// * две страницы 300 × 300 с **одним и тем же** `/Contents 6 0 R`, и это
///   ссылка на массив из двух потоков (Flate и несжатый);
/// * ресурсы, унаследованные от `/Pages`: `/Im1` — синий квадрат 2 × 2,
///   нарисован на обеих страницах в рамке (20, 180)–(120, 280);
/// * встроенная картинка `BI /W 2 /H 1 /CS /G ID <00 FF> EI` в рамке
///   (180, 180)–(280, 280): левая половина чёрная, правая белая. Сокращение
///   `/CS /G` разборщик `lopdf` не знает.
fn awkward(sandbox: &Sandbox) -> PathBuf {
    let path = sandbox.path("awkward.pdf");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/editor_fixture/awkward.pdf"),
        &path,
    )
    .expect("скопировать фикстуру");
    path
}

#[test]
fn the_awkward_fixture_survives_every_editor_operation() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-awkward");
    let pdf = awkward(&sandbox);

    // Поток: два потока через ссылку на массив, встроенная картинка — как есть.
    let page = content::read(&source(&pdf), 1).expect("прочитать поток");
    assert_eq!(page.streams, 2);
    assert_eq!(page.filters, ["FlateDecode"]);
    assert!(page.text.contains("/Im1 Do") && page.text.contains("ID \u{0}\u{ff} EI"), "{:?}", page.text);

    // Картинка: только на первой странице, соседняя видит прежнюю.
    let images = editor_image::list(&source(&pdf), 1).expect("список картинок");
    assert_eq!(images.len(), 1);
    assert_eq!(images[0].pages_using, 2);
    let place = images[0].placements[0];
    assert_eq!((place.left, place.top, place.width, place.height), (20.0, 20.0, 100.0, 100.0));

    let red = sandbox.path("red.jpg");
    save_jpeg(&red, 50, 50, [255, 0, 0]);
    let replaced = sandbox.path("replaced.pdf");
    let request = editor_image::ImageReplacement {
        page: 1,
        name: "Im1".into(),
        image_path: util::path_str(&red),
        fit: editor_image::ImageFit::Contain,
        scope: editor_image::ReplaceScope::Page,
    };
    let report = editor_image::replace(&source(&pdf), &request, &replaced).expect("замена");
    assert_eq!(report.untouched_pages, 1);

    // Поток первой страницы — тот же, что был: общий массив не тронут.
    let edited = sandbox.path("edited.pdf");
    content::write(&source(&replaced), 1, &page.text, &edited).expect("записать поток");

    let dpi = 72;
    let first = info::render_page(&edited, None, 1, dpi).expect("отрисовка").to_rgb8();
    let second = info::render_page(&edited, None, 2, dpi).expect("отрисовка").to_rgb8();
    assert!(is_red(pixel_at(&first, dpi, 70.0, 70.0)), "первая страница: {:?}", pixel_at(&first, dpi, 70.0, 70.0));
    let neighbour = pixel_at(&second, dpi, 70.0, 70.0);
    assert!(neighbour[2] > 200 && neighbour[0] < 60, "вторая страница обязана остаться синей: {neighbour:?}");
    for page in [&first, &second] {
        let black = pixel_at(page, dpi, 205.0, 70.0);
        let white = pixel_at(page, dpi, 255.0, 70.0);
        assert!(black.iter().all(|c| *c < 60), "встроенная картинка пропала: {black:?}");
        assert!(white.iter().all(|c| *c > 200), "встроенная картинка пропала: {white:?}");
    }
}

// ---------------------------------------------------------------------------
// Фаза 1: замена картинки
// ---------------------------------------------------------------------------

#[test]
fn a_replaced_image_is_what_pdfium_draws() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-image");
    let pdf = image_pdf(&sandbox, 400, 600, [0, 0, 255]);

    let images = editor_image::list(&source(&pdf), 1).expect("список картинок");
    assert_eq!(images.len(), 1, "{images:?}");
    let place = images[0].placements[0];
    assert!(place.width > 100.0 && place.height > 100.0, "место картинки: {place:?}");

    // Те же пропорции — картинка встаёт как есть.
    let red = sandbox.path("red.jpg");
    save_jpeg(&red, 200, 300, [255, 0, 0]);
    let output = sandbox.path("replaced.pdf");
    let request = editor_image::ImageReplacement {
        page: 1,
        name: images[0].name.clone(),
        image_path: util::path_str(&red),
        fit: editor_image::ImageFit::Contain,
        scope: editor_image::ReplaceScope::Page,
    };
    let report = editor_image::replace(&source(&pdf), &request, &output).expect("замена");
    assert!(!report.framed);
    assert_eq!(report.filter.as_deref(), Some("DCTDecode"), "JPEG обязан лечь насквозь");

    let dpi = 36;
    let page = info::render_page(&output, None, 1, dpi).expect("отрисовка").to_rgb8();
    let centre = pixel_at(&page, dpi, place.left + place.width / 2.0, place.top + place.height / 2.0);
    assert!(is_red(centre), "в центре рамки {centre:?}, а не красный");
}

/// Квадрат в высокую рамку «целиком»: сверху и снизу поля, в центре картинка.
#[test]
fn a_square_image_in_a_tall_frame_keeps_its_shape() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-image-fit");
    let pdf = image_pdf(&sandbox, 400, 800, [0, 0, 255]);
    let images = editor_image::list(&source(&pdf), 1).expect("список картинок");
    let place = images[0].placements[0];

    let red = sandbox.path("square.jpg");
    save_jpeg(&red, 100, 100, [255, 0, 0]);
    let output = sandbox.path("framed.pdf");
    let request = editor_image::ImageReplacement {
        page: 1,
        name: images[0].name.clone(),
        image_path: util::path_str(&red),
        fit: editor_image::ImageFit::Contain,
        scope: editor_image::ReplaceScope::Page,
    };
    let report = editor_image::replace(&source(&pdf), &request, &output).expect("замена");
    assert!(report.framed, "пропорции разные — нужна рамка");

    let dpi = 36;
    let page = info::render_page(&output, None, 1, dpi).expect("отрисовка").to_rgb8();
    let x = place.left + place.width / 2.0;
    let centre = pixel_at(&page, dpi, x, place.top + place.height / 2.0);
    let near_top = pixel_at(&page, dpi, x, place.top + place.height * 0.1);
    assert!(is_red(centre), "центр {centre:?}");
    assert!(!is_red(near_top), "картинку растянуло до верха рамки: {near_top:?}");
}

// ---------------------------------------------------------------------------
// Фаза 2: аннотации
// ---------------------------------------------------------------------------

#[test]
fn annotations_are_real_annotations_and_are_drawn() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-annot");
    let pdf = text_pdf(&sandbox, "Исходный текст страницы.");
    let text_rect = ViewRect { left: 72.0, top: 300.0, width: 220.0, height: 60.0 };
    let square_rect = ViewRect { left: 320.0, top: 300.0, width: 100.0, height: 60.0 };
    let set: annot::AnnotationSet = serde_json::from_value(serde_json::json!({
        "textBoxes": [{
            "page": 1, "rect": text_rect, "text": "Заметка на полях: ЖЁСТКО",
            "fontSize": 14, "background": "#ffff00",
        }],
        "rectangles": [{
            "page": 1, "rect": square_rect, "strokeColor": null, "fillColor": "#00ff00", "opacity": 0.5,
        }],
    }))
    .unwrap();
    let output = sandbox.path("annotated.pdf");
    let report = annot::add(&source(&pdf), &set, &output).expect("аннотации");
    assert_eq!(report.added, 2);

    // Это аннотации, а не содержимое: PDFium видит их как объекты.
    {
        let document = pdfium_engine::open(&output, None).expect("открыть");
        let page = document.pages().get(0).expect("страница");
        let kinds: Vec<PdfPageAnnotationType> = page.annotations().iter().map(|a| a.annotation_type()).collect();
        assert_eq!(kinds, [PdfPageAnnotationType::FreeText, PdfPageAnnotationType::Square]);
        let contents = page.annotations().iter().next().and_then(|a| a.contents());
        assert_eq!(contents.as_deref(), Some("Заметка на полях: ЖЁСТКО"));
    }
    // Текст страницы не тронут.
    assert!(page_text(&output, 0).contains("Исходный текст"));

    let dpi = 72;
    let page = info::render_page(&output, None, 1, dpi).expect("отрисовка").to_rgb8();
    // Подложка заметки — жёлтая: смотрим у правого края, где текста нет.
    let background = pixel_at(&page, dpi, text_rect.left + text_rect.width - 4.0, text_rect.top + text_rect.height - 4.0);
    assert!(background[0] > 200 && background[1] > 200 && background[2] < 90, "подложка {background:?}");
    // Кириллица нарисована: в полосе первой строки есть тёмные точки.
    let mut ink = 0;
    for y in 0..16 {
        for x in 0..200 {
            let p = pixel_at(&page, dpi, text_rect.left + 4.0 + x as f32, text_rect.top + 4.0 + y as f32);
            if (p[0] as u32 + p[1] as u32 + p[2] as u32) < 250 {
                ink += 1;
            }
        }
    }
    assert!(ink > 30, "текста заметки не видно: тёмных точек {ink}");
    // Полупрозрачная заливка: зелёный пополам с белым листом.
    let fill = pixel_at(&page, dpi, square_rect.left + 50.0, square_rect.top + 30.0);
    assert!(fill[1] > 200 && (90..=170).contains(&fill[0]), "заливка {fill:?} — /CA не учтён");
}

// ---------------------------------------------------------------------------
// Фаза 3: поток содержимого
// ---------------------------------------------------------------------------

#[test]
fn page_content_goes_out_and_back_without_loss() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-content");
    let pdf = text_pdf(&sandbox, "Привет, мир! Hello, world!");
    let original = page_text(&pdf, 0);

    let page = content::read(&source(&pdf), 1).expect("прочитать поток");
    assert!(page.text.contains("BT") && page.text.contains("ET"), "{}", page.text);
    assert!(page.warnings.is_empty(), "{:?}", page.warnings);

    // Оборот без правок: текст страницы тот же до знака.
    let same = sandbox.path("same.pdf");
    content::write(&source(&pdf), 1, &page.text, &same).expect("записать тот же поток");
    assert_eq!(page_text(&same, 0), original);

    // Правка видна: весь текст страницы — красным.
    let red = sandbox.path("red.pdf");
    content::write(&source(&pdf), 1, &format!("1 0 0 rg\n{}", page.text), &red).expect("записать правку");
    let rendered = info::render_page(&red, None, 1, 72).expect("отрисовка").to_rgb8();
    let reddish = rendered.pixels().filter(|p| p.0[0] > 150 && p.0[1] < 90 && p.0[2] < 90).count();
    assert!(reddish > 20, "красных точек {reddish}: правка потока не видна");
    assert_eq!(page_text(&red, 0), original, "цвет поменялся, а текст — нет");

    // Сломанный синтаксис не записывается, файл не появляется.
    let broken = sandbox.path("broken.pdf");
    assert!(content::write(&source(&pdf), 1, &format!("{} (", page.text), &broken).is_err());
    assert!(!broken.exists());
}

// ---------------------------------------------------------------------------
// Фаза 4: вёрстка блока
// ---------------------------------------------------------------------------

const LONG: &str = "Широкая электрификация южных губерний даст мощный толчок подъёму \
                    сельского хозяйства. Съешь же ещё этих мягких французских булок, да \
                    выпей чаю. В чащах юга жил бы цитрус? Да, но фальшивый экземпляр!";

fn flow_request(page: u32, rect: ViewRect, text: String) -> flow::TextFlow {
    serde_json::from_value(serde_json::json!({
        "page": page, "rect": rect, "text": text, "fontSize": 12, "lineSpacing": 1.2, "align": "justify",
    }))
    .unwrap()
}

#[test]
fn a_long_block_wraps_inside_its_frame_and_spills_onto_new_sheets() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-flow");
    // Два листа: с текстом и пустой за ним — по пустому видно, куда встали
    // новые листы.
    let single = text_pdf(&sandbox, "Первая страница.");
    let pdf = sandbox.path("two.pdf");
    let plan = [
        organize::PagePlacement { source: 1, rotate: 0 },
        organize::PagePlacement { source: 0, rotate: 0 },
    ];
    organize::organize(&source(&single), &plan, &pdf).expect("добавить пустой лист");
    let before = pdfdoc::page_count(&pdfdoc::load(&pdf, None).unwrap());
    assert_eq!(before, 2);

    // Рамка на шесть строк; текста — на несколько рамок.
    let rect = ViewRect { left: 100.0, top: 150.0, width: 250.0, height: 6.0 * 14.4 };
    let text = [LONG, LONG, LONG, LONG].join("\n\n");
    let output = sandbox.path("flow.pdf");
    let report = flow::insert(&source(&pdf), &flow_request(1, rect, text.clone()), &output).expect("вставка блока");
    assert!(report.added_pages >= 2, "{report:?}");
    assert_eq!(report.remainder, None);
    let after = pdfdoc::page_count(&pdfdoc::load(&output, None).unwrap());
    assert_eq!(after, before + report.added_pages);

    // Новые листы встают сразу за исходным, пустой лист — после них.
    let tail = page_text(&output, (1 + report.added_pages) as u16);
    assert!(tail.trim().is_empty(), "за новыми листами обязан стоять прежний пустой, а там «{tail}»");

    // PDFium читает те же слова в том же порядке — ничего не потеряно и не
    // повторено при переносе.
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut flowed = String::new();
    for index in 0..=report.added_pages {
        let layer = info::page_text_layer(&output, None, 1 + index).expect("текстовый слой");
        for line in &layer.lines {
            if line.text.contains("Первая страница") {
                continue;
            }
            // Каждая строка — внутри рамки, по ширине и по высоте.
            assert!(line.left >= rect.left - 1.0, "{line:?}");
            assert!(line.left + line.width <= rect.left + rect.width + 1.0, "строка шире рамки: {line:?}");
            assert!(line.top >= rect.top - 2.0 && line.top + line.height <= rect.top + rect.height + 4.0, "{line:?}");
            flowed.push_str(&line.text);
            flowed.push(' ');
        }
    }
    assert_eq!(words(&flowed), words(&text));
}

/// На листе с `/Rotate 90` строки идут на экране слева направо — матрица
/// экранного пространства работает и в отрисовке, а не только в тесте.
#[test]
fn a_block_on_a_turned_page_reads_upright() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-flow-turned");
    let pdf = text_pdf(&sandbox, "Лист.");
    let turned = sandbox.path("turned.pdf");
    {
        let mut doc = pdfdoc::load(&pdf, None).unwrap();
        let page = editor::page_id(&doc, 1).unwrap();
        doc.get_dictionary_mut(page).unwrap().set("Rotate", 90);
        pdfdoc::save(&mut doc, &turned).unwrap();
    }
    let rect = ViewRect { left: 60.0, top: 60.0, width: 300.0, height: 100.0 };
    let request = flow_request(1, rect, "Эта строка обязана читаться слева направо".into());
    let output = sandbox.path("turned-flow.pdf");
    flow::insert(&source(&turned), &request, &output).expect("вставка блока");

    // Текстовый слой собирает строки в пространстве PDF, а там наша строка
    // идёт вдоль оси Y — и он отдаёт её по буквам. Поэтому проверка по
    // буквам: все на одной высоте экрана и слева направо складываются в
    // исходный текст. Склеит слой такие строки — проверка останется верной.
    let layer = info::page_text_layer(&output, None, 1).expect("текстовый слой");
    let mut glyphs: Vec<_> = layer
        .lines
        .iter()
        .filter(|l| !l.text.contains("Лист") && (l.top - rect.top).abs() < 8.0)
        .collect();
    assert!(!glyphs.is_empty(), "текста в рамке нет: {:#?}", layer.lines);
    glyphs.sort_by(|a, b| a.left.total_cmp(&b.left));
    let read: String = glyphs.iter().flat_map(|g| g.text.chars()).filter(|c| !c.is_whitespace()).collect();
    let expected: String = request.text.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(read, expected, "строка на экране не читается слева направо");
    assert!((glyphs[0].left - rect.left).abs() < 2.0, "{:?}", glyphs[0]);
    assert!(glyphs.iter().all(|g| g.height < 20.0), "буквы лежат на боку: {glyphs:?}");
}

#[test]
fn clip_mode_returns_the_remainder_instead_of_new_sheets() {
    let sandbox = Sandbox::new("editor-flow-clip");
    let pdf = text_pdf(&sandbox, "Лист.");
    let rect = ViewRect { left: 100.0, top: 100.0, width: 200.0, height: 30.0 };
    let mut request = flow_request(1, rect, LONG.into());
    request.overflow = flow::Overflow::Clip;
    request.align = TextAlign::Left;
    let output = sandbox.path("clip.pdf");
    let report = flow::insert(&source(&pdf), &request, &output).expect("вставка блока");
    assert_eq!(report.added_pages, 0);
    let rest = report.remainder.expect("остаток обязан вернуться");
    assert!(LONG.ends_with(&rest), "остаток — хвост исходного текста: «{rest}»");
}

// ---------------------------------------------------------------------------
// Фаза 5: правка существующего текста
// ---------------------------------------------------------------------------

/// Документ с кириллицей в подмножестве шрифта. Замена буквами, которые в
/// подмножестве есть, — тем же шрифтом; новой буквой — своим. PDFium в обоих
/// случаях читает новый текст на месте старого, а соседняя строка цела.
#[test]
fn existing_text_is_replaced_in_place() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-text");
    let pdf = text_pdf(&sandbox, "Первая строка документа.\nВторая строка документа.");
    let runs = text::list(&source(&pdf), 1).expect("показы текста");
    let second = runs
        .iter()
        .find(|run| run.text.contains("Вторая"))
        .unwrap_or_else(|| panic!("строки нет среди показов: {runs:#?}"))
        .clone();
    assert!(second.editable && second.embedded, "{second:?}");
    let place = second.rect.expect("рамка показа");

    let edit = |text: &str| text::TextEdit {
        page: 1,
        index: second.index,
        expected: second.text.clone(),
        text: text.into(),
        font_family: None,
    };

    // «строка Вторая» — только буквы, что уже есть в подмножестве.
    let same = sandbox.path("same.pdf");
    let report = text::replace(&source(&pdf), &edit("строка Вторая"), &same).expect("замена тем же шрифтом");
    assert_eq!(report.method, text::EditMethod::SameFont);
    let read = page_text(&same, 0);
    assert!(read.contains("строка Вторая"), "{read}");
    assert!(!read.contains("Вторая строка документа"), "{read}");
    assert!(read.contains("Первая строка документа."), "соседняя строка пострадала: {read}");

    // «Ж» и «л» в документе не встречались — своим шрифтом.
    let new = sandbox.path("new.pdf");
    let report = text::replace(&source(&pdf), &edit("Жёлтая строка"), &new).expect("замена своим шрифтом");
    assert_eq!(report.method, text::EditMethod::NewFont);
    let read = page_text(&new, 0);
    assert!(read.contains("Жёлтая строка"), "{read}");
    assert!(read.contains("Первая строка документа."), "{read}");

    // Новый текст встал туда же, где был старый, и нарисован.
    let after = text::list(&source(&new), 1).expect("показы после правки");
    let replaced = after.iter().find(|run| run.text == "Жёлтая строка").expect("новый показ");
    let moved = replaced.rect.expect("рамка нового показа");
    assert!((moved.left - place.left).abs() < 0.5 && (moved.top - place.top).abs() < 3.0, "{moved:?} против {place:?}");
    let dpi = 72;
    let page = info::render_page(&new, None, 1, dpi).expect("отрисовка").to_rgb8();
    let mut ink = 0;
    for dy in 0..(moved.height as u32) {
        for dx in 0..(moved.width as u32) {
            let p = pixel_at(&page, dpi, moved.left + dx as f32, moved.top + dy as f32);
            if (p[0] as u32 + p[1] as u32 + p[2] as u32) < 300 {
                ink += 1;
            }
        }
    }
    assert!(ink > 20, "новый текст не нарисован: тёмных точек {ink}");

    // Устаревшая правка — отказ, файл не появляется.
    let stale = sandbox.path("stale.pdf");
    assert!(text::replace(&source(&new), &edit("ещё раз"), &stale).is_err());
    assert!(!stale.exists());
}

/// Напечатанная строка и невидимый слой распознавания поверх неё — по словам
/// и с ошибкой, как его кладут программы распознавания. После правки старого
/// текста PDFium не находит ни в каком виде, а строка за слоем стоит на месте.
#[test]
fn an_ocr_layer_under_an_edited_line_does_not_keep_the_old_text() {
    use lopdf::{dictionary, Document, Stream};

    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-ocr-layer");
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let content = b"BT /F1 12 Tf 72 700 Td (Ivanov Ivan) Tj ET \
                    BT 3 Tr /F1 12 Tf 72 700 Td (Ivaiov) Tj (Ivan) Tj 0 Tr (Hello) Tj ET";
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
    });
    doc.objects.insert(
        pages_id,
        lopdf::Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let pdf = sandbox.path("ocr.pdf");
    doc.save(&pdf).expect("сохранить фикстуру");

    let before = page_text(&pdf, 0);
    assert!(before.contains("Ivaiov"), "фикстура без слоя распознавания: {before}");
    let runs = text::list(&source(&pdf), 1).expect("показы текста");
    let hello = runs.iter().find(|r| r.text == "Hello").and_then(|r| r.rect).expect("строка за слоем");

    let output = sandbox.path("edited.pdf");
    let edit = text::TextEdit {
        page: 1,
        index: 0,
        expected: "Ivanov Ivan".into(),
        text: "Petrov Petr".into(),
        font_family: None,
    };
    let report = text::replace(&source(&pdf), &edit, &output).expect("замена");
    assert_eq!((report.copies, report.removed), (0, 2), "{:?}", report.outcome);

    let read = page_text(&output, 0);
    assert!(read.contains("Petrov Petr"), "{read}");
    for old in ["Ivanov", "Ivaiov", "Ivan"] {
        assert!(!read.contains(old), "«{old}» остался в текстовом слое: {read}");
    }
    let after = text::list(&source(&output), 1).expect("показы после правки");
    let moved = after.iter().find(|r| r.text == "Hello").and_then(|r| r.rect).expect("строка за слоем");
    assert!((moved.left - hello.left).abs() < 1e-3, "{moved:?} против {hello:?}");
}

// ---------------------------------------------------------------------------
// Строки: показы, собранные группировкой текстового слоя
// ---------------------------------------------------------------------------

/// Строки редактора читаются так же, как их выделяет просмотрщик: тот же
/// текст, что у текстового слоя PDFium. Замена строки буквами из подмножества
/// идёт шрифтом документа, и PDFium читает новую строку, а соседнюю — прежней.
#[test]
fn lines_read_like_the_text_layer_and_are_replaced_in_place() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-lines");
    let pdf = text_pdf(&sandbox, "Первая строка документа.\nВторая строка документа.");
    let ours: Vec<String> = lines::list(&source(&pdf), 1).expect("строки").lines.into_iter().map(|l| l.text).collect();
    let layer: Vec<String> = info::page_text_layer(&pdf, None, 1).expect("текстовый слой").lines.into_iter().map(|l| l.text).collect();
    assert_eq!(ours, layer);

    let second = ours.iter().position(|t| t.starts_with("Вторая")).expect("вторая строка");
    let output = sandbox.path("line.pdf");
    let edit = lines::LineEdit {
        page: 1,
        line: second as u32,
        expected: ours[second].clone(),
        text: "Вторая строка текста.".into(),
        font_family: None,
        style: None,
    };
    let report = lines::replace(&source(&pdf), &edit, &output).expect("замена строки");
    assert_eq!(report.method, text::EditMethod::SameFont, "{:?}", report.outcome);
    let read = page_text(&output, 0);
    assert!(read.contains("Вторая строка текста."), "{read}");
    assert!(read.contains("Первая строка документа."), "соседняя строка пострадала: {read}");
}

/// Картинка от начала до конца: встала в рамку (PDFium рисует её там, где
/// просили), извлекается в PNG его же раскодированием и снимается со
/// страницы — после чего на её месте снова белый лист.
#[test]
fn an_image_is_inserted_extracted_and_removed() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-image-cycle");
    let pdf = text_pdf(&sandbox, "Страница для картинки.");
    let picture = sandbox.path("blue.png");
    image::RgbImage::from_pixel(80, 40, image::Rgb([20, 60, 220])).save(&picture).expect("PNG");

    let frame = ViewRect { left: 100.0, top: 300.0, width: 200.0, height: 200.0 };
    let inserted = sandbox.path("inserted.pdf");
    let report = editor_image::insert(
        &source(&pdf),
        &editor_image::ImageInsertion { page: 1, rect: frame, image_path: util::path_str(&picture), keep_aspect: true },
        &inserted,
    )
    .expect("вставка");
    // 80 × 40 в квадрат 200 × 200 — во всю ширину, по высоте 100, посередине.
    assert!((report.rect.height - 100.0).abs() < 1e-3 && (report.rect.top - 350.0).abs() < 1e-3, "{:?}", report.rect);

    let dpi = 72;
    let page = info::render_page(&inserted, None, 1, dpi).expect("отрисовка").to_rgb8();
    let inside = pixel_at(&page, dpi, 200.0, 400.0);
    assert!(inside[2] > 180 && inside[0] < 80, "в середине рамки не синее: {inside:?}");
    let above = pixel_at(&page, dpi, 200.0, 320.0);
    assert!(above.iter().all(|&c| c > 230), "над картинкой (поле вписывания) не белое: {above:?}");

    let listed = editor_image::list(&source(&inserted), 1).expect("картинки");
    let ours = listed.iter().find(|i| i.name == report.name).expect("новая картинка в списке");
    let extracted = sandbox.path("out.png");
    let extract = editor_image::extract(
        &source(&inserted),
        &editor_image::ImageExtraction { page: 1, name: ours.name.clone(), output: util::path_str(&extracted) },
    )
    .expect("извлечение");
    assert!(!extract.verbatim, "PNG в документе лежит Flate — раскодирует PDFium");
    let back = image::open(&extracted).expect("PNG читается").to_rgb8();
    assert_eq!(back.dimensions(), (80, 40));
    let colour = back.get_pixel(40, 20).0;
    assert!(colour.iter().zip([20u8, 60, 220]).all(|(a, b)| a.abs_diff(b) <= 2), "{colour:?}");

    let removed = sandbox.path("removed.pdf");
    let gone = editor_image::remove(
        &source(&inserted),
        &editor_image::ImageRemoval { page: 1, name: ours.name.clone(), placement: None },
        &removed,
    )
    .expect("удаление");
    assert!(gone.dropped);
    let page = info::render_page(&removed, None, 1, dpi).expect("отрисовка").to_rgb8();
    let after = pixel_at(&page, dpi, 200.0, 400.0);
    assert!(after.iter().all(|&c| c > 230), "картинка осталась на странице: {after:?}");
    assert!(page_text(&removed, 0).contains("Страница для картинки."), "текст пострадал");
}

/// Поворот «по часовой» — тот, что видит человек: левая половина картинки
/// после поворота на 90° оказывается сверху. Проверяет PDFium по пикселям,
/// а не наш разбор по матрице: знак поворота — ровно то место, где
/// ошибаются молча.
#[test]
fn an_image_turned_clockwise_is_drawn_turned_clockwise() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-image-turn");
    let pdf = text_pdf(&sandbox, "Поворот картинки.");
    let picture = sandbox.path("halves.png");
    // Левая половина красная, правая синяя.
    let mut halves = image::RgbImage::from_pixel(100, 50, image::Rgb([20, 40, 220]));
    for y in 0..50 {
        for x in 0..50 {
            halves.put_pixel(x, y, image::Rgb([220, 20, 20]));
        }
    }
    halves.save(&picture).expect("PNG");
    let inserted = sandbox.path("inserted.pdf");
    let report = editor_image::insert(
        &source(&pdf),
        &editor_image::ImageInsertion {
            page: 1,
            rect: ViewRect { left: 150.0, top: 300.0, width: 200.0, height: 100.0 },
            image_path: util::path_str(&picture),
            keep_aspect: true,
        },
        &inserted,
    )
    .expect("вставка");
    let listed = editor_image::list(&source(&inserted), 1).expect("картинки");
    let shape = listed.iter().find(|i| i.name == report.name).expect("картинка").shapes[0];
    assert!((shape.center_x - 250.0).abs() < 0.1 && (shape.center_y - 350.0).abs() < 0.1, "{shape:?}");

    let turned = sandbox.path("turned.pdf");
    editor_image::transform(
        &source(&inserted),
        &editor_image::ImageTransform {
            page: 1,
            name: report.name.clone(),
            placement: 0,
            shape: editor_image::ImageShape { rotation: 90.0, ..shape },
        },
        &turned,
    )
    .expect("поворот");
    let dpi = 72;
    let page = info::render_page(&turned, None, 1, dpi).expect("отрисовка").to_rgb8();
    // После поворота вокруг середины (250, 350): картинка 100 × 200 торчком,
    // от 200 до 300 по горизонтали и от 250 до 450 по вертикали; левая
    // (красная) половина — сверху.
    let top = pixel_at(&page, dpi, 250.0, 290.0);
    let bottom = pixel_at(&page, dpi, 250.0, 410.0);
    assert!(top[0] > 180 && top[2] < 80, "сверху не красное: {top:?}");
    assert!(bottom[2] > 180 && bottom[0] < 80, "снизу не синее: {bottom:?}");
    let aside = pixel_at(&page, dpi, 180.0, 350.0);
    assert!(aside.iter().all(|&c| c > 230), "слева от повёрнутой картинки не белое: {aside:?}");
}

/// «Пишущая машинка»: строки — только по Enter, как бы узка ни была рамка.
#[test]
fn a_typewriter_block_breaks_lines_only_at_enter() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-typewriter");
    let pdf = text_pdf(&sandbox, "Лист для машинки.");
    let mut request = flow_request(
        1,
        ViewRect { left: 72.0, top: 300.0, width: 20.0, height: 40.0 },
        "Первая строка машинкой\nВторая".into(),
    );
    request.wrap = false;
    request.align = TextAlign::Left;
    let output = sandbox.path("typed.pdf");
    let report = flow::insert(&source(&pdf), &request, &output).expect("машинка");
    assert_eq!(report.lines, 2, "строк должно быть ровно две: {:?}", report.outcome);
    assert_eq!(report.added_pages, 0);
    let read = page_text(&output, 0);
    assert!(read.contains("Первая строка машинкой"), "строка разорвана переносом: {read}");
    assert!(read.contains("Вторая"), "{read}");
}

/// Рецензирование глазами другой программы: PDFium видит пометку
/// `/Highlight` и ответ к ней, а список правок — цитату из-под пометки,
/// ответ и отметку «выполнено».
#[test]
fn a_review_thread_round_trips_through_the_file() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-review");
    let pdf = text_pdf(&sandbox, "Квартальный отчёт за 2026 год.\nВторая строка.");
    let line = lines::list(&source(&pdf), 1).expect("строки").lines.into_iter().next().expect("строка");

    let marked = sandbox.path("marked.pdf");
    let mark = review::ReviewMark {
        page: 1,
        kind: review::MarkKind::Text,
        rects: vec![line.rect],
        text: "Поправить год".into(),
        author: "Автор".into(),
        color: None,
    };
    let thread = review::add(&source(&pdf), &mark, &marked).expect("пометка").id;
    let replied = sandbox.path("replied.pdf");
    review::reply(
        &source(&marked),
        &review::ReviewReply { page: 1, thread: thread.clone(), text: "Исправил".into(), author: "Анна".into() },
        &replied,
    )
    .expect("ответ");
    let finished = sandbox.path("done.pdf");
    review::state(
        &source(&replied),
        &review::ReviewStateChange { page: 1, thread: thread.clone(), done: true, author: "Автор".into() },
        &finished,
    )
    .expect("отметка");

    let threads = review::list(&source(&finished)).expect("список");
    assert_eq!(threads.len(), 1);
    let found = &threads[0];
    assert_eq!(found.id, thread);
    assert!(found.done);
    assert_eq!(found.text, "Поправить год");
    assert_eq!(found.replies.len(), 1);
    let quote = found.quote.clone().unwrap_or_default();
    assert!(quote.contains("Квартальный отчёт"), "цитата: {quote:?}");

    let document = pdfium_engine::open(&finished, None).expect("PDFium открывает результат");
    let page = document.pages().get(0).expect("страница");
    let kinds: Vec<PdfPageAnnotationType> = page.annotations().iter().map(|a| a.annotation_type()).collect();
    assert!(kinds.contains(&PdfPageAnnotationType::Highlight), "{kinds:?}");
    assert_eq!(kinds.iter().filter(|k| **k == PdfPageAnnotationType::Text).count(), 2, "ответ и отметка: {kinds:?}");
    assert!(page_text(&finished, 0).contains("Квартальный отчёт за 2026 год."));
}

/// Times New Roman на Calibri — то, ради чего у правки строки есть
/// оформление. Шрифт берётся установленный (здесь Arial: он есть в любой
/// Windows), и PDFium, а не наш разбор, видит у строки новый шрифт, кегль и
/// цвет, а у соседней — прежние.
#[test]
fn a_line_takes_an_installed_font_size_and_colour() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-line-style");
    let pdf = text_pdf(&sandbox, "Первая строка документа.
Вторая строка документа.");
    let listed = lines::list(&source(&pdf), 1).expect("строки").lines;
    let second = listed.iter().find(|l| l.text.starts_with("Вторая")).expect("вторая строка").clone();
    let output = sandbox.path("styled.pdf");
    let edit = lines::LineEdit {
        page: 1,
        line: second.index,
        expected: second.text.clone(),
        text: second.text.clone(),
        font_family: None,
        style: Some(lines::LineStyle {
            font_family: "Arial|bold".into(),
            font_size: Some(20.0),
            color: Some("#c00000".into()),
        }),
    };
    lines::replace(&source(&pdf), &edit, &output).expect("новое оформление");

    let document = pdfium_engine::open(&output, None).expect("PDFium открывает результат");
    let page = document.pages().get(0).expect("страница");
    let text = page.text().expect("текстовый слой");
    let chars = text.chars();
    let look = |letter: &str| {
        let found = chars
            .iter()
            .find(|c| {
                let read: String = c.unicode_char().into_iter().collect();
                read == letter
            })
            .unwrap_or_else(|| panic!("буквы «{letter}» нет на странице"));
        (found.font_name(), found.scaled_font_size().value, found.fill_color().map(|c| (c.red(), c.green(), c.blue())).ok())
    };
    let (font, size, colour) = look("В");
    assert!(font.contains("Arial"), "шрифт строки — {font}");
    assert!((size - 20.0).abs() < 0.2, "кегль строки — {size}");
    assert_eq!(colour, Some((192, 0, 0)));
    let (_, size, colour) = look("П");
    assert!((size - 20.0).abs() > 1.0, "кегль соседней строки поменялся: {size}");
    assert_ne!(colour, Some((192, 0, 0)), "соседняя строка перекрасилась");
    let read: String = chars.iter().filter_map(|c| c.unicode_char()).collect();
    assert!(read.contains("Вторая строка документа."), "{read}");
    assert!(read.contains("Первая строка документа."), "{read}");
}

/// Строка, набранная по словам — каждое своим `Td`. Правка среднего слова
/// меняет один показ, а последнее слово PDFium видит сдвинутым ровно на
/// разницу ширин.
#[test]
fn a_word_set_by_its_own_td_moves_after_the_edit() {
    use lopdf::{dictionary, Document, Object, Stream};

    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("editor-lines-words");
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
    });
    let content = b"BT /F1 12 Tf 72 700 Td (The) Tj 24 0 Td (quick) Tj 32 0 Td (fox) Tj ET \
                    BT /F1 12 Tf 72 680 Td (Second line) Tj ET";
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    let pdf = sandbox.path("words.pdf");
    doc.save(&pdf).expect("сохранить фикстуру");

    let right_edge = |path: &Path, text: &str| {
        let layer = info::page_text_layer(path, None, 1).expect("текстовый слой");
        let line = layer.lines.iter().find(|l| l.text == text).unwrap_or_else(|| panic!("строки «{text}» нет: {:?}", layer.lines));
        line.left + line.width
    };
    let before = right_edge(&pdf, "The quick fox");
    let listed = lines::list(&source(&pdf), 1).expect("строки");
    let first = &listed.lines[0];
    assert_eq!(first.text, "The quick fox");
    assert_eq!(first.fragments, [0, 1, 2]);

    let output = sandbox.path("edited.pdf");
    let edit = lines::LineEdit {
        page: 1,
        line: 0,
        expected: first.text.clone(),
        text: "The slow fox".into(),
        font_family: None,
        style: None,
    };
    let report = lines::replace(&source(&pdf), &edit, &output).expect("замена строки");
    assert_eq!((report.changed, report.shifted), (1, 1));

    // Ширины Helvetica: «quick» — 2334 тысячных кегля, «slow» — 2000.
    let delta = (2000.0 - 2334.0) / 1000.0 * 12.0;
    let after = right_edge(&output, "The slow fox");
    assert!((after - before - delta).abs() < 0.5, "край строки {before} → {after}, ждали сдвиг {delta}");
    assert!(page_text(&output, 0).contains("Second line"));
}

/// Замер вставки и удаления картинки на большом файле: сколько уходит на
/// разбор, копию модели, саму правку, запись и список картинок после неё.
///
/// Запуск:
/// `cargo test --test editor image_bench -- --nocapture --ignored`
/// Файл задаётся переменной `MARINPDF_BENCH_PDF`.
#[test]
#[ignore = "нужен файл; запускается вручную"]
fn image_bench() {
    let Some(path) = std::env::var("MARINPDF_BENCH_PDF")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    else {
        println!("Файл не найден — задайте MARINPDF_BENCH_PDF");
        return;
    };
    let sandbox = Sandbox::new("bench");
    let picture = sandbox.path("bench.png");
    image::RgbImage::from_pixel(800, 600, image::Rgb([10, 120, 200]))
        .save(&picture)
        .expect("сохранить PNG");

    let say = |label: &str, start: std::time::Instant| {
        println!("{label}: {:?}", start.elapsed());
    };

    let start = std::time::Instant::now();
    let doc = pdfdoc::load(&path, None).expect("разбор");
    say("разбор файла (холодный)", start);
    println!("страниц: {}", pdfdoc::page_count(&doc));

    let page_id = editor::page_id(&doc, 1).expect("страница");
    let start = std::time::Instant::now();
    let list = editor_image::list_images(&doc, page_id);
    say(&format!("list_images (картинок: {})", list.len()), start);

    let start = std::time::Instant::now();
    let mut work = doc.clone();
    say("копия модели", start);

    let start = std::time::Instant::now();
    let (name, _rect, _image) = editor_image::insert_image(
        &mut work,
        page_id,
        ViewRect { left: 50.0, top: 50.0, width: 200.0, height: 150.0 },
        &std::fs::read(&picture).expect("прочитать PNG"),
        true,
    )
    .expect("вставка");
    say("вставка в модель", start);

    let out = sandbox.path("out.pdf");
    let start = std::time::Instant::now();
    pdfdoc::save(&mut work, &out).expect("запись");
    say("запись файла", start);

    // Как в приложении: список картинок уже нового файла.
    let start = std::time::Instant::now();
    let list = editor_image::list(&source(&out), 1).expect("список");
    say(&format!("list после правки (картинок: {})", list.len()), start);

    let start = std::time::Instant::now();
    let again = pdfdoc::load(&out, None).expect("загрузка нового файла");
    say("загрузка нового файла (кэш или разбор)", start);
    drop(again);

    // Что приложение делает после правки: сведения о документе и признак
    // текстового слоя по всем страницам.
    let start = std::time::Instant::now();
    let _info = info::document_info(&out, None).expect("сведения");
    say("document_info", start);

    let start = std::time::Instant::now();
    let report = info::document_text_layer(&out, None).expect("текстовый слой");
    say(&format!("document_text_layer (страниц: {})", report.pages.len()), start);

    let start = std::time::Instant::now();
    let report = editor_image::remove(
        &source(&out),
        &editor_image::ImageRemoval { page: 1, name: name.clone(), placement: None },
        &sandbox.path("removed.pdf"),
    )
    .expect("удаление");
    say(&format!("удаление целиком (снято мест: {})", report.removed), start);
}

/// PDF с одной страницей и заданным содержимым.
///
/// Собираем вручную: в тесте нужна ровно та графика, которую мы хотим, а
/// собрать её через ядро нечем — ядро пишет текст, а не линейки таблицы.
fn page_pdf(sandbox: &Sandbox, content: &str) -> PathBuf {
    let objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
    ];
    let mut body = String::from("%PDF-1.4\n");
    let mut offsets: Vec<usize> = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(body.len());
        body.push_str(&format!("{} 0 obj\n{}\nendobj\n", index + 1, object));
    }
    let xref = body.len();
    body.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
    for offset in &offsets {
        body.push_str(&format!("{:010} 00000 n \n", offset));
    }
    body.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        objects.len() + 1,
        xref
    ));
    let path = sandbox.path("table.pdf");
    std::fs::write(&path, body).expect("записать PDF");
    path
}

/// Слова, разделённые тесным разрывом `TJ`, не теряют пробел.
///
/// LaTeX пишет слова промежутками `TJ`, и в выключенной по ширине строке
/// промежуток сжимается — до 0,22 кегля, а это меньше четверти кегля, по
/// которому слово отличают от следующего. Раньше такой пробел пропадал:
/// слова слипались, и правка текста ломала строку.
#[test]
fn words_split_by_a_tight_gap_keep_their_space() {
    let sandbox = Sandbox::new("tight-gap");
    // Промежуток 220 тысячных кегля: меньше четверти кегля, но больше
    // порога пробела (200).
    let content = "BT /F1 10 Tf 1 0 0 1 72 700 Tm [(The)-220(dominant)-220(sequence)] TJ ET";
    let path = page_pdf(&sandbox, content);
    let page = lines::list(&source(&path), 1).expect("строки");
    assert_eq!(page.lines.len(), 1);
    assert_eq!(page.lines[0].text, "The dominant sequence");
}

/// Слова, поставленные отдельными показами, не слипаются.
///
/// Формула в строке или слово другим шрифтом — это отдельный показ потока.
/// Между ними нет разрыва `TJ`, и пробел виден только по геометрии: он
/// равен пробелу шрифта. Раньше такой пробел пропадал, и слова слипались.
#[test]
fn words_set_apart_keep_their_space() {
    let sandbox = Sandbox::new("separate-shows");
    // Helvetica: «stack of» — 34,18 пт от 72, дальше пробел в 2,78 пт.
    let content = concat!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm [(stack)-250(of)] TJ ",
        "1 0 0 1 108.96 700 Tm [(N)] TJ ",
        "1 0 0 1 118.96 700 Tm [(identical)-250(layers)] TJ ET"
    );
    let path = page_pdf(&sandbox, content);
    let page = lines::list(&source(&path), 1).expect("строки");
    assert_eq!(page.lines.len(), 1);
    assert_eq!(page.lines[0].text, "stack of N identical layers");
}

/// Два показа одного слова пробелом не разделяются.
///
/// Показы одного слова стоят рядом: расстояние между ними — кернинг, а не
/// пробел.
#[test]
fn two_shows_of_one_word_are_not_split() {
    let sandbox = Sandbox::new("one-word-two-shows");
    let content = concat!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm [(stack)-250(of)] TJ ",
        "1 0 0 1 108.96 700 Tm [(N)] TJ ",
        "1 0 0 1 116.28 700 Tm [(identical)-250(layers)] TJ ET"
    );
    let path = page_pdf(&sandbox, content);
    let page = lines::list(&source(&path), 1).expect("строки");
    assert_eq!(page.lines.len(), 1);
    assert_eq!(page.lines[0].text, "stack of Nidentical layers");
}

/// Абзац с отступом — одна рамка.
///
/// Строки такого абзаца уже колонки, и прежнее правило («строка кончилась
/// раньше 82 % ширины колонки») каждую из них считало последней: абзац
/// распадался на строки, и править его было нельзя.
#[test]
fn an_indented_paragraph_is_one_frame() {
    let sandbox = Sandbox::new("indented-paragraph");
    let content = concat!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm [(Wide)-250(line)-250(that)-250(sets)-250(the)-250(column)] TJ ",
        "1 0 0 1 120 688 Tm [(Indented)-250(paragraph)-250(first)-250(line)] TJ ",
        "1 0 0 1 120 676 Tm [(Indented)-250(paragraph)-250(second)-250(line)] TJ ET"
    );
    let path = page_pdf(&sandbox, content);
    // Рамки без разметки нейросетью: правило группировки — геометрическое.
    let doc = pdfdoc::load(&path, None).expect("документ");
    let page_id = pdfdoc::page_ids(&doc)[0];
    let frames = lines::page_frames(&doc, page_id, 1).expect("рамки");
    let paragraphs: Vec<&String> = frames
        .frames
        .iter()
        .filter(|frame| frame.kind == layout::FrameKind::Paragraph)
        .map(|frame| &frame.text)
        .collect();
    let indented: Vec<&&String> = paragraphs
        .iter()
        .filter(|text| text.contains("Indented"))
        .collect();
    assert_eq!(indented.len(), 1, "абзац с отступом — одна рамка: {paragraphs:?}");
    assert!(
        indented[0].contains("first line") && indented[0].contains("second line"),
        "{paragraphs:?}"
    );
}

/// Объединённая шапка — одна рамка, а слова соседних ячеек — разные рамки.
///
/// Шапка на всю ширину, под ней две ячейки: вертикаль между ними в шапку не
/// доходит. И слова соседних ячеек стоят на одной базовой линии — без
/// разрыва одна рамка накрыла бы оба столбца.
#[test]
fn a_merged_header_gives_one_cell_frame() {
    let sandbox = Sandbox::new("merged-header");
    let content = "60 620 0.5 80 re f 115 620 0.5 80 re f 78 620 0.5 40 re f 96 620 0.5 40 re f \
60 700 55 0.5 re f 60 660 55 0.5 re f 60 620 55 0.5 re f \
BT /F1 8 Tf 63 680 Td (Head) Tj ET \
BT /F1 8 Tf 63 640 Td (One) Tj 1 0 0 1 82 640 Tm (Two) Tj 1 0 0 1 100 640 Tm (Six) Tj ET";
    let path = page_pdf(&sandbox, content);
    let frames = lines::list_frames(&source(&path), 1).expect("рамки");
    let mut cells: Vec<String> = frames
        .frames
        .iter()
        .filter(|frame| frame.kind == layout::FrameKind::TableCell)
        .map(|frame| frame.text.clone())
        .collect();
    cells.sort();
    assert_eq!(cells, ["Head", "One", "Six", "Two"], "рамки по ячейкам");
}

/// Таблица, нарисованная линиями: рамка идёт по ячейке.
///
/// У таблицы Word заливок нет — границы нарисованы тонкими прямоугольниками.
/// Без них слова соседних ячеек оставались одной строкой, и рамка шла по
/// первой строке ячейки.
#[test]
fn a_table_drawn_with_lines_gives_cell_frames() {
    let sandbox = Sandbox::new("table-cells");
    // Сетка: вертикали на 60, 86 и 115, горизонтали на 620, 660 и 700.
    let content = "60 620 0.5 80 re f 86 620 0.5 80 re f 115 620 0.5 80 re f \
60 700 55 0.5 re f 60 660 55 0.5 re f 60 620 55 0.5 re f \
BT /F1 8 Tf 70 680 Td (One) Tj 1 0 0 1 92 680 Tm (Two) Tj ET \
BT /F1 8 Tf 70 640 Td (One) Tj 1 0 0 1 92 640 Tm (Two) Tj ET";
    let path = page_pdf(&sandbox, content);
    let frames = lines::list_frames(&source(&path), 1).expect("рамки");
    let mut cells: Vec<String> = frames
        .frames
        .iter()
        .filter(|frame| frame.kind == layout::FrameKind::TableCell)
        .map(|frame| frame.text.clone())
        .collect();
    cells.sort();
    assert_eq!(cells, ["One", "One", "Two", "Two"], "рамки по ячейкам");
}