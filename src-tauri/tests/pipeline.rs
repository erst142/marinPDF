//! Сквозная проверка ядра на настоящих файлах.
//!
//! Модульные тесты проверяют отдельные функции, но самые дорогие ошибки в работе
//! с PDF возникают на стыках: документ собрался, но не открывается; шрифт
//! встроился, но текст не извлекается; шифрование прошло, но файл не читается
//! обратно. Поэтому здесь каждый сценарий доводится до конца и результат
//! перечитывается — причём другим движком, чем тот, что его создал.

use std::path::{Path, PathBuf};

use marinpdf_lib::ops::{
    annotate, convert_from, convert_to, edit, info, layout, ocr, office, optimize, organize,
    privacy, secure, tables, translate,
};
use marinpdf_lib::ops::typeset::FitStage;
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::{editor, pdfdoc, pdfium_engine, print, util};

mod djvu_fixture;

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

/// Создаёт цветную картинку-заготовку: цветные полосы хорошо видно на
/// миниатюрах и они дают ненулевую разницу при попиксельном сравнении.
fn make_image(path: &Path, width: u32, height: u32, shift: u8) {
    let mut image = image::RgbImage::new(width, height);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgb([
            ((x * 255 / width.max(1)) as u8).wrapping_add(shift),
            (y * 255 / height.max(1)) as u8,
            128u8.wrapping_add(shift),
        ]);
    }
    image.save(path).expect("сохранить изображение");
}

/// Собирает многостраничный документ из картинок.
fn make_pdf(sandbox: &Sandbox, name: &str, pages: usize) -> PathBuf {
    let mut images = Vec::with_capacity(pages);
    for index in 0..pages {
        let image_path = sandbox.path(&format!("{name}-{index}.png"));
        make_image(&image_path, 640, 900, (index * 40) as u8);
        images.push(util::path_str(&image_path));
    }

    let output = sandbox.path(&format!("{name}.pdf"));
    convert_to::images_to_pdf(
        &images,
        &Default::default(),
        &output,
    )
    .expect("собрать PDF из изображений");
    output
}

// ---------------------------------------------------------------------------
// Движок
// ---------------------------------------------------------------------------

/// PDFium должен переживать обращения из нескольких потоков.
///
/// Регрессия, из-за которой просмотрщик показывал ошибку на каждой странице.
/// Движок глобален и однопоточен; пока замка не было, два потока на одном
/// файле не просто получали `FormatError` — они портили состояние библиотеки
/// **насовсем**, и дальше в этом процессе не открывался уже ни один документ.
/// В приложении это устраивало растеризация страницы и разбор текстового слоя:
/// просмотрщик запускает их двумя циклами, и каждый уходит в свой поток пула.
///
/// Проверяем обе половины: и что во время гонки ничего не падает, и что после
/// неё движок жив.
#[test]
fn snapping_pulls_a_dropped_corner_onto_the_sheet() {
    // Тёмный стол, светлый лист: ровно та картинка, ради которой всё и делалось.
    let sandbox = Sandbox::new("snap");
    let (w, h) = (900u32, 700u32);
    let mut canvas = image::RgbImage::from_pixel(w, h, image::Rgb([32, 30, 28]));
    let (x0, y0, x1, y1) = (120u32, 90u32, 780u32, 610u32);
    for y in y0..y1 {
        for x in x0..x1 {
            canvas.put_pixel(x, y, image::Rgb([238, 236, 231]));
        }
    }
    let path = sandbox.path("sheet.png");
    image::DynamicImage::ImageRgb8(canvas).save(&path).unwrap();

    // Человек промахнулся мимо угла на два десятка пикселей.
    let dropped = marinpdf_lib::scan::geometry::Point::new(x0 as f32 + 22.0, y0 as f32 + 18.0);
    let snapped = marinpdf_lib::scan::session::snap_corner(&path, dropped, Some(60)).unwrap();

    let dx = (snapped.x - x0 as f32).abs();
    let dy = (snapped.y - y0 as f32).abs();
    assert!(
        dx <= 4.0 && dy <= 4.0,
        "угол должен притянуться к ({x0}, {y0}), а оказался в ({}, {})",
        snapped.x,
        snapped.y
    );
}

#[test]
fn snapping_leaves_a_corner_alone_when_there_is_no_edge() {
    // Ровный фон без единого края: притягивать не к чему, и точка обязана
    // остаться там, где её поставил человек.
    let sandbox = Sandbox::new("snap-flat");
    let path = sandbox.path("flat.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(400, 300, image::Rgb([200, 200, 200])))
        .save(&path)
        .unwrap();

    let point = marinpdf_lib::scan::geometry::Point::new(180.0, 140.0);
    let result = marinpdf_lib::scan::session::snap_corner(&path, point, Some(50)).unwrap();
    assert_eq!(result, point);
}

#[test]
fn pdfium_survives_concurrent_access() {
    let sandbox = Sandbox::new("pdfium-threads");
    let pdf = make_pdf(&sandbox, "doc", 2);

    let raster = {
        let pdf = pdf.clone();
        std::thread::spawn(move || {
            (0..12)
                .filter_map(|_| info::render_page(&pdf, None, 1, 96).err())
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
        })
    };
    let text = {
        let pdf = pdf.clone();
        std::thread::spawn(move || {
            (0..12)
                .filter_map(|_| info::page_text_layer(&pdf, None, 1).err())
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
        })
    };

    let mut failures = raster.join().expect("поток растеризации");
    failures.extend(text.join().expect("поток текстового слоя"));
    assert!(
        failures.is_empty(),
        "одновременный доступ к PDFium не должен давать сбоев: {failures:?}"
    );

    // Самое важное: движок не должен остаться отравленным после гонки.
    let doc = pdfium_engine::open(&pdf, None).expect("после гонки движок обязан открывать документы");
    assert_eq!(doc.pages().len(), 2);
}

// ---------------------------------------------------------------------------
// Базовая цепочка
// ---------------------------------------------------------------------------

#[test]
fn images_to_pdf_produces_readable_document() {
    let sandbox = Sandbox::new("images");
    let pdf = make_pdf(&sandbox, "album", 3);

    assert!(pdf.is_file(), "файл должен быть создан");
    assert!(util::file_size(&pdf) > 0, "файл не должен быть пустым");

    // Перечитываем независимо от того, чем создавали.
    let doc = pdfdoc::load(&pdf, None).expect("документ должен открываться");
    assert_eq!(pdfdoc::page_count(&doc), 3);
}

/// Вставляет в JPEG минимальный EXIF с одним полем `Orientation` — как в
/// тесте `geometry::a_photo_arrives_rotated_the_way_the_camera_marked_it`.
fn with_exif_orientation(jpeg: &[u8], value: u16) -> Vec<u8> {
    let mut exif: Vec<u8> = b"Exif\0\0MM\0\x2a".to_vec();
    exif.extend_from_slice(&8u32.to_be_bytes());
    exif.extend_from_slice(&1u16.to_be_bytes());
    exif.extend_from_slice(&0x0112u16.to_be_bytes());
    exif.extend_from_slice(&3u16.to_be_bytes());
    exif.extend_from_slice(&1u32.to_be_bytes());
    exif.extend_from_slice(&value.to_be_bytes());
    exif.extend_from_slice(&0u16.to_be_bytes());
    exif.extend_from_slice(&0u32.to_be_bytes());
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// Снимок с телефона обязан лечь в PDF стоя и тогда, когда его пересжимают.
///
/// Телефон пишет кадр «на боку» и метку EXIF «повернуть на четверть».
/// Пересжатие разбирало картинку через `image::load_from_memory`, а тот метку
/// не применяет: вертикальный снимок приезжал в документ лежащим, и лист A4
/// под ним выбирался альбомным — ориентация считалась по кадру из файла.
#[test]
fn a_phone_photo_stays_upright_when_reencoded() {
    use pdfium_render::prelude::PdfPageObjectsCommon;

    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("exif");

    // Кадр 40×20: левая половина тёмная, правая светлая. Поворот на четверть
    // по часовой делает левый край кадра верхом снимка — так видно не только
    // что картинку повернули, но и в какую сторону.
    let frame = image::RgbImage::from_fn(40, 20, |x, _| {
        image::Rgb(if x < 20 { [30, 30, 30] } else { [230, 230, 230] })
    });
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
        .encode_image(&frame)
        .expect("закодировать JPEG");
    let photo = sandbox.path("снимок.jpg");
    std::fs::write(&photo, with_exif_orientation(&jpeg, 6)).expect("записать снимок");

    let output = sandbox.path("снимок.pdf");
    convert_to::images_to_pdf(
        &[util::path_str(&photo)],
        &convert_to::ImagesToPdfOptions {
            page: convert_to::PagePreset::A4,
            orientation: convert_to::Orientation::Auto,
            jpeg_quality: Some(85),
            ..Default::default()
        },
        &output,
    )
    .expect("собрать PDF");

    // Перечитываем PDFium: он не знает ни про EXIF, ни про наш код.
    let doc = pdfium_engine::open(&output, None).expect("открыть результат");
    let page = doc.pages().get(0).expect("страница");
    let (page_w, page_h) = (page.width().value, page.height().value);
    assert!(page_h > page_w, "лист выбран альбомным: {page_w}×{page_h}");

    let sizes: Vec<(i32, i32)> = page
        .objects()
        .iter()
        .filter_map(|object| {
            let image = object.as_image_object()?;
            Some((image.width().ok()?, image.height().ok()?))
        })
        .collect();
    assert_eq!(sizes, [(20, 40)], "метка EXIF не применена: снимок лежит на боку");

    // Размеры совпали бы и при повороте не в ту сторону — смотрим на лист.
    let rendered = info::render_page_image(&page, 72).expect("нарисовать страницу").to_luma8();
    let column = rendered.width() / 2;
    let top = rendered.get_pixel(column, rendered.height() / 4)[0];
    let bottom = rendered.get_pixel(column, rendered.height() * 3 / 4)[0];
    assert!(
        top < 100 && bottom > 180,
        "снимок повёрнут не в ту сторону: яркость вверху {top}, внизу {bottom}"
    );
}

#[test]
fn merge_preserves_page_order_and_count() {
    let sandbox = Sandbox::new("merge");
    let first = make_pdf(&sandbox, "first", 2);
    let second = make_pdf(&sandbox, "second", 3);
    let output = sandbox.path("merged.pdf");

    let outcome = organize::merge(
        &[source(&first), source(&second)],
        &output,
        &Default::default(),
    )
    .expect("объединение должно проходить");

    assert_eq!(outcome.page_count, 5, "страницы обоих файлов должны сохраниться");

    let doc = pdfdoc::load(&output, None).expect("результат должен открываться");
    assert_eq!(pdfdoc::page_count(&doc), 5);

    // Наследуемые атрибуты обязаны быть закреплены за страницами: без этого
    // после пересборки дерева страницы теряют размер.
    for page_id in pdfdoc::page_ids(&doc) {
        let media = pdfdoc::media_box(&doc, page_id);
        assert!(media.width() > 1.0 && media.height() > 1.0, "страница потеряла размер");
    }
}

#[test]
fn split_creates_expected_number_of_files() {
    let sandbox = Sandbox::new("split");
    let pdf = make_pdf(&sandbox, "book", 5);

    let outcome = organize::split(
        &source(&pdf),
        &organize::SplitMode::EveryN { size: 2 },
        Some(&sandbox.dir),
    )
    .expect("разделение должно проходить");

    // 5 страниц по 2 — это 3 файла: 2 + 2 + 1.
    assert_eq!(outcome.outputs.len(), 3);
    for path in &outcome.outputs {
        assert!(Path::new(path).is_file());
    }
}

#[test]
fn page_selection_round_trip() {
    let sandbox = Sandbox::new("pages");
    let pdf = make_pdf(&sandbox, "doc", 6);

    let extracted = sandbox.path("extracted.pdf");
    let outcome = organize::extract_pages(&source(&pdf), "2-4", &extracted)
        .expect("извлечение должно проходить");
    assert_eq!(outcome.page_count, 3);

    let trimmed = sandbox.path("trimmed.pdf");
    let outcome = organize::delete_pages(&source(&pdf), "1,6", &trimmed)
        .expect("удаление должно проходить");
    assert_eq!(outcome.page_count, 4);
}

#[test]
fn organize_reorders_duplicates_and_drops_pages() {
    let sandbox = Sandbox::new("organize");
    let pdf = make_pdf(&sandbox, "doc", 3);
    let output = sandbox.path("organized.pdf");

    // Порядок 3, 1, 1 — одновременно перестановка, удаление и дублирование.
    let plan = vec![
        organize::PagePlacement { source: 3, rotate: 0 },
        organize::PagePlacement { source: 1, rotate: 90 },
        organize::PagePlacement { source: 1, rotate: 0 },
    ];

    let outcome = organize::organize(&source(&pdf), &plan, &output)
        .expect("перестановка должна проходить");
    assert_eq!(outcome.page_count, 3);

    let doc = pdfdoc::load(&output, None).expect("результат должен открываться");
    let ids = pdfdoc::page_ids(&doc);
    assert_eq!(ids.len(), 3);
    assert_eq!(pdfdoc::page_rotation(&doc, ids[1]), 90, "поворот должен примениться");
}

#[test]
fn organize_inserts_a_blank_sheet_of_the_neighbour_size() {
    let sandbox = Sandbox::new("blank");
    let pdf = make_pdf(&sandbox, "doc", 2);
    let output = sandbox.path("with-blank.pdf");

    // Пустой лист обозначается нулём в поле `source`.
    let plan = vec![
        organize::PagePlacement { source: 1, rotate: 0 },
        organize::PagePlacement { source: 0, rotate: 0 },
        organize::PagePlacement { source: 2, rotate: 0 },
    ];

    let outcome =
        organize::organize(&source(&pdf), &plan, &output).expect("вставка листа должна проходить");
    assert_eq!(outcome.page_count, 3);

    let doc = pdfdoc::load(&output, None).expect("результат должен открываться");
    let ids = pdfdoc::page_ids(&doc);
    assert_eq!(ids.len(), 3);

    // Размер пустого листа берётся у соседа слева — иначе вставка между двумя
    // A4 давала бы лист другого формата, и это было бы видно сразу.
    let neighbour = pdfdoc::display_size(&doc, ids[0]);
    let blank = pdfdoc::display_size(&doc, ids[1]);
    assert!(
        (neighbour.0 - blank.0).abs() < 0.5 && (neighbour.1 - blank.1).abs() < 0.5,
        "пустой лист {blank:?} должен совпадать по размеру с соседом {neighbour:?}"
    );

    // И на нём действительно ничего нет: страница читается, текста нет.
    if pdfium_engine::is_available() {
        let rendered = pdfium_engine::open(&output, None).expect("PDFium должен открыть результат");
        let pages = rendered.pages();
        assert_eq!(pages.len() as usize, 3);
        let text = pages
            .get(1)
            .expect("вторая страница")
            .text()
            .map(|t| t.all().trim().to_string())
            .unwrap_or_default();
        assert!(text.is_empty(), "на пустом листе не должно быть текста, а там «{text}»");
    }
}

// ---------------------------------------------------------------------------
// Текст и шрифты
// ---------------------------------------------------------------------------

#[test]
fn cyrillic_watermark_stays_extractable() {
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка текста пропущена");
        return;
    }

    let sandbox = Sandbox::new("watermark");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let output = sandbox.path("watermarked.pdf");

    let options = edit::WatermarkOptions {
        text: Some("Секретно 2026".into()),
        image_path: None,
        pages: None,
        font_size: 42.0,
        font_family: Some("sans-bold".into()),
        color: "#FF0000".into(),
        opacity: 0.6,
        rotation: 0.0,
        anchor: Default::default(),
        margin: 20.0,
        scale: 0.5,
        tile: false,
        behind: false,
    };

    edit::watermark(&source(&pdf), &options, &output).expect("знак должен наноситься");

    // Главная проверка: кириллица не превратилась в «кракозябры». Читаем текст
    // движком PDFium — тем же, которым его будет читать любая программа.
    let text = info::extract_text(&output, None, None).expect("текст должен извлекаться");
    assert!(
        text.contains("Секретно"),
        "кириллица должна оставаться читаемой, а получили: {text:?}"
    );
}

#[test]
fn page_numbers_are_written_to_every_page() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("numbers");
    let pdf = make_pdf(&sandbox, "doc", 3);
    let output = sandbox.path("numbered.pdf");

    let options = edit::PageNumberOptions {
        format: "Лист {n} из {total}".into(),
        ..Default::default()
    };
    edit::add_page_numbers(&source(&pdf), &options, &output).expect("нумерация должна проходить");

    let text = info::extract_text(&output, None, None).expect("текст должен извлекаться");
    assert!(text.contains("Лист 1 из 3"), "получили: {text:?}");
    assert!(text.contains("Лист 3 из 3"), "получили: {text:?}");
}

#[test]
fn stamps_land_on_the_page() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("stamps");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let output = sandbox.path("stamped.pdf");

    let stamps = edit::StampSet {
        texts: vec![edit::TextStamp {
            page: 1,
            x: 60.0,
            y: 400.0,
            text: "Проверка наложения".into(),
            font_size: 18.0,
            font_family: Some("serif".into()),
            color: "#000080".into(),
            rotation: 0.0,
        }],
        shapes: vec![edit::ShapeStamp {
            page: 1,
            kind: edit::ShapeKind::Ellipse,
            x: 50.0,
            y: 200.0,
            width: 200.0,
            height: 120.0,
            stroke_color: Some("#FF0000".into()),
            fill_color: None,
            line_width: 2.0,
            opacity: 1.0,
        }],
        images: Vec::new(),
    };

    edit::apply_stamps(&source(&pdf), &stamps, &output).expect("правки должны применяться");

    let text = info::extract_text(&output, None, None).expect("текст должен извлекаться");
    assert!(text.contains("Проверка наложения"), "получили: {text:?}");
}

// ---------------------------------------------------------------------------
// Защита
// ---------------------------------------------------------------------------

#[test]
fn encryption_round_trip_with_aes256() {
    let sandbox = Sandbox::new("crypto");
    let pdf = make_pdf(&sandbox, "doc", 2);
    let encrypted = sandbox.path("encrypted.pdf");

    let options = secure::ProtectOptions {
        user_password: "пароль-с-кириллицей".into(),
        owner_password: String::new(),
        algorithm: secure::EncryptionAlgorithm::Aes256,
        permissions: Default::default(),
    };
    secure::protect(&source(&pdf), &options, &encrypted).expect("шифрование должно проходить");

    // Без пароля документ открываться не должен.
    assert!(
        pdfdoc::load(&encrypted, None).is_err(),
        "зашифрованный файл не должен открываться без пароля"
    );

    // С паролем — должен, и содержимое обязано уцелеть.
    let doc = pdfdoc::load(&encrypted, Some("пароль-с-кириллицей"))
        .expect("с верным паролем документ должен открываться");
    assert_eq!(pdfdoc::page_count(&doc), 2);

    // Диагностика должна распознать защиту.
    let protection = secure::inspect(&encrypted, Some("пароль-с-кириллицей"))
        .expect("проверка защиты должна работать");
    assert!(protection.encrypted);
    assert!(protection.needs_password);

    // И снятие защиты должно вернуть свободно читаемый файл.
    let unlocked = sandbox.path("unlocked.pdf");
    let mut with_password = source(&encrypted);
    with_password.password = Some("пароль-с-кириллицей".into());
    secure::unlock(&with_password, &unlocked).expect("снятие защиты должно проходить");

    let doc = pdfdoc::load(&unlocked, None).expect("после снятия пароль не нужен");
    assert_eq!(pdfdoc::page_count(&doc), 2);
}

/// Зашифрованный документ объектными потоками писать нельзя: писатель не
/// шифрует ни сами потоки, ни то, что в них лежит, — получился бы файл, часть
/// содержимого которого читается без пароля. Проверяем, что защищённый файл
/// остался классическим и по-прежнему спрашивает пароль.
#[test]
fn encrypted_document_is_written_without_object_streams() {
    let sandbox = Sandbox::new("crypto-objstm");
    let pdf = make_pdf(&sandbox, "doc", 2);
    let encrypted = sandbox.path("encrypted.pdf");

    let options = secure::ProtectOptions {
        user_password: "пароль-с-кириллицей".into(),
        owner_password: String::new(),
        algorithm: secure::EncryptionAlgorithm::Aes256,
        permissions: Default::default(),
    };
    secure::protect(&source(&pdf), &options, &encrypted).expect("шифрование должно проходить");

    let bytes = std::fs::read(&encrypted).expect("прочитать файл");
    assert!(
        !bytes.windows(7).any(|window| window == b"/ObjStm"),
        "в зашифрованном файле не должно быть объектных потоков"
    );
    assert!(
        bytes.windows(5).any(|window| window == b"xref\n"),
        "у зашифрованного файла должна остаться классическая таблица ссылок"
    );

    // Файл при этом остаётся защищённым.
    assert!(
        pdfdoc::load(&encrypted, None).is_err(),
        "зашифрованный файл не должен открываться без пароля"
    );
    let doc = pdfdoc::load(&encrypted, Some("пароль-с-кириллицей"))
        .expect("с верным паролем документ должен открываться");
    assert_eq!(pdfdoc::page_count(&doc), 2);
}

#[test]
fn owner_restrictions_are_removed_without_owner_password() {
    let sandbox = Sandbox::new("restrictions");
    let pdf = make_pdf(&sandbox, "doc", 2);
    let restricted = sandbox.path("restricted.pdf");

    // Типичный документ «только для чтения»: открывается без пароля, но печать
    // и копирование запрещены паролем владельца.
    let options = secure::ProtectOptions {
        user_password: String::new(),
        owner_password: "владелец".into(),
        algorithm: secure::EncryptionAlgorithm::Aes256,
        permissions: secure::PermissionOptions {
            allow_print: false,
            allow_high_quality_print: false,
            allow_copy: false,
            ..Default::default()
        },
    };
    secure::protect(&source(&pdf), &options, &restricted).expect("защита должна ставиться");

    // На диске файл зашифрован — словарь /Encrypt на месте.
    let before_bytes = std::fs::read(&restricted).expect("зашифрованный файл должен читаться");
    assert!(
        before_bytes.windows(8).any(|window| window == b"/Encrypt"),
        "исходный файл должен быть зашифрован"
    );
    // И он обязан открываться без пароля — иначе это уже другой сценарий.
    pdfdoc::load(&restricted, None).expect("файл должен открываться без пароля");

    // Диагностика обязана распознать такой файл. Тонкость: lopdf расшифровывает
    // его прямо при загрузке пустым паролем, поэтому наивная проверка «есть ли
    // /Encrypt в трейлере» ответила бы «не зашифрован» — и интерфейс спрятал бы
    // операцию именно там, где она нужна.
    let before = secure::inspect(&restricted, None).expect("проверка защиты должна работать");
    assert!(before.encrypted, "файл с ограничениями должен считаться защищённым");
    assert!(!before.needs_password, "пароль на открытие не ставился");
    let permissions = before.permissions.expect("права должны читаться");
    assert!(!permissions.allow_print, "печать должна быть запрещена");
    assert!(!permissions.allow_copy, "копирование должно быть запрещено");

    // Снимаем ограничения, пароль владельца при этом не сообщаем.
    let freed = sandbox.path("freed.pdf");
    secure::remove_restrictions(&source(&restricted), &freed)
        .expect("снятие ограничений должно проходить");

    // Результат перечитываем заново: шифрования не осталось вовсе.
    let after = secure::inspect(&freed, None).expect("проверка защиты должна работать");
    assert!(!after.encrypted, "в готовом файле не должно остаться шифрования");

    let doc = pdfdoc::load(&freed, None).expect("файл должен открываться без пароля");
    assert_eq!(pdfdoc::page_count(&doc), 2, "страницы обязаны уцелеть");

    // И словаря шифрования в файле физически быть не должно: трейлер без
    // `/Encrypt` — признак того, что права сняты, а не просто проигнорированы.
    let bytes = std::fs::read(&freed).expect("готовый файл должен читаться");
    assert!(
        !bytes.windows(8).any(|window| window == b"/Encrypt"),
        "в файле остался словарь шифрования"
    );

    // Страницы должны остаться рисуемыми: снятие прав не трогает содержимое.
    // Проверяем другим движком — тем же, что рисует документ в окне программы.
    if pdfium_engine::is_available() {
        let rendered =
            info::render_page(&freed, None, 1, 72).expect("страница должна отрисоваться");
        assert!(rendered.width() > 0 && rendered.height() > 0);
    }
}

#[test]
fn metadata_shredder_removes_document_info() {
    let sandbox = Sandbox::new("shredder");
    let pdf = make_pdf(&sandbox, "doc", 1);

    // Кладём в документ то, что потом должно исчезнуть.
    {
        let mut doc = pdfdoc::load(&pdf, None).unwrap();
        pdfdoc::set_info_entry(&mut doc, "Author", Some("Иванов И. И.")).unwrap();
        pdfdoc::set_info_entry(&mut doc, "Title", Some("Договор №17")).unwrap();
        pdfdoc::save(&mut doc, &pdf).unwrap();
    }

    let before = info::document_info(&pdf, None).expect("сведения должны читаться");
    assert_eq!(before.author.as_deref(), Some("Иванов И. И."));

    let cleaned = sandbox.path("cleaned.pdf");
    let report = privacy::shred_metadata(&source(&pdf), &Default::default(), &cleaned)
        .expect("очистка должна проходить");
    assert!(!report.removed.is_empty(), "отчёт не должен быть пустым");

    let after = info::document_info(&cleaned, None).expect("сведения должны читаться");
    assert!(after.author.is_none(), "автор должен исчезнуть");
    assert!(after.title.is_none(), "заголовок должен исчезнуть");
}

// Следы, по которым в результате ищется то, что обязано исчезнуть.
const NAMED_FILE: &str = "NAMED-ATTACHMENT-PAYLOAD";
const ANNOT_FILE: &str = "ANNOT-ATTACHMENT-PAYLOAD";
const ASSOCIATED_FILE: &str = "ASSOCIATED-FILE-PAYLOAD";
const NAMES_SCRIPT: &str = "NAMES-TREE-SCRIPT";
const CATALOG_SCRIPT: &str = "CATALOG-AA-SCRIPT";
const LINK_SCRIPT: &str = "LINK-ACTION-SCRIPT";
const PAGE_SCRIPT: &str = "PAGE-AA-SCRIPT";

/// Документ с навигацией через имена, как его пишет LaTeX с hyperref, и со
/// всем, что снимают PDF/A и шредер.
///
/// Ссылка на первой странице и закладка ведут `/Dest (sec2)`, а само
/// назначение лежит в `/Names /Dests` — рядом с вложением и сценарием
/// документа в том же `/Names`. У каталога `/AA` при наличии `/OpenAction`.
/// Вне каталога — то, чего шредер раньше не видел: аннотация-вложение с
/// окном, `/AF` у страницы, `/AA` у страницы и ссылка, у которой первое
/// действие — JavaScript, а следом по `/Next` идёт переход на вторую страницу.
fn make_named_navigation_pdf(sandbox: &Sandbox) -> PathBuf {
    use lopdf::{dictionary, Document, Object, ObjectId, Stream};

    fn embedded(doc: &mut Document, name: &str, payload: &str) -> ObjectId {
        let file = doc.add_object(Stream::new(
            dictionary! { "Type" => "EmbeddedFile" },
            payload.as_bytes().to_vec(),
        ));
        doc.add_object(dictionary! {
            "Type" => "Filespec",
            "F" => Object::string_literal(name),
            "EF" => dictionary! { "F" => file },
        })
    }
    fn script(text: &str) -> lopdf::Dictionary {
        dictionary! {
            "S" => "JavaScript",
            "JS" => Object::string_literal(format!("app.alert('{text}');")),
        }
    }
    fn link(rect: [i64; 4]) -> lopdf::Dictionary {
        dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => rect.iter().map(|v| Object::Integer(*v)).collect::<Vec<_>>(),
            "Border" => vec![0.into(), 0.into(), 0.into()],
        }
    }

    let pdf = make_pdf(sandbox, "навигация", 2);
    let mut doc = pdfdoc::load(&pdf, None).expect("открыть");
    let pages = pdfdoc::page_ids(&doc);
    let (first, second) = (pages[0], pages[1]);
    let to_second = || Object::Array(vec![second.into(), "Fit".into()]);

    let named_file = embedded(&mut doc, "named.txt", NAMED_FILE);
    let names = doc.add_object(dictionary! {
        "Dests" => dictionary! { "Names" => vec![Object::string_literal("sec2"), to_second()] },
        "EmbeddedFiles" => dictionary! {
            "Names" => vec![Object::string_literal("named.txt"), named_file.into()],
        },
        "JavaScript" => dictionary! {
            "Names" => vec![Object::string_literal("init"), script(NAMES_SCRIPT).into()],
        },
    });

    let outlines = doc.new_object_id();
    let bookmark = doc.add_object(dictionary! {
        "Title" => pdfdoc::text_string("Раздел 2"),
        "Parent" => outlines,
        "Dest" => Object::string_literal("sec2"),
    });
    doc.objects.insert(
        outlines,
        Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "First" => bookmark,
            "Last" => bookmark,
            "Count" => 1,
        }),
    );

    let mut named_link = link([50, 700, 250, 730]);
    named_link.set("Dest", Object::string_literal("sec2"));
    let named_link = doc.add_object(named_link);
    let mut script_link = link([50, 600, 250, 630]);
    let mut action = script(LINK_SCRIPT);
    action.set("Next", dictionary! { "S" => "GoTo", "D" => to_second() });
    script_link.set("A", action);
    let script_link = doc.add_object(script_link);

    let attached = embedded(&mut doc, "secret.txt", ANNOT_FILE);
    let attachment = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "FileAttachment",
        "Rect" => vec![300.into(), 700.into(), 320.into(), 720.into()],
        "FS" => attached,
        "Name" => "PushPin",
        "Contents" => pdfdoc::text_string("Вложение"),
    });
    let popup = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Popup",
        "Rect" => vec![320.into(), 620.into(), 470.into(), 720.into()],
        "Parent" => attachment,
    });
    doc.get_dictionary_mut(attachment).expect("вложение").set("Popup", popup);
    let associated = embedded(&mut doc, "associated.xml", ASSOCIATED_FILE);

    let page = doc.get_dictionary_mut(first).expect("страница");
    page.set(
        "Annots",
        vec![named_link.into(), script_link.into(), attachment.into(), popup.into()],
    );
    page.set("AF", vec![associated.into()]);
    page.set("AA", dictionary! { "O" => script(PAGE_SCRIPT) });

    let catalog = doc.catalog_mut().expect("каталог");
    catalog.set("Names", names);
    catalog.set("Outlines", outlines);
    catalog.set("OpenAction", vec![first.into(), "Fit".into()]);
    catalog.set("AA", dictionary! { "WC" => script(CATALOG_SCRIPT) });
    pdfdoc::save(&mut doc, &pdf).expect("сохранить");
    pdf
}

/// Куда ведут ссылки первой страницы и закладки — по PDFium, а не по тому,
/// кто писал. Ссылка, чьё назначение не разрешилось, сюда не попадает.
fn navigation(path: &Path) -> (Vec<u32>, Vec<u32>) {
    use marinpdf_lib::ops::links::LinkTarget;
    let layer = info::page_text_layer(path, None, 1).expect("текстовый слой");
    let links = layer
        .links
        .iter()
        .filter(|link| link.stored)
        .map(|link| match link.target {
            LinkTarget::Page { page, .. } => page,
            ref other => panic!("ссылка ведёт не на страницу: {other:?}"),
        })
        .collect();
    let doc = pdfium_engine::open(path, None).expect("PDFium открывает");
    let bookmarks = doc
        .bookmarks()
        .iter()
        .filter_map(|bookmark| bookmark.destination()?.page_index().ok())
        .map(|index| index as u32 + 1)
        .collect();
    (links, bookmarks)
}

/// Вложения, которые видит PDFium: в дереве имён и аннотациями на первой
/// странице.
fn attachments_seen_by_pdfium(path: &Path) -> (usize, usize) {
    use pdfium_render::prelude::PdfPageAnnotationType;
    let doc = pdfium_engine::open(path, None).expect("PDFium открывает");
    let page = doc.pages().get(0).expect("первая страница");
    let annotations = page
        .annotations()
        .iter()
        .filter(|a| a.annotation_type() == PdfPageAnnotationType::FileAttachment)
        .count();
    (doc.attachments().len() as usize, annotations)
}

/// Шредер снимает вложения и сценарии везде, где они бывают, а навигация
/// через имена остаётся. Раньше он удалял `/Names` целиком — вместе с
/// назначениями, на которых у файлов из LaTeX держатся все ссылки и
/// закладки, — а вне каталога не смотрел вовсе: файл из аннотации, `/AF` и
/// JavaScript ссылки уходили в результат байт в байт.
#[test]
fn shredder_strips_attachments_and_scripts_everywhere_but_keeps_named_destinations() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("shredder-active");
    let pdf = make_named_navigation_pdf(&sandbox);
    // Файл собран верно: имя разрешается, вложения видны, а ссылка с
    // JavaScript во главе цепочки никуда не ведёт.
    assert_eq!(navigation(&pdf), (vec![2], vec![2]));
    assert_eq!(attachments_seen_by_pdfium(&pdf), (1, 1));

    let cleaned = sandbox.path("cleaned.pdf");
    let report = privacy::shred_metadata(&source(&pdf), &Default::default(), &cleaned)
        .expect("очистка должна проходить");

    assert_eq!(
        navigation(&cleaned),
        (vec![2, 2], vec![2]),
        "назначения обязаны уцелеть, а ссылка с JavaScript — стать переходом из `/Next`"
    );
    assert_eq!(attachments_seen_by_pdfium(&cleaned), (0, 0));
    for secret in [
        NAMED_FILE,
        ANNOT_FILE,
        ASSOCIATED_FILE,
        NAMES_SCRIPT,
        CATALOG_SCRIPT,
        LINK_SCRIPT,
        PAGE_SCRIPT,
    ] {
        let traces = traces_of(&cleaned, secret);
        assert!(traces.is_empty(), "{secret} остался: {traces:?}");
    }

    // Окно вложения ушло вместе с ним; ссылки остались.
    let doc = pdfdoc::load(&cleaned, None).expect("результат открывается");
    let page = doc.get_dictionary(pdfdoc::page_ids(&doc)[0]).expect("страница");
    let annots = page.get(b"Annots").and_then(lopdf::Object::as_array).map(Vec::len);
    assert_eq!(annots.ok(), Some(2));
    assert!(!page.has(b"AA") && !page.has(b"AF"));

    let active = report
        .removed
        .iter()
        .find(|line| line.starts_with("Активное содержимое"))
        .expect("отчёт называет снятое");
    for expected in [
        "вложенные файлы документа",
        "сценарии JavaScript документа",
        "действие при открытии",
        "дополнительные действия документа",
        "аннотации-вложения: 1",
        "связанные файлы (/AF): 1",
        "действия JavaScript, запуска и внешних файлов: 1",
        "(/AA): 1",
    ] {
        assert!(active.contains(expected), "в отчёте нет «{expected}»: {active}");
    }
    assert!(!active.contains("прочие встроенные файлы"), "{active}");

    // Проверка перед очисткой видит вложения и вне каталога, а после — нет.
    assert!(privacy::audit(&source(&pdf)).expect("проверка").has_attachments);
    assert!(!privacy::audit(&source(&cleaned)).expect("проверка").has_attachments);
}

#[test]
fn redaction_physically_removes_text() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("redact");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let with_text = sandbox.path("with-text.pdf");

    // Кладём на страницу заведомо чувствительные данные.
    let stamps = edit::StampSet {
        texts: vec![
            edit::TextStamp {
                page: 1,
                x: 40.0,
                y: 600.0,
                text: "Обычный текст документа".into(),
                font_size: 14.0,
                font_family: None,
                color: "#000000".into(),
                rotation: 0.0,
            },
            edit::TextStamp {
                page: 1,
                x: 40.0,
                y: 560.0,
                text: "email: ivanov@example.com".into(),
                font_size: 14.0,
                font_family: None,
                color: "#000000".into(),
                rotation: 0.0,
            },
        ],
        shapes: Vec::new(),
        images: Vec::new(),
    };
    edit::apply_stamps(&source(&pdf), &stamps, &with_text).expect("подготовка страницы");

    let text = info::extract_text(&with_text, None, None).unwrap();
    assert!(text.contains("ivanov@example.com"), "подготовка не удалась: {text:?}");

    // Прячем адрес электронной почты.
    let options = privacy::RedactOptions {
        presets: vec![privacy::PiiPreset::Email],
        ..Default::default()
    };

    let hits = privacy::scan(&source(&with_text), &options).expect("поиск должен работать");
    assert!(!hits.hits.is_empty(), "адрес должен находиться");

    let redacted = sandbox.path("redacted.pdf");
    privacy::redact(&source(&with_text), &options, &redacted).expect("анонимизация должна проходить");

    // Ключевая проверка: текста больше нет в файле, а не просто закрашен.
    let after = info::extract_text(&redacted, None, None).unwrap();
    assert!(
        !after.contains("ivanov@example.com"),
        "адрес обязан исчезнуть из текстового слоя, а получили: {after:?}"
    );
}

// ---------------------------------------------------------------------------
// Оптимизация и конвертация
// ---------------------------------------------------------------------------

#[test]
fn compression_reduces_size_of_image_heavy_document() {
    let sandbox = Sandbox::new("compress");
    let pdf = make_pdf(&sandbox, "scan", 2);
    let output = sandbox.path("compressed.pdf");

    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Extreme,
        ..Default::default()
    };
    let report = optimize::compress(&source(&pdf), &options, &output)
        .expect("сжатие должно проходить");

    assert!(report.compressed_size > 0);
    assert!(
        report.compressed_size < report.original_size,
        "документ из картинок обязан ужиматься: было {}, стало {}",
        report.original_size,
        report.compressed_size
    );

    // И остаться читаемым.
    let doc = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    assert_eq!(pdfdoc::page_count(&doc), 2);
}

/// JPEG, который декодер прочёл бы мусором, сжатие обязано оставить как есть.
///
/// zune-jpeg — декодер внутри `image` — читает последовательный JPEG с
/// раздельными сканами и вертикальным прореживанием цветности неверно и **без
/// ошибки** (подробно — в `imaging::jpeg_misread_by_zune`). Сжатие пережало бы
/// этот мусор и подменило им картинку, ни о чём не предупредив.
///
/// Обе картинки по 16 точек нарисованы на десятую дюйма, то есть в 160 dpi, и
/// уровень «экстремальный» (96 dpi) обязан их уменьшить. Мельче десятой дюйма
/// рисовать бесполезно: сжатие считает такой размер ненадёжным и берёт
/// десятую. Соседка с обычной раскладкой доказывает, что
/// пережатие здесь действительно срабатывает: без неё тест прошёл бы и там,
/// где до картинки просто не дошло дело.
#[test]
fn compression_leaves_alone_a_jpeg_it_cannot_read() {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Document, Object, Stream};

    const MISREAD: &[u8] = include_bytes!("jpeg_fixture/420-separate-scans.jpg");
    const ORDINARY: &[u8] = include_bytes!("jpeg_fixture/420-single-scan.jpg");

    let sandbox = Sandbox::new("compress-misread");
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let jpeg = |bytes: &[u8]| {
        Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 16,
                "Height" => 16,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            bytes.to_vec(),
        )
    };
    let misread_id = doc.add_object(jpeg(MISREAD));
    let ordinary_id = doc.add_object(jpeg(ORDINARY));
    let resources_id = doc.add_object(dictionary! {
        "XObject" => dictionary! { "Im0" => misread_id, "Im1" => ordinary_id },
    });

    // Десятая дюйма — 7,2 пункта.
    let side = 7.2f32;
    let draw = |name: &str, x: f32| {
        vec![
            Operation::new("q", vec![]),
            Operation::new(
                "cm",
                vec![side.into(), 0.into(), 0.into(), side.into(), x.into(), 700.into()],
            ),
            Operation::new("Do", vec![Object::Name(name.as_bytes().to_vec())]),
            Operation::new("Q", vec![]),
        ]
    };
    let mut ops = draw("Im0", 100.0);
    ops.extend(draw("Im1", 200.0));
    let content = Content { operations: ops }.encode().expect("собрать поток");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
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
    let pdf = sandbox.path("two-jpegs.pdf");
    doc.save(&pdf).expect("записать PDF");

    let output = sandbox.path("compressed.pdf");
    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Extreme,
        ..Default::default()
    };
    let report = optimize::compress(&source(&pdf), &options, &output)
        .expect("сжатие должно проходить");
    assert_eq!(report.images_processed, 1, "пережата должна быть одна картинка");
    assert_eq!(report.images_skipped, 1, "одна картинка должна остаться как есть");

    // Номера объектов после сжатия другие, поэтому картинки ищем по типу.
    let result = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    let images: Vec<&Stream> = result
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| {
            stream.dict.get(b"Subtype").and_then(|o| o.as_name()).ok() == Some(b"Image".as_slice())
        })
        .collect();
    assert_eq!(images.len(), 2);
    assert!(
        images.iter().any(|s| s.content == MISREAD),
        "JPEG с раздельными сканами должен остаться байт в байт"
    );
    assert!(
        images.iter().any(|s| s.dict.get(b"Width").and_then(|o| o.as_i64()).ok() == Some(10)),
        "обычный JPEG должен уменьшиться до 96 dpi, то есть до 10 точек"
    );
}

/// «Удалить метаданные» обязано снимать все три места, где они лежат.
///
/// Галочка в компрессоре называется «Удалить метаданные и миниатюры страниц»
/// и включена по умолчанию, — но снимала она только `/Thumb`. Автор, заголовок
/// и поток XMP оставались в файле: человек жмёт галочку и отправляет документ
/// с чужим именем.
///
/// Проверка — по содержимому готового файла, а не по словарю: снятый, но
/// оставшийся сиротой объект тоже пишется в файл, и только чтение объектов
/// готового документа это покажет.
#[test]
fn compression_strips_metadata_when_asked() {
    use lopdf::{dictionary, Document, Object, Stream};

    let sandbox = Sandbox::new("compress-metadata");
    let mut doc = Document::with_version("1.7");

    // Сведения о документе: словарь в трейлере.
    let info_id = doc.add_object(dictionary! {
        "Title" => "Секретный отчёт",
        "Author" => "Иванов Иван Иванович",
    });
    doc.trailer.set("Info", info_id);

    // Поток XMP: он прикреплён к каталогу.
    let xmp_id = doc.add_object(Stream::new(
        dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
        // Строка, а не байтовый литерал: в байтовом кириллица недопустима.
        "<?xpacket?>секретный XMP".as_bytes().to_vec(),
    ));

    // Приватные данные программ.
    let piece_id = doc.add_object(dictionary! { "Private" => "секретные структуры" });

    // Миниатюра страницы.
    let thumb_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 1,
            "Height" => 1,
        },
        "миниатюра".as_bytes().to_vec(),
    ));

    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, b"q Q".to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! {},
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Thumb" => thumb_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "Metadata" => xmp_id,
        "PieceInfo" => piece_id,
    });
    doc.trailer.set("Root", catalog_id);

    let pdf = sandbox.path("with-metadata.pdf");
    doc.save(&pdf).expect("записать PDF");

    let output = sandbox.path("compressed.pdf");
    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Strong,
        strip_metadata: true,
        ..Default::default()
    };
    let report = optimize::compress(&source(&pdf), &options, &output)
        .expect("сжатие должно проходить");

    // Сведения о документе — словарь, он пишется в файл как есть.
    let bytes = std::fs::read(&output).expect("прочитать результат");
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        !text.contains("Иванов"),
        "автор обязан исчезнуть из файла, а не просто из словаря"
    );

    let result = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    assert!(
        pdfdoc::info_dict(&result).is_empty(),
        "сведения о документе должны быть сняты"
    );

    // И ни одного объекта с метаданными в файле быть не должно — иначе они
    // уедут в следующий документ, который этот файл склеит.
    for (id, object) in &result.objects {
        let leftover = match object {
            Object::Dictionary(dict) => {
                dict.get(b"Metadata").is_ok() || dict.get(b"PieceInfo").is_ok()
            }
            Object::Stream(stream) => {
                stream.dict.get(b"Type").and_then(|o| o.as_name()).ok() == Some(b"Metadata".as_slice())
            }
            _ => false,
        };
        assert!(!leftover, "объект {id:?} с метаданными остался в файле");
    }

    // Миниатюра страницы снята, а сам лист на месте.
    assert_eq!(pdfdoc::page_count(&result), 1, "страница должна остаться");

    // И отчёт говорит человеку, что именно снято.
    assert!(
        report
            .outcome
            .notes
            .iter()
            .any(|note| note.contains("Сведения о документе")),
        "отчёт должен называть снятые сведения: {:?}",
        report.outcome.notes
    );
}

// Дальше — сжатие глазами того, кто смотрит на страницу. Каждая фикстура
// собирается здесь же, а после сжатия сверяется дважды: отрисовкой PDFium до и
// после и словарём картинки. Картинки — плавные градиенты: JPEG их почти не
// трогает, и разница отрисовок остаётся в единицах, а негатив, чужой цвет или
// сломанная маска дают десятки. Найти картинку после сжатия помогает ключ
// `/Tag`: номера объектов сжатие меняет, а незнакомые ключи словаря оставляет.


/// Горизонтальный градиент в `components` каналах, без перехода через 255.
fn gradient(width: u32, height: u32, components: u32, shift: u8) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width * height * components) as usize);
    for _ in 0..height {
        for x in 0..width {
            let base = 30 + x * 160 / width;
            for channel in 0..components {
                raw.push((base + channel * 20 + shift as u32).min(255) as u8);
            }
        }
    }
    raw
}

/// Картинка-поток со сжатием Flate и меткой `/Tag`.
fn flate_image(tag: &str, width: u32, height: u32, space: lopdf::Object, raw: Vec<u8>) -> lopdf::Stream {
    use lopdf::dictionary;
    let mut stream = lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => width as i64,
            "Height" => height as i64,
            "ColorSpace" => space,
            "BitsPerComponent" => 8,
            "Tag" => lopdf::Object::Name(tag.as_bytes().to_vec()),
        },
        raw,
    );
    stream.compress().expect("сжать картинку");
    stream
}

/// Дописывает к объектам `doc` страницу A4 с этими ресурсами и потоком и
/// сохраняет документ.
fn save_one_page(
    mut doc: lopdf::Document,
    resources: lopdf::Dictionary,
    content: &str,
    annots: Vec<lopdf::Object>,
    path: &Path,
) {
    use lopdf::{dictionary, Object, Stream};
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
    let mut page = dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    };
    if !annots.is_empty() {
        page.set("Annots", annots);
    }
    let page_id = doc.add_object(page);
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
    doc.save(path).expect("записать PDF");
}

/// Сжатие уровнем «сильное»: 150 dpi, качество 68.
fn compress_strong(input: &Path, output: &Path) -> optimize::CompressReport {
    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Strong,
        ..Default::default()
    };
    optimize::compress(&source(input), &options, output).expect("сжатие должно проходить")
}

fn tagged_image<'a>(doc: &'a lopdf::Document, tag: &str) -> &'a lopdf::Stream {
    doc.objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .find(|stream| stream.dict.get(b"Tag").and_then(|o| o.as_name()).ok() == Some(tag.as_bytes()))
        .unwrap_or_else(|| panic!("картинка {tag} пропала из документа"))
}

fn integer_of(stream: &lopdf::Stream, key: &[u8]) -> i64 {
    stream.dict.get(key).and_then(|o| o.as_i64()).unwrap_or(-1)
}

/// Первая страница глазами PDFium в 72 dpi: пиксель равен пункту.
fn render_first_page(path: &Path) -> image::RgbImage {
    let doc = pdfium_engine::open(path, None).expect("открыть документ");
    let page = doc.pages().get(0).expect("страница");
    info::render_page_image(&page, 72).expect("нарисовать страницу").to_rgb8()
}

/// Средний цвет области; область — в пунктах от левого верхнего угла.
fn mean_colour(image: &image::RgbImage, left: u32, top: u32, width: u32, height: u32) -> [f64; 3] {
    let mut sum = [0f64; 3];
    for y in top..top + height {
        for x in left..left + width {
            let pixel = image.get_pixel(x, y);
            for channel in 0..3 {
                sum[channel] += pixel[channel] as f64;
            }
        }
    }
    sum.map(|value| value / (width * height) as f64)
}

/// Средняя по пикселям и каналам разница двух отрисовок в области.
fn region_difference(
    before: &image::RgbImage,
    after: &image::RgbImage,
    left: u32,
    top: u32,
    width: u32,
    height: u32,
) -> f64 {
    let mut sum = 0f64;
    for y in top..top + height {
        for x in left..left + width {
            let (a, b) = (before.get_pixel(x, y), after.get_pixel(x, y));
            for channel in 0..3 {
                sum += (a[channel] as f64 - b[channel] as f64).abs();
            }
        }
    }
    sum / (width * height * 3) as f64
}

/// Картинка внутри формы меряется через матрицу формы, а не наугад.
///
/// Скан во весь лист, 2480 точек на 595 пунктов, — это 300 dpi, и «сильное»
/// сжатие обязано свести его к 150, то есть к 1240 точкам. Нарисован он
/// формой с `/Matrix [2 0 0 2 0 0]`: внутри формы картинка шириной 297,5,
/// на странице — 595. Без обхода форм сжатие не видит размера вовсе и берёт
/// «шесть дюймов» — 900 точек, около 109 dpi на бумаге; без матрицы формы
/// решило бы, что лист вдвое уже, — 620.
#[test]
fn compression_measures_an_image_inside_a_form_through_its_matrix() {
    use lopdf::{dictionary, Document, Stream};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("compress-form");
    let mut doc = Document::with_version("1.7");
    let scan = doc.add_object(flate_image("Scan", 2480, 200, "DeviceRGB".into(), gradient(2480, 200, 3, 0)));
    let form = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 297.5f32.into(), 421.into()],
            "Matrix" => vec![2.into(), 0.into(), 0.into(), 2.into(), 0.into(), 0.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im" => scan } },
        },
        b"q 297.5 0 0 24 0 200 cm /Im Do Q".to_vec(),
    ));
    let pdf = sandbox.path("form.pdf");
    save_one_page(
        doc,
        dictionary! { "XObject" => dictionary! { "Fm" => form } },
        "q /Fm Do Q",
        Vec::new(),
        &pdf,
    );

    let output = sandbox.path("compressed.pdf");
    compress_strong(&pdf, &output);
    let result = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    let width = integer_of(tagged_image(&result, "Scan"), b"Width");
    assert!(
        (1239..=1241).contains(&width),
        "скан во весь лист внутри формы должен стать 1240 точек (150 dpi), а стал {width}"
    );

    // Картинка на странице занимает пункты 400–448 снизу.
    let (before, after) = (render_first_page(&pdf), render_first_page(&output));
    let difference = region_difference(&before, &after, 0, 394, 595, 48);
    assert!(difference < 6.0, "отрисовка скана разошлась на {difference:.1} на канал");
}

/// Картинку, размер которой на бумаге не измерен, сжатие оставляет как есть.
///
/// Обход потоков страницы и форм не заходит во внешний вид аннотаций и в
/// узоры: картинка аннотации нарисована во весь лист, а сжатие о ней знает
/// только то, что она есть. Картинка узора хуже: она же нарисована и прямо на
/// странице, но в дюйм шириной — и по этому дюйму её свели бы к 150 точкам,
/// а узор во весь лист рисовал бы мыло. Контрольная картинка рядом доказывает,
/// что сжатие здесь вообще работает.
#[test]
fn compression_leaves_alone_an_image_it_cannot_measure() {
    use lopdf::{dictionary, Document, Object, Stream};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("compress-unmeasured");
    let mut doc = Document::with_version("1.7");
    let stamp = doc.add_object(flate_image("Stamp", 2480, 200, "DeviceRGB".into(), gradient(2480, 200, 3, 10)));
    let tile = doc.add_object(flate_image("Tile", 2480, 200, "DeviceRGB".into(), gradient(2480, 200, 3, 20)));
    let control = doc.add_object(flate_image("Control", 2480, 200, "DeviceRGB".into(), gradient(2480, 200, 3, 0)));

    let appearance = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 595.into(), 48.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im" => stamp } },
        },
        b"q 595 0 0 48 0 0 cm /Im Do Q".to_vec(),
    ));
    let annotation = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Stamp",
        "Rect" => vec![0.into(), 600.into(), 595.into(), 648.into()],
        "F" => 4,
        "AP" => dictionary! { "N" => appearance },
    });
    let pattern = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern",
            "PatternType" => 1,
            "PaintType" => 1,
            "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 595.into(), 48.into()],
            "XStep" => 595,
            "YStep" => 48,
            "Matrix" => vec![1.into(), 0.into(), 0.into(), 1.into(), 0.into(), 698.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im" => tile } },
        },
        b"q 595 0 0 48 0 0 cm /Im Do Q".to_vec(),
    ));
    let pdf = sandbox.path("unmeasured.pdf");
    save_one_page(
        doc,
        dictionary! {
            "XObject" => dictionary! { "Tile" => tile, "Control" => control },
            "Pattern" => dictionary! { "P0" => pattern },
        },
        "q 72 0 0 6 100 500 cm /Tile Do Q \
         q /Pattern cs /P0 scn 0 698 595 48 re f Q \
         q 595 0 0 48 0 400 cm /Control Do Q",
        vec![Object::Reference(annotation)],
        &pdf,
    );

    let output = sandbox.path("compressed.pdf");
    compress_strong(&pdf, &output);
    let result = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    for tag in ["Stamp", "Tile"] {
        let width = integer_of(tagged_image(&result, tag), b"Width");
        assert_eq!(width, 2480, "картинку {tag} сжатие измерить не может и трогать не должно");
    }
    let width = integer_of(tagged_image(&result, "Control"), b"Width");
    assert!((1239..=1241).contains(&width), "контрольная картинка должна стать 1240 точек, а стала {width}");

    let (before, after) = (render_first_page(&pdf), render_first_page(&output));
    for (what, top) in [("аннотация", 194), ("узор", 96), ("контроль", 394)] {
        let difference = region_difference(&before, &after, 0, top, 595, 48);
        assert!(difference < 6.0, "{what}: отрисовка разошлась на {difference:.1} на канал");
    }
}

/// Мягкая маска остаётся серой, в каком бы порядке ни лежали объекты.
///
/// Маска — тоже поток `/Subtype /Image`, и перебор всех картинок брал её в
/// пережатие наравне с остальными: в RGB и JPEG, хотя маска обязана быть
/// `DeviceGray`. Чем кончится, зависело от порядка объектов. Здесь три случая:
/// маска раньше своей картинки, позже неё и маска, которую страница рисует ещё
/// и сама по себе — в два дюйма, то есть мельче, чем нужно её картинке.
#[test]
fn compression_keeps_soft_masks_grey() {
    use lopdf::{dictionary, Document, Object};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("compress-smask");
    let mut doc = Document::with_version("1.7");
    let image = |tag: &str, shift: u8| flate_image(tag, 2480, 200, "DeviceRGB".into(), gradient(2480, 200, 3, shift));
    let mask = |tag: &str| flate_image(tag, 2480, 200, "DeviceGray".into(), gradient(2480, 200, 1, 40));

    // Маска раньше картинки.
    let mask_a = doc.add_object(mask("MaskA"));
    let mut a = image("A", 0);
    a.dict.set("SMask", mask_a);
    let a = doc.add_object(a);
    // Маска позже картинки.
    let b_id = doc.new_object_id();
    let mask_b = doc.add_object(mask("MaskB"));
    let mut b = image("B", 10);
    b.dict.set("SMask", mask_b);
    doc.objects.insert(b_id, Object::Stream(b));
    // Маска позже картинки и нарисована сама.
    let c_id = doc.new_object_id();
    let mask_c = doc.add_object(mask("MaskC"));
    let mut c = image("C", 20);
    c.dict.set("SMask", mask_c);
    doc.objects.insert(c_id, Object::Stream(c));

    let pdf = sandbox.path("masks.pdf");
    save_one_page(
        doc,
        dictionary! {
            "XObject" => dictionary! { "A" => a, "B" => b_id, "C" => c_id, "MC" => mask_c },
        },
        "q 595 0 0 48 0 700 cm /A Do Q \
         q 595 0 0 48 0 600 cm /B Do Q \
         q 595 0 0 48 0 500 cm /C Do Q \
         q 144 0 0 12 0 400 cm /MC Do Q",
        Vec::new(),
        &pdf,
    );

    let output = sandbox.path("compressed.pdf");
    compress_strong(&pdf, &output);
    let result = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    for tag in ["A", "B", "C"] {
        let owner = tagged_image(&result, tag);
        let mask_id = owner.dict.get(b"SMask").and_then(|o| o.as_reference()).expect("маска на месте");
        let mask = result.get_object(mask_id).and_then(|o| o.as_stream()).expect("маска — поток");
        let space = mask.dict.get(b"ColorSpace").and_then(|o| o.as_name()).ok();
        assert_eq!(space, Some(b"DeviceGray".as_slice()), "маска картинки {tag} обязана быть серой");
        let filters: Vec<Vec<u8>> = mask.filters().unwrap_or_default().into_iter().map(<[u8]>::to_vec).collect();
        assert!(
            !filters.iter().any(|f| f == b"DCTDecode"),
            "маска картинки {tag} не должна уходить в JPEG"
        );
        assert_eq!(integer_of(mask, b"BitsPerComponent"), 8);
    }

    let (before, after) = (render_first_page(&pdf), render_first_page(&output));
    for (what, top) in [("A", 94), ("B", 194), ("C", 294), ("маска C сама по себе", 430)] {
        let height = if top == 430 { 12 } else { 48 };
        let width = if top == 430 { 144 } else { 595 };
        let difference = region_difference(&before, &after, 0, top, width, height);
        assert!(difference < 6.0, "{what}: отрисовка разошлась на {difference:.1} на канал");
    }
}

/// Инвертирующий `/Decode` переживает сжатие.
///
/// Раскодирование отдавало отсчёты как они лежат в потоке, а запись снимала
/// `/Decode` — серая картинка с `[1 0]` выходила негативом.
#[test]
fn compression_honours_an_inverting_decode_array() {
    use lopdf::{dictionary, Document, Object};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("compress-decode");
    let mut doc = Document::with_version("1.7");
    let mut negative = flate_image("Negative", 2480, 200, "DeviceGray".into(), gradient(2480, 200, 1, 0));
    negative.dict.set("Decode", vec![Object::Integer(1), Object::Integer(0)]);
    let negative = doc.add_object(negative);
    let pdf = sandbox.path("decode.pdf");
    save_one_page(
        doc,
        dictionary! { "XObject" => dictionary! { "Im" => negative } },
        "q 595 0 0 48 0 400 cm /Im Do Q",
        Vec::new(),
        &pdf,
    );

    let output = sandbox.path("compressed.pdf");
    compress_strong(&pdf, &output);
    let (before, after) = (render_first_page(&pdf), render_first_page(&output));
    let difference = region_difference(&before, &after, 0, 394, 595, 48);
    assert!(difference < 6.0, "картинка с /Decode [1 0] разошлась на {difference:.1} на канал");
}

/// CMYK-JPEG после сжатия того же цвета, что до него.
///
/// Обе фикстуры записаны кодировщиком JPEG из WIC (`JpegBitmapEncoder` с
/// `PixelFormats.Cmyk32`): четыре полосы — голубая, пурпурная, серая (K = 50 %)
/// и белая. Кодировщик хранит CMYK по соглашению Adobe, инвертированным, и
/// пишет маркер APP14. `cmyk-inverted.jpg` — такой файл из прямых значений: в
/// PDF ему нужен `/Decode [1 0 1 0 1 0 1 0]`, так его встраивает и сама сборка
/// PDF из картинок (`imaging::embed_bytes`). `cmyk-direct.jpg` — из уже
/// инвертированных значений, то есть лежит как есть и `/Decode` не требует;
/// так пишет CMYK, например, Ghostscript.
///
/// Нарисованы обе в два дюйма шириной, 256 dpi, — «сильное» сжатие обязано их
/// уменьшить. Сверяется средний цвет середины каждой полосы.
#[test]
fn compression_keeps_the_colours_of_a_cmyk_jpeg() {
    use lopdf::{dictionary, Document, Object, Stream};
    const INVERTED: &[u8] = include_bytes!("jpeg_fixture/cmyk-inverted.jpg");
    const DIRECT: &[u8] = include_bytes!("jpeg_fixture/cmyk-direct.jpg");
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("compress-cmyk");
    let mut doc = Document::with_version("1.7");
    let jpeg = |tag: &str, bytes: &[u8], inverted: bool| {
        let mut dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 512,
            "Height" => 64,
            "ColorSpace" => "DeviceCMYK",
            "BitsPerComponent" => 8,
            "Filter" => "DCTDecode",
            "Tag" => Object::Name(tag.as_bytes().to_vec()),
        };
        if inverted {
            dict.set("Decode", [1, 0, 1, 0, 1, 0, 1, 0].map(Object::Integer).to_vec());
        }
        Stream::new(dict, bytes.to_vec())
    };
    let inverted = doc.add_object(jpeg("Inverted", INVERTED, true));
    let direct = doc.add_object(jpeg("Direct", DIRECT, false));
    let pdf = sandbox.path("cmyk.pdf");
    save_one_page(
        doc,
        dictionary! { "XObject" => dictionary! { "Inv" => inverted, "Dir" => direct } },
        "q 144 0 0 18 100 600 cm /Inv Do Q q 144 0 0 18 100 500 cm /Dir Do Q",
        Vec::new(),
        &pdf,
    );

    let output = sandbox.path("compressed.pdf");
    compress_strong(&pdf, &output);
    let (before, after) = (render_first_page(&pdf), render_first_page(&output));
    for (what, image_top) in [("инвертированный с /Decode", 224), ("прямой без /Decode", 324)] {
        for (band, name) in ["голубая", "пурпурная", "серая", "белая"].iter().enumerate() {
            let left = 100 + 36 * band as u32 + 10;
            let was = mean_colour(&before, left, image_top + 5, 16, 8);
            let now = mean_colour(&after, left, image_top + 5, 16, 8);
            let worst = (0..3).map(|c| (was[c] - now[c]).abs()).fold(0f64, f64::max);
            assert!(
                worst < 16.0,
                "{what}, {name} полоса: было {was:.0?}, стало {now:.0?}"
            );
        }
    }
}

/// Картинка в `ICCBased` сжимается, как в устройственном пространстве.
///
/// Разбор знал только имя пространства и на массиве `[/ICCBased …]` сдавался
/// молча, а так описаны картинки почти всех современных программ. Число
/// каналов лежит в `/N` профиля; профиль при этом остаётся на месте — отсчёты
/// после уменьшения остаются в его пространстве, и цвет не съезжает даже у
/// профиля шире sRGB.
#[test]
fn compression_reads_an_icc_based_image() {
    use lopdf::{dictionary, Document, Object, Stream};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("compress-icc");
    let mut doc = Document::with_version("1.7");
    let mut profile = Stream::new(
        dictionary! { "N" => 3, "Alternate" => "DeviceRGB" },
        marinpdf_lib::icc::srgb_profile(),
    );
    profile.compress().expect("сжать профиль");
    let profile = doc.add_object(profile);
    let space = Object::Array(vec![Object::Name(b"ICCBased".to_vec()), Object::Reference(profile)]);
    let photo = doc.add_object(flate_image("Photo", 2480, 200, space, gradient(2480, 200, 3, 0)));
    let pdf = sandbox.path("icc.pdf");
    save_one_page(
        doc,
        dictionary! { "XObject" => dictionary! { "Im" => photo } },
        "q 595 0 0 48 0 400 cm /Im Do Q",
        Vec::new(),
        &pdf,
    );

    let output = sandbox.path("compressed.pdf");
    compress_strong(&pdf, &output);
    let result = pdfdoc::load(&output, None).expect("сжатый файл должен открываться");
    let photo = tagged_image(&result, "Photo");
    let width = integer_of(photo, b"Width");
    assert!((1239..=1241).contains(&width), "картинка в ICCBased должна стать 1240 точек, а стала {width}");
    let space = photo.dict.get(b"ColorSpace").and_then(|o| o.as_array()).expect("пространство — массив");
    assert_eq!(space.first().and_then(|o| o.as_name().ok()), Some(b"ICCBased".as_slice()));

    let (before, after) = (render_first_page(&pdf), render_first_page(&output));
    let difference = region_difference(&before, &after, 0, 394, 595, 48);
    assert!(difference < 6.0, "картинка в ICCBased разошлась на {difference:.1} на канал");
}

#[test]
fn repair_rebuilds_document() {
    let sandbox = Sandbox::new("repair");
    let pdf = make_pdf(&sandbox, "doc", 2);
    let output = sandbox.path("repaired.pdf");

    let report = optimize::repair(&source(&pdf), &output).expect("восстановление должно проходить");
    assert_eq!(report.recovered_pages, 2);
    assert!(!report.strategy.is_empty());
}

#[test]
fn export_to_images_and_back() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("export");
    let pdf = make_pdf(&sandbox, "doc", 2);

    let outcome = convert_from::to_images(
        &source(&pdf),
        &convert_from::ToImagesOptions {
            dpi: 96,
            ..Default::default()
        },
        Some(&sandbox.dir),
    )
    .expect("экспорт в картинки должен проходить");

    assert_eq!(outcome.outputs.len(), 2);
    for path in &outcome.outputs {
        let image = image::open(path).expect("картинка должна читаться");
        assert!(image.width() > 100 && image.height() > 100);
    }
}

#[test]
fn office_formats_are_valid_zip_archives() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("ooxml");
    let pdf = make_pdf(&sandbox, "doc", 1);

    // Документ Word.
    let docx = sandbox.path("out.docx");
    convert_from::to_docx(&source(&pdf), &Default::default(), &docx)
        .expect("экспорт в Word должен проходить");
    assert_zip_contains(&docx, &["[Content_Types].xml", "word/document.xml"]);

    // Презентация.
    let pptx = sandbox.path("out.pptx");
    convert_from::to_pptx(
        &source(&pdf),
        &convert_from::ToPptxOptions {
            dpi: 96,
            ..Default::default()
        },
        &pptx,
    )
    .expect("экспорт в презентацию должен проходить");
    assert_zip_contains(
        &pptx,
        &[
            "[Content_Types].xml",
            "ppt/presentation.xml",
            "ppt/slides/slide1.xml",
            "ppt/media/image1.png",
        ],
    );
}

/// Проверяет, что архив открывается и содержит обязательные части.
fn assert_zip_contains(path: &Path, required: &[&str]) {
    let file = std::fs::File::open(path).expect("архив должен открываться");
    let mut archive = zip::ZipArchive::new(file).expect("файл должен быть корректным zip");
    let names: Vec<String> = (0..archive.len())
        .map(|i| {
            archive
                .by_index(i)
                .unwrap()
                .name()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    for part in required {
        assert!(
            names.iter().any(|name| name == part),
            "в архиве {} не хватает части {part}; есть: {names:?}",
            path.display()
        );
    }
}

#[test]
fn pdfa_preparation_adds_output_intent() {
    let sandbox = Sandbox::new("pdfa");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let output = sandbox.path("archive.pdf");

    let report = convert_from::to_pdfa(&source(&pdf), &output).expect("подготовка должна проходить");
    assert!(!report.applied.is_empty());

    let doc = pdfdoc::load(&output, None).expect("результат должен открываться");
    let catalog = doc.catalog().expect("каталог должен быть на месте");
    assert!(catalog.has(b"OutputIntents"), "профиль вывода обязателен для PDF/A");
    assert!(catalog.has(b"Metadata"), "метаданные XMP обязательны для PDF/A");
}

/// PDF/A снимает вложения и сценарии документа, но не именованные
/// назначения. Раньше уходил весь `/Names`, и у файлов из LaTeX переставали
/// работать внутренние ссылки и закладки. И второе: `/AA` каталога оставался,
/// если был `/OpenAction`, — `||` не доходил до второго удаления.
#[test]
fn pdfa_keeps_named_destinations_and_drops_attachments_and_catalog_actions() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("pdfa-names");
    let pdf = make_named_navigation_pdf(&sandbox);
    assert_eq!(navigation(&pdf), (vec![2], vec![2]));

    let output = sandbox.path("archive.pdf");
    let report = convert_from::to_pdfa(&source(&pdf), &output).expect("подготовка должна проходить");

    // Назначения обязаны уцелеть, а ссылка с JavaScript — стать переходом из
    // `/Next`: активное содержимое снимается со всего документа, и опасное
    // действие заменяется своим продолжением, как это делает шредер.
    assert_eq!(navigation(&output), (vec![2, 2], vec![2]), "назначения обязаны уцелеть");
    assert_eq!(attachments_seen_by_pdfium(&output).0, 0, "вложение в дереве имён");
    for secret in [NAMED_FILE, NAMES_SCRIPT, CATALOG_SCRIPT] {
        let traces = traces_of(&output, secret);
        assert!(traces.is_empty(), "{secret} остался: {traces:?}");
    }
    let doc = pdfdoc::load(&output, None).expect("результат открывается");
    let catalog = doc.catalog().expect("каталог");
    assert!(!catalog.has(b"OpenAction"));
    assert!(!catalog.has(b"AA"), "/AA каталога обязан уйти и при /OpenAction");

    for expected in [
        "Удалены вложенные файлы",
        "Удалены сценарии JavaScript документа",
        "Удалено действие при открытии документа",
        "Удалены дополнительные действия документа (/AA)",
    ] {
        assert!(
            report.applied.iter().any(|line| line == expected),
            "нет «{expected}»: {:?}",
            report.applied
        );
    }
}

/// PDF/A снимает активное содержимое со всего документа, а не только из
/// каталога.
///
/// Раньше `to_pdfa` звал лишь `strip_names` — то есть трогал каталог. Вложение
/// в аннотации, `/AF` у страницы, `/AA` страницы и JavaScript в ссылке
/// оставались: файл назывался PDF/A, а в нём было что запускать.
#[test]
fn pdfa_drops_active_content_outside_the_catalog() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("pdfa-active");
    let pdf = make_named_navigation_pdf(&sandbox);

    let output = sandbox.path("archive.pdf");
    let report = convert_from::to_pdfa(&source(&pdf), &output).expect("подготовка должна проходить");

    for secret in [ANNOT_FILE, ASSOCIATED_FILE, LINK_SCRIPT, PAGE_SCRIPT] {
        let traces = traces_of(&output, secret);
        assert!(traces.is_empty(), "{secret} остался: {traces:?}");
    }
    assert_eq!(
        attachments_seen_by_pdfium(&output),
        (0, 0),
        "вложение в аннотации обязано исчезнуть"
    );

    let doc = pdfdoc::load(&output, None).expect("результат открывается");
    let page = doc
        .get_dictionary(pdfdoc::page_ids(&doc)[0])
        .expect("страница");
    assert!(!page.has(b"AA"), "/AA страницы обязан уйти");
    assert!(!page.has(b"AF"), "/AF страницы обязан уйти");

    // И отчёт говорит, что именно снято.
    for expected in ["аннотации-вложения", "связанные файлы (/AF)"] {
        assert!(
            report.applied.iter().any(|line| line.contains(expected)),
            "нет «{expected}»: {:?}",
            report.applied
        );
    }
}

// ---------------------------------------------------------------------------
// Чтение и анализ
// ---------------------------------------------------------------------------

#[test]
fn document_info_reports_geometry_and_scan_ratio() {
    // Геометрию страниц отдаёт PDFium — без движка сведения не читаются.
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка пропущена");
        return;
    }
    let sandbox = Sandbox::new("info");
    let pdf = make_pdf(&sandbox, "doc", 2);

    let details = info::document_info(&pdf, None).expect("сведения должны читаться");
    assert_eq!(details.page_count, 2);
    assert_eq!(details.pages.len(), 2);
    assert!(details.pages[0].width_pt > 1.0);
    assert!(!details.encrypted);

    // Признак текста и «процент скана» приходят отдельным ленивым запросом:
    // открытие вкладки содержимое страниц не разбирает.
    assert!(
        details.pages.iter().all(|page| page.has_text.is_none()),
        "признак текста откладывается до отдельного запроса"
    );
    assert_eq!(
        details.scanned_ratio, None,
        "доля скана тоже приходит позже"
    );

    // Документ собран из картинок, текста в нём нет. Признак добывается
    // разбором содержимого, а не обходом через PDFium.
    let layer = info::document_text_layer(&pdf, None).expect("признак текста должен читаться");
    assert!(layer.available, "структура документа разобрана");
    assert_eq!(
        layer.pages,
        [Some(false), Some(false)],
        "ни на одной странице нет текстового слоя"
    );
    assert_eq!(
        layer.scanned_ratio,
        Some(1.0),
        "документ без текста должен помечаться как отсканированный"
    );
}

/// Страница с текстом и страница-картинка различаются, а «процент скана»
/// считается по обеим.
///
/// Признак «есть текст» добывается разбором содержимого страницы, а не
/// обходом документа через PDFium: стоимость `FPDFText_LoadPage`
/// пропорциональна числу глифов, и на большом файле с текстом такой обход
/// занимал 13 секунд — столько стоило открытие документа. Поэтому сведения
/// о документе приходят без признака, а сам признак — отдельным ленивым
/// запросом [`info::document_text_layer`].
#[test]
fn document_info_tells_text_page_from_scanned_one() {
    use lopdf::{dictionary, Document, Object, Stream};
    // Геометрию страниц отдаёт PDFium — без движка сведения не читаются.
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка пропущена");
        return;
    }
    let sandbox = Sandbox::new("info-mixed");
    let pdf = sandbox.path("mixed.pdf");

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
    });
    let image = doc.add_object(flate_image(
        "Scan",
        64,
        64,
        "DeviceRGB".into(),
        gradient(64, 64, 3, 0),
    ));
    let text_content = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 24 Tf 72 720 Td (A line of ordinary text) Tj ET".to_vec(),
    ));
    let image_content = doc.add_object(Stream::new(
        dictionary! {},
        b"q 64 0 0 64 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let text_page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "Contents" => text_content,
    });
    let image_page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
        "Contents" => image_content,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![text_page.into(), image_page.into()],
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog_id);
    doc.save(&pdf).expect("записать PDF");

    let details = info::document_info(&pdf, None).expect("сведения должны читаться");
    assert_eq!(details.page_count, 2);
    assert!(
        details.pages.iter().all(|page| page.has_text.is_none()),
        "признак текста приходит отдельным запросом"
    );

    let layer = info::document_text_layer(&pdf, None).expect("признак текста должен читаться");
    assert!(layer.available, "структура документа разобрана");
    assert_eq!(
        layer.pages,
        [Some(true), Some(false)],
        "страница с текстом и страница-картинка"
    );
    assert_eq!(
        layer.scanned_ratio,
        Some(0.5),
        "половина страниц без текста"
    );
}

#[test]
fn thumbnails_are_rendered() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("thumbs");
    let pdf = make_pdf(&sandbox, "doc", 3);

    let doc = pdfium_engine::open(&pdf, None).expect("документ должен открыться");
    assert_eq!(doc.pages().len(), 3);
    for number in 0..3 {
        let page = doc.pages().get(number).expect("страница");
        let thumbnail = info::render_thumbnail_image(&page, 160).expect("миниатюра должна строиться");
        assert!(thumbnail.width() > 0 && thumbnail.height() > 0);
        assert!(
            thumbnail.width().max(thumbnail.height()) <= 170,
            "размер должен ограничиваться"
        );
    }
}

#[test]
fn table_extraction_handles_documents_without_tables() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("tables");
    let pdf = make_pdf(&sandbox, "doc", 1);

    // На странице из одной картинки таблиц нет — функция обязана вернуть пустой
    // список, а не упасть.
    let found = tables::extract(&source(&pdf), &Default::default())
        .expect("поиск таблиц не должен падать на документе без текста");
    assert!(found.is_empty());
}

/// Собирает документ с настоящим текстовым слоем — на картинках проверить
/// разбор вёрстки и перевод нечем.
fn make_text_pdf(sandbox: &Sandbox, name: &str, text: &str) -> PathBuf {
    let output = sandbox.path(&format!("{name}.pdf"));
    convert_to::text_to_pdf(text, &Default::default(), &output).expect("собрать текстовый PDF");
    output
}

#[test]
fn text_layer_matches_the_page() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("text-layer");
    let pdf = make_text_pdf(
        &sandbox,
        "letter",
        "Первая строка документа.\nВторая строка документа.",
    );

    let page = info::page_text_layer(&pdf, None, 1).expect("прочитать текстовый слой");
    assert!(page.width_pt > 100.0 && page.height_pt > 100.0);
    assert!(!page.lines.is_empty(), "строки не найдены");

    // Строки обязаны лежать внутри страницы: именно на этом ломается путаница
    // систем координат.
    for line in &page.lines {
        assert!(line.left >= -1.0 && line.left <= page.width_pt);
        assert!(line.top >= -1.0 && line.top <= page.height_pt);
        assert!(line.width > 0.0 && line.height > 0.0);
    }

    let joined: String = page
        .lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(joined.contains("Первая"), "получили: {joined}");
    // В строке должны быть пробелы между словами — иначе выделение склеит
    // текст при копировании.
    assert!(
        page.lines.iter().any(|line| line.text.contains(' ')),
        "строки собраны без пробелов"
    );
}

/// Слой отдаёт кегль слова — и это не рамка слова.
///
/// Слой набирает слово своим шрифтом, и по рамке буквы сели бы ниже
/// настоящих: рамка слова (с выносными элементами) и кегль — разные числа.
/// Просмотрщику нужен именно кегль.
#[test]
fn the_text_layer_carries_the_font_size_of_the_words() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("text-layer-font-size");
    let output = sandbox.path("letter.pdf");
    let options = convert_to::TextToPdfOptions {
        font_size: 14.0,
        ..Default::default()
    };
    convert_to::text_to_pdf(
        "Первая строка документа.\nВторая строка документа.",
        &options,
        &output,
    )
    .expect("собрать текстовый PDF");

    let page = info::page_text_layer(&output, None, 1).expect("прочитать текстовый слой");
    let words: Vec<_> = page
        .lines
        .iter()
        .flat_map(|line| line.words.iter())
        .collect();
    assert!(!words.is_empty(), "слов нет");
    for word in words {
        assert!(
            (word.font_size - 14.0).abs() < 0.5,
            "кегль слова «{}» — {}, а не 14",
            word.text,
            word.font_size
        );
    }
}

/// Разворачивает содержимое первой страницы и ставит `/Rotate`, который
/// разворачивает его обратно: на экране лист выглядит ровно как исходный, а
/// строки в файле идут вдоль оси Y (при 90 и 270) или справа налево (при 180).
/// Так устроены альбомные страницы `pdflscape` и иных драйверов печати.
fn counter_rotate(source: &Path, rotation: i64, output: &Path) {
    let mut doc = lopdf::Document::load(source).expect("открыть");
    let page_id = pdfdoc::page_ids(&doc)[0];
    let (w, h) = pdfdoc::display_size(&doc, page_id);
    // Матрица переводит точку исходной страницы в собственные координаты
    // повёрнутой так, чтобы пересчёт `/Rotate` вернул её на прежнее место.
    let (matrix, media_w, media_h) = match rotation {
        90 => (format!("0 1 -1 0 {h} 0"), h, w),
        180 => (format!("-1 0 0 -1 {w} {h}"), w, h),
        270 => (format!("0 -1 1 0 0 {w}"), h, w),
        _ => unreachable!("поворот {rotation}"),
    };
    let mut content = format!("q {matrix} cm\n").into_bytes();
    content.extend_from_slice(&doc.get_page_content(page_id));
    content.extend_from_slice(b"\nQ\n");
    doc.change_page_content(page_id, content).expect("заменить содержимое");
    let page = doc
        .get_object_mut(page_id)
        .and_then(lopdf::Object::as_dict_mut)
        .expect("словарь страницы");
    page.set("Rotate", rotation);
    page.set("MediaBox", pdfdoc::Rect::new(0.0, 0.0, media_w, media_h).to_object());
    doc.save(output).expect("сохранить");
}

/// Строка, которая в файле идёт вдоль оси Y, а на экране — как обычно, обязана
/// собраться в одну строку. Прежний разбор знал только ось X и выдавал по
/// строке на букву, задом наперёд: выделение в просмотрщике шло по буквам.
#[test]
fn a_counter_rotated_page_keeps_its_lines_whole() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("text-layer-rotated");
    let pdf = make_text_pdf(
        &sandbox,
        "прямо",
        "Строка идёт на экране слева направо\nИ вторая под ней",
    );
    let upright = info::page_text_layer(&pdf, None, 1).expect("слой исходной страницы");
    assert_eq!(upright.lines.len(), 2, "{:?}", upright.lines);
    let upright_text = info::extract_text(&pdf, None, None).expect("текст исходной страницы");

    for rotation in [90, 180, 270] {
        let rotated = sandbox.path(&format!("повёрнут-{rotation}.pdf"));
        counter_rotate(&pdf, rotation, &rotated);

        let layer = info::page_text_layer(&rotated, None, 1).expect("слой повёрнутой страницы");
        assert_eq!(layer.rotation, rotation);
        assert_eq!(
            layer.lines.len(),
            2,
            "/Rotate {rotation}: {:?}",
            layer.lines
        );
        for (line, expected) in layer.lines.iter().zip(&upright.lines) {
            assert_eq!(line.text, expected.text, "/Rotate {rotation}");
            assert!(
                line.width > line.height * 5.0,
                "/Rotate {rotation}: строка стоит торчком: {line:?}"
            );
            // Лист на экране тот же, значит и строка там же.
            assert!(
                (line.left - expected.left).abs() < 1.0
                    && (line.top - expected.top).abs() < 1.0
                    && (line.width - expected.width).abs() < 1.0
                    && (line.height - expected.height).abs() < 1.0,
                "/Rotate {rotation}: строка уехала: {line:?} против {expected:?}"
            );
        }

        let text = info::extract_text(&rotated, None, None).expect("текст повёрнутой страницы");
        assert_eq!(text, upright_text, "/Rotate {rotation}");
    }
}

/// Дописывает на первую страницу копию её же содержимого, перенесённую
/// матрицей `cm`.
fn overlay_copy(source: &Path, matrix: &str, output: &Path) {
    let mut doc = lopdf::Document::load(source).expect("открыть");
    let page_id = pdfdoc::page_ids(&doc)[0];
    let original = doc.get_page_content(page_id);
    let mut content = b"q\n".to_vec();
    content.extend_from_slice(&original);
    content.extend_from_slice(format!("\nQ\nq {matrix} cm\n").as_bytes());
    content.extend_from_slice(&original);
    content.extend_from_slice(b"\nQ\n");
    doc.change_page_content(page_id, content).expect("заменить содержимое");
    doc.save(output).expect("сохранить");
}

/// Обычная страница с подписью на полях, повёрнутой на четверть, — как штамп
/// arXiv. И основной текст, и подпись обязаны собраться в строки, а не в
/// столбик из букв; первым идёт то, что на экране стоит прямо.
#[test]
fn a_margin_note_turned_on_its_side_is_read_as_lines() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("text-layer-margin-note");
    let pdf = make_text_pdf(&sandbox, "основа", "Основной текст страницы\nИ его вторая строка");
    let upright = info::page_text_layer(&pdf, None, 1).expect("слой исходной страницы");
    assert_eq!(upright.lines.len(), 2, "{:?}", upright.lines);

    // Копия вполовину, повёрнутая на четверть против часовой стрелки, ложится
    // на левое поле и читается снизу вверх.
    let mixed = sandbox.path("с-подписью.pdf");
    overlay_copy(&pdf, "0 0.5 -0.5 0 405 300", &mixed);
    let layer = info::page_text_layer(&mixed, None, 1).expect("слой страницы с подписью");

    let texts: Vec<&str> = layer.lines.iter().map(|l| l.text.as_str()).collect();
    let expected: Vec<&str> = upright
        .lines
        .iter()
        .chain(&upright.lines)
        .map(|l| l.text.as_str())
        .collect();
    assert_eq!(texts, expected, "{:?}", layer.lines);

    for (line, original) in layer.lines[..2].iter().zip(&upright.lines) {
        assert!(
            (line.left - original.left).abs() < 1.0
                && (line.top - original.top).abs() < 1.0
                && (line.width - original.width).abs() < 1.0
                && (line.height - original.height).abs() < 1.0,
            "основной текст сдвинулся: {line:?} против {original:?}"
        );
    }
    for line in &layer.lines[2..] {
        assert!(
            line.height > line.width * 4.0 && line.left < 60.0,
            "подпись обязана стоять на левом поле торчком: {line:?}"
        );
    }
}

/// «Ложный полужирный»: та же строка нарисована второй раз со сдвигом в треть
/// пункта. Выделение и копирование обязаны дать её один раз, без сдвоенных
/// букв.
#[test]
fn a_fake_bold_line_is_read_once() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("text-layer-fake-bold");
    let pdf = make_text_pdf(&sandbox, "основа", "Жирная строка\nИ ещё одна");
    let bold = sandbox.path("жирно.pdf");
    overlay_copy(&pdf, "1 0 0 1 0.3 0", &bold);

    let plain = info::extract_text(&pdf, None, None).expect("текст исходной страницы");
    let doubled = info::extract_text(&bold, None, None).expect("текст жирной страницы");
    assert_eq!(doubled, plain);

    let layer = info::page_text_layer(&bold, None, 1).expect("слой жирной страницы");
    let texts: Vec<&str> = layer.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["Жирная строка", "И ещё одна"], "{:?}", layer.lines);
}

/// Страница 612 × 792 с одним шрифтом `/F1`, своим потоком содержимого и
/// поворотом `/Rotate`.
fn single_font_page(
    sandbox: &Sandbox,
    name: &str,
    rotation: i64,
    font: lopdf::Dictionary,
    content: &[u8],
) -> PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(font);
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Rotate" => rotation,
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
    let path = sandbox.path(name);
    doc.save(&path).expect("сохранить");
    path
}

/// Отрицательный кегль переворачивает глиф на пол-оборота, и `/Rotate 180`
/// возвращает страницу на экране в прямое положение — так устроен
/// `issue14415.pdf` из корпуса pdf.js. `FPDFText_GetMatrix` кегля не содержит,
/// матрица символа единичная, и разбор считал строку обычной: каждая буква
/// становилась словом, а страница читалась задом наперёд, снизу вверх.
#[test]
fn a_negative_font_size_on_a_page_turned_upside_down_reads_upright() {
    if !pdfium_engine::is_available() {
        return;
    }
    use lopdf::dictionary;

    let sandbox = Sandbox::new("text-layer-negative-size");
    let helvetica = || {
        dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        }
    };
    let upright = single_font_page(
        &sandbox,
        "прямо.pdf",
        0,
        helvetica(),
        b"BT /F1 12 Tf 1 0 0 1 72 732 Tm (Authority to sign) Tj ET\n\
          BT /F1 12 Tf 1 0 0 1 72 712 Tm (This agreement is binding.) Tj ET\n",
    );
    // Та же страница, повёрнутая на пол-оборота кеглем: точка (x, y) уходит в
    // (612 − x, 792 − y), а `/Rotate 180` возвращает её на место.
    let turned = single_font_page(
        &sandbox,
        "кегль-минус.pdf",
        180,
        helvetica(),
        b"BT /F1 -12 Tf 1 0 0 1 540 60 Tm (Authority to sign) Tj ET\n\
          BT /F1 -12 Tf 1 0 0 1 540 80 Tm (This agreement is binding.) Tj ET\n",
    );

    let text = info::extract_text(&turned, None, None).expect("текст перевёрнутой страницы");
    assert_eq!(text, "Authority to sign\nThis agreement is binding.");
    assert_eq!(text, info::extract_text(&upright, None, None).expect("текст прямой страницы"));

    // Перевод видит те же абзацы — перевёрнутыми. Прежний отбор по
    // `angle_degrees` кегля не знал и принимал страницу за обычную: абзацы
    // выходили буквой на слово, задом наперёд.
    let read = |path: &Path| {
        paragraphs(path)
            .into_iter()
            .map(|block| (block.plain(), block.direction))
            .collect::<Vec<_>>()
    };
    let expected: Vec<_> = read(&upright)
        .into_iter()
        .map(|(text, _)| (text, info::Direction::Left))
        .collect();
    assert_eq!(read(&turned), expected);

    // Слой ложится туда же, где строки прямой страницы.
    let expected = info::page_text_layer(&upright, None, 1).expect("слой прямой страницы");
    let layer = info::page_text_layer(&turned, None, 1).expect("слой перевёрнутой страницы");
    assert_eq!(layer.lines.len(), expected.lines.len(), "{:?}", layer.lines);
    for (line, original) in layer.lines.iter().zip(&expected.lines) {
        assert_eq!(line.text, original.text);
        assert!(
            (line.left - original.left).abs() < 1.0
                && (line.top - original.top).abs() < 1.0
                && (line.width - original.width).abs() < 1.0
                && (line.height - original.height).abs() < 1.0,
            "строка уехала: {line:?} против {original:?}"
        );
    }
}

/// Китайский текст в GBK, набранный по знаку, как `XiaoBiaoSong.pdf` из
/// корпуса pdf.js: шрифт — невнедрённый TrueType с именем «宋体» в байтах
/// GBK (такой PDFium сам читает как CID-шрифт с кодировкой GBK), каждый `Tj` —
/// два байта иероглифа и байт пробела, а `Td` сдвигает перо ровно на кегль.
/// Пробел остаётся в тексте страницы, но следующий иероглиф ложится прямо на
/// него — и строка читалась «关 于 红 军 作 战».
#[test]
fn ideographs_set_one_by_one_over_spaces_read_as_a_phrase() {
    if !pdfium_engine::is_available() {
        return;
    }
    use lopdf::{dictionary, Object};

    let sandbox = Sandbox::new("text-layer-gbk-spaces");
    let font = dictionary! {
        "Type" => "Font",
        "Subtype" => "TrueType",
        // «宋体» в GBK.
        "BaseFont" => Object::Name(vec![0xCB, 0xCE, 0xCC, 0xE5]),
        "Encoding" => "WinAnsiEncoding",
        "FirstChar" => 0,
        "LastChar" => 255,
        "Widths" => vec![Object::Integer(500); 256],
    };
    // 关于红军作战 — по знаку; 使用 и PDF — пробел под латиницей; 目 и 录 —
    // пробел на своём месте, следующий знак после него.
    let pdf = single_font_page(
        &sandbox,
        "gbk.pdf",
        0,
        font,
        b"BT /F1 12 Tf 72 700 Td <B9D820> Tj 12 0 Td <D3DA20> Tj 12 0 Td <BAEC20> Tj\n\
          12 0 Td <BEFC20> Tj 12 0 Td <D7F720> Tj 12 0 Td <D5BD20> Tj ET\n\
          BT /F1 12 Tf 72 670 Td <CAB9D3C320> Tj 24 0 Td (PDF) Tj ET\n\
          BT /F1 12 Tf 72 640 Td <C4BF20> Tj 18 0 Td <C2BC20> Tj ET\n",
    );

    let text = info::extract_text(&pdf, None, None).expect("текст страницы");
    assert_eq!(text, "关于红军作战\n使用 PDF\n目 录");
    let layer = info::page_text_layer(&pdf, None, 1).expect("слой страницы");
    let texts: Vec<&str> = layer.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["关于红军作战", "使用 PDF", "目 录"], "{:?}", layer.lines);
}

#[test]
fn layout_groups_lines_into_paragraphs() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("layout");
    let pdf = make_text_pdf(
        &sandbox,
        "article",
        "Это первый абзац, в котором несколько слов подряд идут одной мыслью. \
         Он продолжается второй строкой того же абзаца и тянется дальше.",
    );

    let document = pdfium_engine::open(&pdf, None).expect("открыть документ");
    let page = document.pages().get(0).expect("первая страница");
    let blocks = layout::extract_page(&page, 1).expect("разобрать вёрстку");

    assert!(!blocks.is_empty(), "абзацы не найдены");
    let first = &blocks[0];
    assert!(first.font_size > 1.0, "кегль не определён");
    assert!(first.leading >= first.font_size, "интерлиньяж меньше кегля");
    assert!(first.rect.width() > 0.0 && first.rect.height() > 0.0);
    assert!(first.translatable, "обычный текст обязан переводиться");
    assert!(first.plain().contains("абзац"), "получили: {}", first.plain());
}

#[test]
fn markup_is_written_into_the_page() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("markup");
    let pdf = make_text_pdf(&sandbox, "notes", "Строка, на которой пробуем разметку.");
    let output = sandbox.path("marked.pdf");

    let before = util::file_size(&pdf);
    let report = annotate::apply(
        &source(&pdf),
        &[
            annotate::MarkupItem {
                kind: annotate::MarkupKind::Highlight,
                page: 1,
                id: None,
                rects: vec![annotate::MarkupRect {
                    left: 60.0,
                    top: 60.0,
                    width: 200.0,
                    height: 14.0,
                }],
                strokes: Vec::new(),
                color: "#ffd400".into(),
                width: 1.0,
                text: None,
                font_size: None,
                text_color: None,
                font_family: None,
                align: None,
                line_height: None,
                fill: None,
            },
            annotate::MarkupItem {
                kind: annotate::MarkupKind::Ink,
                page: 1,
                id: None,
                rects: Vec::new(),
                strokes: vec![vec![
                    annotate::MarkupPoint { x: 80.0, y: 200.0 },
                    annotate::MarkupPoint { x: 160.0, y: 240.0 },
                    annotate::MarkupPoint { x: 240.0, y: 200.0 },
                ]],
                color: "#e11d48".into(),
                width: 2.0,
                text: None,
                font_size: None,
                text_color: None,
                font_family: None,
                align: None,
                line_height: None,
                fill: None,
            },
            annotate::MarkupItem {
                kind: annotate::MarkupKind::Note,
                page: 1,
                id: None,
                rects: vec![annotate::MarkupRect {
                    left: 300.0,
                    top: 300.0,
                    width: 150.0,
                    height: 60.0,
                }],
                strokes: Vec::new(),
                color: "#fef08a".into(),
                width: 1.0,
                text: Some("Заметка на русском".into()),
                font_size: Some(11.0),
                text_color: None,
                font_family: None,
                align: None,
                line_height: None,
                fill: None,
            },
        ],
        &output,
    )
    .expect("записать разметку");

    assert_eq!(report.applied, 3);
    // Файл обязан вырасти: в него добавились и содержимое, и шрифт заметки.
    assert!(util::file_size(&output) > before);

    // Перечитываем движком, который в записи не участвовал.
    let document = pdfium_engine::open(&output, None).expect("открыть результат");
    assert_eq!(document.pages().len(), 1);
    let text = document
        .pages()
        .get(0)
        .expect("страница")
        .text()
        .expect("текст")
        .all();
    assert!(text.contains("Заметка"), "текст заметки не попал в документ");
}

/// Метки потоков содержимого на странице — по ним видно, что записано.
fn content_marks(path: &Path) -> Vec<String> {
    use lopdf::{Document, Object};

    let doc = Document::load(path).expect("открыть документ");
    let page_id = doc
        .get_pages()
        .values()
        .next()
        .copied()
        .expect("страница");
    let contents = doc
        .get_dictionary(page_id)
        .expect("словарь страницы")
        .get(b"Contents")
        .ok()
        .cloned();
    let items: Vec<Object> = match contents {
        Some(Object::Array(items)) => items,
        _ => Vec::new(),
    };
    let mut marks = Vec::new();
    for item in items {
        let Ok(id) = item.as_reference() else { continue };
        let Ok(Object::Stream(stream)) = doc.get_object(id) else {
            continue;
        };
        if let Ok(Object::Name(name)) = stream.dict.get(b"MPMark") {
            marks.push(String::from_utf8_lossy(&name).to_string());
        }
    }
    marks
}

/// Записанную разметку можно снять по метке — и только её.
///
/// Ластик убирает элемент из файла: поток с его меткой исчезает из
/// содержимого страницы, а чужой поток и исходное содержимое остаются.
#[test]
fn written_markup_can_be_removed_by_its_mark() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("markup-mark");
    let pdf = make_text_pdf(&sandbox, "marks", "Строка, на которой лежит разметка.");
    let marked = sandbox.path("marked.pdf");

    let highlight = |id: &str, top: f32| annotate::MarkupItem {
        kind: annotate::MarkupKind::Highlight,
        page: 1,
        id: Some(id.to_string()),
        rects: vec![annotate::MarkupRect {
            left: 60.0,
            top,
            width: 200.0,
            height: 14.0,
        }],
        strokes: Vec::new(),
        color: "#ffd400".into(),
        width: 1.0,
        text: None,
        font_size: None,
        text_color: None,
        font_family: None,
        align: None,
        line_height: None,
        fill: None,
    };

    annotate::apply(
        &source(&pdf),
        &[highlight("mark-a", 60.0), highlight("mark-b", 100.0)],
        &marked,
    )
    .expect("записать разметку");

    // Метка приводится к безопасному для имени объекта виду.
    let marks = content_marks(&marked);
    assert!(marks.iter().any(|mark| mark == "mark-a"), "нет метки: {marks:?}");
    assert!(marks.iter().any(|mark| mark == "mark-b"), "нет метки: {marks:?}");

    let cleaned = sandbox.path("cleaned.pdf");
    let removed = annotate::remove(
        &source(&marked),
        &[annotate::MarkupMark {
            page: 1,
            id: "mark-a".into(),
        }],
        &cleaned,
    )
    .expect("снять разметку");
    assert_eq!(removed, 1, "снят ровно один элемент");

    let after = content_marks(&cleaned);
    assert!(
        !after.iter().any(|mark| mark == "mark-a"),
        "поток снятого элемента остался: {after:?}"
    );
    assert!(
        after.iter().any(|mark| mark == "mark-b"),
        "чужой элемент сняли вместе с нашим: {after:?}"
    );

    // Исходное содержимое страницы на месте — сняли разметку, а не текст.
    let document = pdfium_engine::open(&cleaned, None).expect("открыть результат");
    let text = document
        .pages()
        .get(0)
        .expect("страница")
        .text()
        .expect("текст")
        .all();
    assert!(
        text.contains("разметка"),
        "исходный текст пропал вместе с разметкой: {text}"
    );
}

/// Блок текста может лежать на подложке — как наклейка.
///
/// Один механизм набора текста вместо двух («заметка» и «рамка»): подложка
/// задаётся тем же оформлением, что и раньше, и ядро заливает ею рамку.
#[test]
fn a_text_block_can_have_a_background() {
    let sandbox = Sandbox::new("block-background");
    let pdf = make_text_pdf(&sandbox, "block", "Строка исходного документа.");
    let output = sandbox.path("block.pdf");

    let flow = editor::flow::TextFlow {
        page: 1,
        rect: editor::ViewRect {
            left: 50.0,
            top: 400.0,
            width: 200.0,
            height: 60.0,
        },
        text: "Блок с подложкой".into(),
        font_family: "sans".into(),
        font_size: 12.0,
        line_spacing: 1.2,
        align: editor::layout::TextAlign::Left,
        color: "#111827".into(),
        overflow: editor::flow::Overflow::NewPages,
        wrap: true,
        background: Some("#fef08a".into()),
    };
    editor::flow::insert(&source(&pdf), &flow, &output).expect("вставить блок");

    // В содержимом страницы есть заливка прямоугольника жёлтым.
    let doc = lopdf::Document::load(&output).expect("открыть результат");
    let page_id = doc
        .get_pages()
        .values()
        .next()
        .copied()
        .expect("страница");
    let contents = doc
        .get_dictionary(page_id)
        .expect("словарь страницы")
        .get(b"Contents")
        .ok()
        .cloned();
    let items: Vec<lopdf::Object> = match contents {
        Some(lopdf::Object::Array(items)) => items,
        _ => Vec::new(),
    };
    let mut painted = false;
    for item in items {
        let Ok(id) = item.as_reference() else { continue };
        let Ok(lopdf::Object::Stream(stream)) = doc.get_object(id) else {
            continue;
        };
        let Ok(decoded) = stream.decompressed_content() else {
            continue;
        };
        let Ok(content) = lopdf::content::Content::decode(&decoded) else {
            continue;
        };
        let mut color = String::new();
        for op in &content.operations {
            match op.operator.as_str() {
                "rg" => color = format!("{:?}", op.operands),
                "re" | "f" => {
                    if color.contains("0.99") && color.contains("0.94") && color.contains("0.54") {
                        painted = true;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(painted, "подложка блока не нарисована");

    // Текст блока на месте.
    let document = pdfium_engine::open(&output, None).expect("открыть результат");
    let text = document
        .pages()
        .get(0)
        .expect("страница")
        .text()
        .expect("текст")
        .all();
    assert!(
        text.contains("подложкой"),
        "текст блока не попал в документ: {text}"
    );
}

#[test]
fn redaction_really_removes_the_text() {    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("redact-markup");
    let secret = "Совершенно";
    let pdf = make_text_pdf(&sandbox, "secret", "Совершенно секретная строка документа.");
    let output = sandbox.path("clean.pdf");

    // Плашка на весь лист: под ней не должно остаться ни одного слова.
    let details = info::document_info(&pdf, None).expect("сведения о документе");
    let geometry = &details.pages[0];
    annotate::apply(
        &source(&pdf),
        &[annotate::MarkupItem {
            kind: annotate::MarkupKind::Redact,
            page: 1,
            id: None,
            rects: vec![annotate::MarkupRect {
                left: 0.0,
                top: 0.0,
                width: geometry.width_pt,
                height: geometry.height_pt,
            }],
            strokes: Vec::new(),
            color: "#000000".into(),
            width: 1.0,
            text: None,
            font_size: None,
            text_color: None,
            font_family: None,
            align: None,
            line_height: None,
            fill: None,
        }],
        &output,
    )
    .expect("замазать");

    let document = pdfium_engine::open(&output, None).expect("открыть результат");
    let text = document
        .pages()
        .get(0)
        .expect("страница")
        .text()
        .expect("текст")
        .all();
    // Чёрный прямоугольник поверх текста ничего не скрывает — проверяем, что
    // текст именно удалён, а не закрашен.
    assert!(!text.contains(secret), "текст остался под плашкой: {text}");
}

#[test]
fn office_engines_are_always_listed() {
    // На машине сборки может не быть ни одного пакета: важно, что опрос не
    // падает и перечисляет все пять со статусами.
    let engines = office::engines();
    assert_eq!(engines.len(), 5);
    // МойОфис фоновой конвертации не умеет — это должно быть видно из данных,
    // а не только из текста подсказки.
    let my = engines
        .iter()
        .find(|engine| engine.id == "my-office")
        .expect("МойОфис в списке");
    assert!(!my.headless);
}

#[test]
fn translator_status_never_panics() {
    let status = translate::status();
    assert!(!status.models.is_empty());
    assert!(!status.cloud_providers.is_empty());
    assert!(!status.models_dir.is_empty());
    // Пара «русский → английский» обязана быть в списке: ради неё всё и
    // затевалось.
    assert!(status
        .models
        .iter()
        .any(|model| model.source == "ru" && model.target == "en"));
}

#[test]
fn document_translation_refuses_without_a_key() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("translate-guard");
    let pdf = make_text_pdf(&sandbox, "doc", "Hello world, this is a plain sentence.");
    let output = sandbox.path("translated.pdf");

    // Ключа нет — операция обязана отказаться заранее, а не на середине
    // документа, оставив половину страниц переведёнными.
    let config = translate::TranslationConfig {
        provider: translate::Provider::DeepL,
        ..Default::default()
    };
    let error = translate::translate_document(
        &source(&pdf),
        &translate::DocumentTranslationOptions {
            config,
            ..Default::default()
        },
        &output,
        &std::sync::atomic::AtomicBool::new(false),
        &|_| {},
    )
    .expect_err("без ключа перевод невозможен");
    assert!(error.to_string().contains("ключ"), "получили: {error}");
    assert!(!output.exists(), "файл не должен появиться при отказе");
}

/// Страница с абзацем в левой колонке и чёрной плашкой справа от него.
///
/// Собирается вручную: `text_to_pdf` верстает одну колонку во всю ширину, а
/// проверять вписывание надо рядом с препятствием, в которое нельзя залезть.
fn make_column_pdf(sandbox: &Sandbox, name: &str, lines: &[&str], obstacle: [f32; 4]) -> PathBuf {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });

    let mut ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
        Operation::new("TL", vec![14.into()]),
        Operation::new("Td", vec![72.into(), 700.into()]),
    ];
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            ops.push(Operation::new("T*", vec![]));
        }
        ops.push(Operation::new("Tj", vec![Object::string_literal(*line)]));
    }
    ops.push(Operation::new("ET", vec![]));
    let [x, y, w, h] = obstacle;
    ops.push(Operation::new("rg", vec![0.into(), 0.into(), 0.into()]));
    ops.push(Operation::new("re", vec![x.into(), y.into(), w.into(), h.into()]));
    ops.push(Operation::new("f", vec![]));

    let content = Content { operations: ops }.encode().expect("собрать поток");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let output = sandbox.path(&format!("{name}.pdf"));
    doc.save(&output).expect("записать PDF");
    output
}

/// Подставной переводчик: русский текст заметно длиннее оригинала.
///
/// В полтора раза без малого по числу знаков, да ещё кириллица шире латиницы:
/// при предельном сжатии 0,69 такой перевод в исходные три строки не встаёт,
/// и каскад обязан дойти до последней ступени — выхода в поля.
fn stretching_translator(
    text: &str,
    _config: &translate::TranslationConfig,
) -> marinpdf_lib::error::AppResult<translate::TranslationResult> {
    const WORDS: [&str; 6] = ["перевод", "заметно", "длиннее", "исходного", "текста", "абзаца"];
    let wanted = text.chars().count() * 7 / 5;
    let mut out = String::new();
    let mut index = 0;
    while out.chars().count() < wanted {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(WORDS[index % WORDS.len()]);
        index += 1;
    }
    Ok(translate::TranslationResult {
        characters: out.chars().count() as u32,
        text: out,
        provider: "подставной".into(),
        source: "en".into(),
        target: "ru".into(),
        elapsed_ms: 0,
    })
}

/// PDF с несколькими абзацами: между абзацами — пустая строка.
///
/// Абзацы разведены по вертикали на 60 пт, а строки внутри абзаца идут на
/// 14 пт: разбор вёрстки считает промежуток больше двух кеглей новым абзацем.
fn make_paragraphs_pdf(sandbox: &Sandbox, name: &str, paragraphs: &[&str]) -> PathBuf {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Document, Object, Stream};

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! { "F1" => font_id },
    });

    let mut ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 12.into()]),
        Operation::new("TL", vec![14.into()]),
    ];
    for (index, paragraph) in paragraphs.iter().enumerate() {
        let y = 700 - index as i32 * 60;
        ops.push(Operation::new(
            "Td",
            vec![72.into(), y.into()],
        ));
        ops.push(Operation::new("Tj", vec![Object::string_literal(*paragraph)]));
    }
    ops.push(Operation::new("ET", vec![]));

    let content = Content { operations: ops }.encode().expect("собрать поток");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "Contents" => content_id,
        "Resources" => resources_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let output = sandbox.path(&format!("{name}.pdf"));
    doc.save(&output).expect("записать PDF");
    output
}

/// Служба, отвечающая пустотой, не должна прогоняться через весь документ.
///
/// Пустой перевод — это отказ: служба ответила, но перевода не дала. Если
/// считать его успехом, защита «три отказа подряд» не срабатывает, и документ
/// на сотни абзацев прогоняется сотнями запросов впустую.
#[test]
fn a_service_that_answers_with_nothing_is_stopped_early() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("empty-translation");
    let pdf = make_paragraphs_pdf(
        &sandbox,
        "empty",
        &[
            "First paragraph of the document.",
            "Second paragraph of the document.",
            "Third paragraph of the document.",
            "Fourth paragraph of the document.",
            "Fifth paragraph of the document.",
        ],
    );

    // Абзацев должно быть больше двух — иначе проверка ничего не говорит.
    let blocks: Vec<layout::TextBlock> = {
        let document = pdfium_engine::open(&pdf, None).expect("открыть исходник");
        let page = document.pages().get(0).expect("первая страница");
        layout::extract_page(&page, 1).expect("разобрать вёрстку")
    };
    let translatable = blocks.iter().filter(|block| block.translatable).count();
    assert!(
        translatable >= 3,
        "абзацев мало для проверки: {translatable}"
    );

    let calls = std::sync::atomic::AtomicUsize::new(0);
    let output = sandbox.path("translated.pdf");
    let result = translate::translate_document_with(
        &source(&pdf),
        &translate::DocumentTranslationOptions::default(),
        &output,
        &std::sync::atomic::AtomicBool::new(false),
        &|_| {},
        &|_, _| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(translate::TranslationResult {
                text: "   ".to_string(),
                provider: "подставной".into(),
                source: "en".into(),
                target: "ru".into(),
                characters: 0,
                elapsed_ms: 0,
            })
        },
        None,
    );

    assert!(result.is_err(), "перевод пустотой обязан кончиться ошибкой");
    let asked = calls.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        asked < translatable,
        "службу спросили {asked} раз при {translatable} абзацах — пустой ответ считается успехом"
    );
}

#[test]
fn a_long_translation_goes_into_the_margin_but_not_into_the_neighbour() {    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("translate-fit");
    // Плашка начинается на 350 пт, зазор до соседа — 6 пт: правее 344
    // перевод заходить не имеет права.
    let obstacle = [350.0, 630.0, 180.0, 100.0];
    // Вторая строка не короче первой: иначе разбор вёрстки примет её за
    // конец абзаца и разрежет его надвое.
    let pdf = make_column_pdf(
        &sandbox,
        "column",
        &[
            "The quick brown fox jumps over the",
            "lazy dog while the old farmer sits and",
            "watches from the porch of his house.",
        ],
        obstacle,
    );
    let output = sandbox.path("translated.pdf");

    let original: Vec<layout::TextBlock> = {
        let document = pdfium_engine::open(&pdf, None).expect("открыть исходник");
        let page = document.pages().get(0).expect("первая страница");
        layout::extract_page(&page, 1).expect("разобрать вёрстку")
    };
    let paragraphs: Vec<_> = original.iter().filter(|block| block.translatable).collect();
    assert_eq!(
        paragraphs.len(),
        1,
        "разбор вёрстки разрезал абзац — условия теста не те: {:?}",
        paragraphs.iter().map(|b| b.plain()).collect::<Vec<_>>()
    );
    let paragraph = paragraphs[0];
    assert_eq!(paragraph.line_count, 3);

    let report = translate::translate_document_with(
        &source(&pdf),
        &translate::DocumentTranslationOptions::default(),
        &output,
        &std::sync::atomic::AtomicBool::new(false),
        &|_| {},
        &stretching_translator,
        None,
    )
    .expect("перевести документ");

    let block = report
        .blocks
        .iter()
        .find(|block| !block.skipped)
        .expect("абзац не переведён");
    assert_eq!(
        block.stage,
        Some(FitStage::Overflow),
        "перевод длиннее предельного сжатия, а в поля не вышли"
    );
    assert!(!block.overflow, "в полях место есть, а перевод не уложился");
    assert_eq!(report.expanded_blocks, 1);
    // Сжатие перед выходом в поля исчерпано до пределов — поля последняя
    // уступка, а не первая.
    assert!((block.font_scale - 0.88).abs() < 1e-3, "кегль {}", block.font_scale);
    assert!((block.horizontal - 0.85).abs() < 1e-3, "масштаб {}", block.horizontal);

    // Перечитываем другим движком: писал lopdf, читает PDFium.
    let layer = info::page_text_layer(&output, None, 1).expect("прочитать текстовый слой");
    let joined: String = layer
        .lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(joined.contains("перевод"), "перевода на странице нет: {joined}");
    assert!(!joined.contains("quick"), "оригинал остался на странице: {joined}");
    assert!(layer.lines.len() <= 3, "добавились строки: {}", layer.lines.len());

    let limit = obstacle[0] - 6.0;
    let planned = paragraph.rect.x1 + block.expanded_by;
    let widest = layer
        .lines
        .iter()
        .map(|line| line.left + line.width)
        .fold(0.0f32, f32::max);

    // Сосед цел.
    assert!(widest <= limit + 0.5, "перевод залез на плашку: {widest} при пределе {limit}");
    // PDFium понял `Tc` и `Tz` так же, как их посчитал каскад. Если бы
    // трекинг и масштаб считались независимо, строка вышла бы уже плана;
    // если бы `Tz` не попал в поток — шире. А поскольку расширение берётся
    // наименьшее достаточное, самая длинная строка обязана встать в рамку
    // почти вплотную.
    assert!(
        (widest - planned).abs() < 3.0,
        "самая широкая строка кончается на {widest}, а план отводил {planned}"
    );
}

/// Абзац колонки с плашкой справа — для перевода на повёрнутых листах.
const COLUMN: [&str; 3] = [
    "The quick brown fox jumps over the",
    "lazy dog while the old farmer sits and",
    "watches from the porch of his house.",
];

/// Абзацы страницы так, как их видит перевод.
fn paragraphs(path: &Path) -> Vec<layout::TextBlock> {
    let document = pdfium_engine::open(path, None).expect("открыть документ");
    let page = document.pages().get(0).expect("первая страница");
    layout::extract_page(&page, 1)
        .expect("разобрать вёрстку")
        .into_iter()
        .filter(|block| block.translatable)
        .collect()
}

/// Альбомный лист: `/Rotate` плюс встречный `cm`, и строки в файле идут вдоль
/// оси Y или задом наперёд. На экране лист тот же, что и прямой, — значит, и
/// перевод обязан лечь туда же: те же строки, на тех же местах, с тем же
/// сжатием и тем же выходом в поля до той же плашки. Прежде разбор вёрстки
/// такой текст пропускал целиком, и страница оставалась непереведённой.
#[test]
fn a_counter_rotated_page_is_translated_exactly_like_the_upright_one() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("translate-rotated");
    let obstacle = [350.0, 630.0, 180.0, 100.0];
    let pdf = make_column_pdf(&sandbox, "column", &COLUMN, obstacle);
    let run = |input: &Path, output: &Path| {
        translate::translate_document_with(
            &source(input),
            &translate::DocumentTranslationOptions::default(),
            output,
            &std::sync::atomic::AtomicBool::new(false),
            &|_| {},
            &stretching_translator,
            None,
        )
        .expect("перевести документ")
    };

    let upright_output = sandbox.path("прямо-перевод.pdf");
    let upright = run(&pdf, &upright_output);
    let upright_block = upright.blocks.iter().find(|block| !block.skipped).expect("абзац не переведён");
    assert_eq!(
        upright_block.stage,
        Some(FitStage::Overflow),
        "условия теста не те: прямой абзац в поля не вышел, и плашку проверять нечем"
    );
    let expected = info::page_text_layer(&upright_output, None, 1).expect("слой прямого перевода");

    for rotation in [90, 180, 270] {
        let rotated = sandbox.path(&format!("повёрнут-{rotation}.pdf"));
        counter_rotate(&pdf, rotation, &rotated);
        let direction = info::Direction::upright(rotation);
        assert_ne!(direction, info::Direction::Right);

        // Разбор видит тот же абзац — в своём направлении, а не буквой на строку.
        let original = paragraphs(&rotated);
        assert_eq!(
            original.iter().map(|block| (block.direction, block.line_count)).collect::<Vec<_>>(),
            [(direction, 3)],
            "/Rotate {rotation}: {:?}",
            original.iter().map(|block| block.plain()).collect::<Vec<_>>()
        );

        let output = sandbox.path(&format!("повёрнут-{rotation}-перевод.pdf"));
        let report = run(&rotated, &output);
        let block = report.blocks.iter().find(|block| !block.skipped).expect("абзац не переведён");
        // Каскад прошёл те же ступени: ширина вдоль строки та же, а плашка,
        // повёрнутая вместе с листом, остановила рост там же.
        assert_eq!(block.stage, upright_block.stage, "/Rotate {rotation}");
        assert!(!block.overflow, "/Rotate {rotation}: перевод не уложился");
        assert!((block.font_scale - upright_block.font_scale).abs() < 1e-3, "/Rotate {rotation}");
        assert!((block.horizontal - upright_block.horizontal).abs() < 1e-3, "/Rotate {rotation}");
        assert!(
            (block.expanded_by - upright_block.expanded_by).abs() < 0.1,
            "/Rotate {rotation}: в поля вышли на {} против {}",
            block.expanded_by,
            upright_block.expanded_by
        );

        // Перечитывает PDFium: строки стоят на экране прямо и там же, где
        // перевод прямой страницы.
        let layer = info::page_text_layer(&output, None, 1).expect("слой повёрнутого перевода");
        assert_eq!(layer.rotation, rotation);
        assert_eq!(layer.lines.len(), expected.lines.len(), "/Rotate {rotation}: {:?}", layer.lines);
        for (line, wanted) in layer.lines.iter().zip(&expected.lines) {
            assert_eq!(line.text, wanted.text, "/Rotate {rotation}");
            assert!(
                line.width > line.height * 5.0,
                "/Rotate {rotation}: строка перевода стоит торчком: {line:?}"
            );
            assert!(
                (line.left - wanted.left).abs() < 1.0
                    && (line.top - wanted.top).abs() < 1.0
                    && (line.width - wanted.width).abs() < 1.0
                    && (line.height - wanted.height).abs() < 1.0,
                "/Rotate {rotation}: строка уехала: {line:?} против {wanted:?}"
            );
        }
        let joined: String = layer.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join(" ");
        assert!(!joined.contains("quick"), "/Rotate {rotation}: оригинал остался на странице: {joined}");
        // Плашка цела и здесь: правее неё на экране перевода нет.
        let widest = layer.lines.iter().map(|line| line.left + line.width).fold(0.0f32, f32::max);
        assert!(widest <= obstacle[0] - 6.0 + 0.5, "/Rotate {rotation}: перевод залез на плашку: {widest}");

        // Разбор вёрстки читает перевод в том же направлении и тем же текстом.
        let again = paragraphs(&output);
        assert!(
            again.iter().all(|block| block.direction == direction),
            "/Rotate {rotation}: {:?}",
            again.iter().map(|block| block.direction).collect::<Vec<_>>()
        );
        let read: Vec<String> = again.iter().map(|block| block.plain()).collect();
        assert_eq!(read.join(" "), joined, "/Rotate {rotation}");
    }
}

/// Подпись на левом поле, повёрнутая на четверть, — как штамп arXiv: копия
/// абзаца вполовину, строки снизу вверх. Переводятся оба абзаца, и каждый
/// ложится в своём направлении: основной — поперёк листа, подпись — вдоль
/// поля, внутри своей рамки или дальше по своей строке, но не поперёк неё.
#[test]
fn a_margin_note_turned_on_its_side_is_translated_along_its_own_line() {
    if !pdfium_engine::is_available() {
        return;
    }
    const PHRASE: &str = "Лиса перепрыгнула через собаку, пока фермер смотрел с крыльца";
    let sandbox = Sandbox::new("translate-margin-note");
    let pdf = make_column_pdf(&sandbox, "column", &COLUMN, [400.0, 100.0, 50.0, 50.0]);
    let mixed = sandbox.path("с-подписью.pdf");
    overlay_copy(&pdf, "0 0.5 -0.5 0 405 300", &mixed);

    let original = paragraphs(&mixed);
    assert_eq!(
        original.iter().map(|block| block.direction).collect::<Vec<_>>(),
        [info::Direction::Right, info::Direction::Up],
        "первым обязан идти текст, стоящий прямо: {:?}",
        original.iter().map(|block| block.plain()).collect::<Vec<_>>()
    );
    assert_eq!(original[0].plain(), original[1].plain(), "подпись прочитана не так, как основной текст");
    let note = original[1].rect;
    assert!(note.height() > note.width() * 3.0 && note.x1 < 80.0, "подпись не на поле: {note:?}");

    let output = sandbox.path("перевод.pdf");
    let report = translate::translate_document_with(
        &source(&mixed),
        &translate::DocumentTranslationOptions::default(),
        &output,
        &std::sync::atomic::AtomicBool::new(false),
        &|_| {},
        &fixed_translator(PHRASE, "ru"),
        None,
    )
    .expect("перевести документ");
    let translated: Vec<_> = report.blocks.iter().filter(|block| !block.skipped).collect();
    assert_eq!(translated.len(), 2, "переведены не оба абзаца: {:?}", report.blocks);
    assert!(translated.iter().all(|block| !block.overflow), "{translated:?}");
    // Отчёт идёт в порядке абзацев: основной, затем подпись.
    let expanded = translated[1].expanded_by;

    // Перечитывает PDFium: строки поперёк листа — основной перевод, вдоль
    // поля — перевод подписи.
    let layer = info::page_text_layer(&output, None, 1).expect("текстовый слой перевода");
    let (along, across): (Vec<_>, Vec<_>) = layer.lines.iter().partition(|line| line.height > line.width);
    let text = |lines: &[&info::TextLineBox]| lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join(" ");
    assert_eq!(text(&across), PHRASE, "основной перевод: {across:?}");
    assert_eq!(text(&along), PHRASE, "перевод подписи: {along:?}");

    // Подпись осталась на поле: поперёк своих строк — в исходной рамке,
    // вдоль — от исходного начала и не дальше, чем позволил выход в поля.
    let turned: Vec<_> = paragraphs(&output)
        .into_iter()
        .filter(|block| block.direction == info::Direction::Up)
        .collect();
    assert_eq!(
        turned.iter().map(|block| block.plain()).collect::<Vec<_>>().join(" "),
        PHRASE,
        "разбор вёрстки читает перевод подписи не так"
    );
    for block in &turned {
        let r = block.rect;
        assert!(
            r.x0 >= note.x0 - 1.0 && r.x1 <= note.x1 + 1.0,
            "подпись вышла поперёк своих строк: {r:?} против {note:?}"
        );
        assert!(
            r.y0 >= note.y0 - 1.0 && r.y1 <= note.y1 + expanded + 1.0,
            "подпись ушла вдоль строк дальше разрешённого: {r:?} против {note:?} и {expanded} пт полей"
        );
    }
}

/// Составные шрифты документа: имя, размер файла шрифта и то, как коды
/// переводятся в глифы.
struct EmbeddedFont {
    base_font: String,
    program_len: usize,
    /// `CIDToGIDMap` — поток, а не `/Identity`: шрифт перенумерован.
    remapped: bool,
}

fn embedded_fonts(path: &Path) -> Vec<EmbeddedFont> {
    let doc = lopdf::Document::load(path).expect("перечитать PDF");
    let mut fonts = Vec::new();
    for object in doc.objects.values() {
        let Ok(dict) = object.as_dict() else { continue };
        if dict.get(b"Subtype").and_then(|s| s.as_name()).ok() != Some(b"CIDFontType2".as_slice()) {
            continue;
        }
        let base_font = String::from_utf8_lossy(dict.get(b"BaseFont").unwrap().as_name().unwrap()).into_owned();
        let descriptor = doc
            .get_dictionary(dict.get(b"FontDescriptor").unwrap().as_reference().unwrap())
            .unwrap();
        let program = doc
            .get_object(descriptor.get(b"FontFile2").unwrap().as_reference().unwrap())
            .unwrap()
            .as_stream()
            .unwrap();
        let bytes = program.decompressed_content().unwrap_or_else(|_| program.content.clone());
        let remapped = matches!(dict.get(b"CIDToGIDMap"), Ok(lopdf::Object::Reference(_)));
        fonts.push(EmbeddedFont {
            base_font,
            program_len: bytes.len(),
            remapped,
        });
    }
    fonts
}

/// `pdftotext` из xpdf — второй движок для проверки порядка чтения.
///
/// Путь из `MARINPDF_PDFTOTEXT`, иначе тот, что ставит Git для Windows (там
/// xpdf 4.06), иначе из `PATH`. Именно xpdf, а не poppler: на нём проверено,
/// что лигатура справа налево читается из `ToUnicode` в порядке чтения.
/// Нет ни одного — `None`, и тест порядок не проверяет.
fn xpdf_pdftotext() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(explicit) = std::env::var_os("MARINPDF_PDFTOTEXT") {
        candidates.push(explicit.into());
    }
    candidates.push(PathBuf::from(r"C:\Program Files\Git\mingw64\bin\pdftotext.exe"));
    candidates.push(PathBuf::from("pdftotext"));
    candidates.into_iter().find(|tool| is_xpdf(tool))
}

/// Годится только xpdf: в `PATH` нередко лежит poppler, а он разворачивает
/// лигатуру «лям-алиф» вместе с прогоном — как PDFium, и точно так же не
/// говорит ничего о файле. Раньше помощник брал первый отвечающий
/// `pdftotext`, и на машине без xpdf тест падал на чужом движке.
fn is_xpdf(tool: &Path) -> bool {
    let Ok(run) = std::process::Command::new(tool).arg("-v").output() else {
        return false;
    };
    let banner = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    )
    .to_lowercase();
    banner.contains("xpdf") && !banner.contains("poppler")
}

/// Строки, которые рисует наш шрифт перевода (`/MPTR…`): коды глифов.
fn translation_glyphs(path: &Path) -> Vec<u16> {
    let doc = lopdf::Document::load(path).expect("перечитать PDF");
    let page_id = *doc.get_pages().values().next().expect("страница");
    // Потоки страницы, уже распакованные и склеенные.
    let content = doc.get_page_content(page_id);
    let content = lopdf::content::Content::decode(&content).expect("разобрать поток");
    let mut ours = false;
    let mut glyphs = Vec::new();
    let take = |object: &lopdf::Object, glyphs: &mut Vec<u16>| {
        if let lopdf::Object::String(bytes, _) = object {
            glyphs.extend(bytes.chunks(2).map(|pair| u16::from_be_bytes([pair[0], pair[1]])));
        }
    };
    for operation in &content.operations {
        match operation.operator.as_str() {
            "Tf" => {
                let name = operation.operands[0].as_name().unwrap_or_default();
                ours = name.starts_with(b"MPTR");
            }
            "Tj" if ours => take(&operation.operands[0], &mut glyphs),
            "TJ" if ours => {
                for item in operation.operands[0].as_array().unwrap() {
                    take(item, &mut glyphs);
                }
            }
            _ => {}
        }
    }
    glyphs
}

/// Подставной переводчик, отвечающий одной и той же фразой.
fn fixed_translator(
    phrase: &'static str,
    target: &'static str,
) -> impl Fn(&str, &translate::TranslationConfig) -> marinpdf_lib::error::AppResult<translate::TranslationResult> {
    move |_text, _config| {
        Ok(translate::TranslationResult {
            characters: phrase.chars().count() as u32,
            text: phrase.to_string(),
            provider: "подставной".into(),
            source: "en".into(),
            target: target.into(),
            elapsed_ms: 0,
        })
    }
}

/// Кириллический водяной знак внедряет подмножество, а не мегабайтный Arial,
/// и рисует им **те же** глифы. Второе проверяется рамками: PDFium считает
/// тесную рамку знака по контуру глифа, и глиф не той буквы — или `.notdef`
/// от перепутанной таблицы `CIDToGIDMap` — дал бы рамку другого размера.
#[test]
fn a_watermark_embeds_a_subset_that_draws_the_right_glyphs() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("subset");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let output = sandbox.path("watermarked.pdf");
    let text = "Щука ёж Фрау";
    let options = edit::WatermarkOptions {
        text: Some(text.into()),
        image_path: None,
        pages: None,
        font_size: 60.0,
        font_family: Some("sans".into()),
        color: "#000000".into(),
        opacity: 1.0,
        rotation: 0.0,
        anchor: Default::default(),
        margin: 20.0,
        scale: 0.5,
        tile: false,
        behind: false,
    };
    edit::watermark(&source(&pdf), &options, &output).expect("нанести знак");

    let fonts = embedded_fonts(&output);
    assert_eq!(fonts.len(), 1);
    let font = &fonts[0];
    assert!(font.base_font.contains("+Arial"), "подмножество без метки: {}", font.base_font);
    assert!(font.remapped, "подмножество перенумеровано, а таблицы номеров нет");
    assert!(font.program_len < 60_000, "внедрено {} байт — это не подмножество", font.program_len);

    let arial = std::fs::read(r"C:\Windows\Fonts\arial.ttf").expect("Arial");
    let face = ttf_parser::Face::parse(&arial, 0).unwrap();
    let scale = 60.0 / face.units_per_em() as f32;

    let document = pdfium_engine::open(&output, None).expect("открыть результат");
    let page = document.pages().get(0).unwrap();
    let chars = page.text().unwrap();
    let mut checked = 0;
    for ch in chars.chars().iter() {
        let Some(value) = ch.unicode_char() else { continue };
        if value.is_whitespace() || !text.contains(value) {
            continue;
        }
        let bounds = ch.tight_bounds().expect("рамка знака");
        let glyph = face.glyph_index(value).unwrap();
        let expected = face.glyph_bounding_box(glyph).unwrap();
        let width = (expected.x_max - expected.x_min) as f32 * scale;
        let height = (expected.y_max - expected.y_min) as f32 * scale;
        let (got_w, got_h) = (bounds.width().value, bounds.height().value);
        assert!(
            (got_w - width).abs() < 1.0 && (got_h - height).abs() < 1.0,
            "«{value}»: рамка {got_w:.1}×{got_h:.1}, у глифа Arial {width:.1}×{height:.1}"
        );
        checked += 1;
    }
    assert_eq!(checked, text.chars().filter(|c| !c.is_whitespace()).count(), "PDFium прочёл не все знаки");
}

/// Арабский перевод: буквы в контекстных формах, строки прижаты к правому
/// краю, а `ToUnicode` возвращает те же буквы, что были в переводе.
#[test]
fn an_arabic_translation_is_joined_and_set_from_the_right() {
    if !pdfium_engine::is_available() {
        return;
    }
    const ARABIC: &str = "هذه فقرة مترجمة إلى العربية لاختبار التشكيل والاتجاه من اليمين إلى اليسار";
    let sandbox = Sandbox::new("translate-ar");
    let pdf = make_column_pdf(
        &sandbox,
        "column",
        &[
            "The quick brown fox jumps over the",
            "lazy dog while the old farmer sits and",
            "watches from the porch of his house.",
        ],
        [400.0, 100.0, 50.0, 50.0],
    );
    let output = sandbox.path("translated.pdf");
    let mut options = translate::DocumentTranslationOptions::default();
    options.config.target = "ar".into();
    let report = translate::translate_document_with(
        &source(&pdf),
        &options,
        &output,
        &std::sync::atomic::AtomicBool::new(false),
        &|_| {},
        &fixed_translator(ARABIC, "ar"),
        None,
    )
    .expect("перевести документ");
    let block = report.blocks.iter().find(|block| !block.skipped).expect("абзац не переведён");
    assert!(!block.overflow);

    // Формы: изолированная форма буквы — это её глиф по `cmap`. Если глифы
    // потока с ними совпадают, шейпинга не было.
    let arial = std::fs::read(r"C:\Windows\Fonts\arial.ttf").expect("Arial");
    let face = ttf_parser::Face::parse(&arial, 0).unwrap();
    let isolated: std::collections::HashSet<u16> = ARABIC
        .chars()
        .filter_map(|c| face.glyph_index(c).map(|g| g.0))
        .collect();
    let letters = ARABIC.chars().filter(|c| !c.is_whitespace()).count();
    let glyphs = translation_glyphs(&output);
    let joined = glyphs.iter().filter(|g| !isolated.contains(g)).count();
    assert!(joined * 2 > letters, "контекстных форм {joined} из {letters} букв");

    // Буквы те же — через `ToUnicode`, без оглядки на порядок.
    let layer = info::page_text_layer(&output, None, 1).expect("текстовый слой");
    let mut read: Vec<char> = layer.lines.iter().flat_map(|l| l.text.chars()).filter(|c| !c.is_whitespace()).collect();
    let mut wanted: Vec<char> = ARABIC.chars().filter(|c| !c.is_whitespace()).collect();
    read.sort_unstable();
    wanted.sort_unstable();
    assert_eq!(read, wanted, "буквы перевода не читаются обратно");

    // И порядок чтения. Глифы в потоке стоят слева направо, как их видно, а
    // значение лигатуры «лям-алиф» в `ToUnicode` записано в порядке чтения.
    // Сверяем по xpdf: PDFium разворачивает прогон вместе с буквами лигатуры
    // и читает «الختبار» вместо «لاختبار» — это его особенность, её
// компенсирует наш текстовый слой, а не файл: порядок справа налево задаёт
// именно наш слой, а не запись в PDF.
    match xpdf_pdftotext() {
        Some(tool) => {
            let run = std::process::Command::new(&tool)
                .args(["-enc", "UTF-8"])
                .arg(&output)
                .arg("-")
                .output()
                .expect("запустить pdftotext");
            let text = String::from_utf8_lossy(&run.stdout);
            // xpdf обрамляет строку справа налево знаками направления U+202B…U+202C.
            let words: Vec<&str> = text
                .split(|c: char| c.is_whitespace() || ('\u{202A}'..='\u{202E}').contains(&c))
                .filter(|word| !word.is_empty())
                .collect();
            assert_eq!(
                words,
                ARABIC.split_whitespace().collect::<Vec<_>>(),
                "xpdf читает арабский не в порядке чтения"
            );
        }
        None => eprintln!("xpdf (pdftotext) не найден — порядок чтения арабского не проверен"),
    }

    // Справа налево: все строки кончаются у правого края рамки.
    let original: Vec<layout::TextBlock> = {
        let document = pdfium_engine::open(&pdf, None).expect("открыть исходник");
        let page = document.pages().get(0).expect("первая страница");
        layout::extract_page(&page, 1).expect("разобрать вёрстку")
    };
    let right = original.iter().find(|b| b.translatable).unwrap().rect.x1 + block.expanded_by;
    assert!(layer.lines.len() >= 2, "ждали больше одной строки: {}", layer.lines.len());
    for line in &layer.lines {
        let end = line.left + line.width;
        assert!((end - right).abs() < 3.0, "строка кончается на {end}, край рамки {right}");
    }

    // Порядок чтения: слова строк сверху вниз — это слова перевода. Каждая
    // арабская буква стоит левее предыдущей, и разбор, ждавший её справа,
    // рвал слово на куски по кеглю, а куски строки ставил слева направо.
    let wanted: Vec<&str> = ARABIC.split_whitespace().collect();
    let read: Vec<&str> = layer.lines.iter().flat_map(|l| l.text.split_whitespace()).collect();
    assert_eq!(read, wanted, "текстовый слой читает арабский не по порядку");

    // Разбор вёрстки для перевода: один абзац — короткая последняя строка
    // справа налево кончается слева, — и текст в порядке чтения.
    let blocks: Vec<layout::TextBlock> = {
        let document = pdfium_engine::open(&output, None).expect("открыть перевод");
        let page = document.pages().get(0).expect("первая страница");
        layout::extract_page(&page, 1).expect("разобрать вёрстку перевода")
    };
    assert_eq!(blocks.len(), 1, "абзац разобран на {}: {:?}", blocks.len(), blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
    assert_eq!(blocks[0].text.split_whitespace().collect::<Vec<_>>(), wanted, "разбор вёрстки читает арабский не по порядку");
}

/// Перевод на язык с иероглифами набирается своим шрифтом, внедрённым
/// подмножеством, и переносится между знаками.
fn check_cjk_translation(target: &'static str, phrase: &'static str, font_file: &str, marker: &str) {
    if !pdfium_engine::is_available() || !Path::new(font_file).exists() {
        return;
    }
    let sandbox = Sandbox::new(&format!("translate-{target}"));
    let pdf = make_column_pdf(
        &sandbox,
        "column",
        &[
            "The quick brown fox jumps over the",
            "lazy dog while the old farmer sits and",
            "watches from the porch of his house.",
        ],
        [400.0, 100.0, 50.0, 50.0],
    );
    let output = sandbox.path("translated.pdf");
    let mut options = translate::DocumentTranslationOptions::default();
    options.config.target = target.into();
    let report = translate::translate_document_with(
        &source(&pdf),
        &options,
        &output,
        &std::sync::atomic::AtomicBool::new(false),
        &|_| {},
        &fixed_translator(phrase, target),
        None,
    )
    .expect("перевести документ");
    let block = report.blocks.iter().find(|block| !block.skipped).expect("абзац не переведён");
    assert!(!block.overflow, "{target}: перевод не уложился: {:?}", block.stage);

    let fonts = embedded_fonts(&output);
    assert!(
        fonts.iter().any(|f| f.base_font.contains(marker)),
        "{target}: шрифт письменности не внедрён: {:?}",
        fonts.iter().map(|f| &f.base_font).collect::<Vec<_>>()
    );
    let size = std::fs::metadata(&output).unwrap().len();
    assert!(size < 300_000, "{target}: документ весит {size} байт — коллекция внедрена целиком?");

    let layer = info::page_text_layer(&output, None, 1).expect("текстовый слой");
    let read: String = layer.lines.iter().map(|l| l.text.as_str()).collect::<String>().replace(' ', "");
    assert_eq!(read, phrase.replace(' ', ""), "{target}: перевод читается не так, как записан");
    assert!(
        (2..=3).contains(&layer.lines.len()),
        "{target}: переноса нет или он лишний: {} строк",
        layer.lines.len()
    );
}

#[test]
fn a_chinese_translation_gets_a_cjk_font_and_wraps_between_characters() {
    check_cjk_translation(
        "zh",
        "人工智能翻译的结果需要在原始文档的版面中保持相同的位置和字号，这是排版中最困难的部分之一。",
        r"C:\Windows\Fonts\msyh.ttc",
        "+MicrosoftYaHei",
    );
}

#[test]
fn a_japanese_translation_gets_a_japanese_font() {
    check_cjk_translation(
        "ja",
        "人工知能による翻訳の結果は、元の文書のレイアウトで同じ位置と文字サイズを保つ必要があります。",
        r"C:\Windows\Fonts\YuGothR.ttc",
        "+YuGothic",
    );
}

#[test]
fn a_korean_translation_gets_a_korean_font() {
    check_cjk_translation(
        "ko",
        "인공지능 번역 결과는 원본 문서의 같은 위치와 글자 크기를 유지해야 합니다.",
        r"C:\Windows\Fonts\malgun.ttf",
        "+MalgunGothic",
    );
}

/// Водяной знак по-китайски: обобщённая гарнитура уступает шрифту с
/// иероглифами, и знак читается обратно тем же текстом.
#[test]
fn a_chinese_watermark_gets_a_font_with_ideographs() {
    if !pdfium_engine::is_available() || !Path::new(r"C:\Windows\Fonts\msyhbd.ttc").exists() {
        return;
    }
    let sandbox = Sandbox::new("watermark-zh");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let output = sandbox.path("watermarked.pdf");
    let options = edit::WatermarkOptions {
        text: Some("机密文件".into()),
        image_path: None,
        pages: None,
        font_size: 48.0,
        font_family: Some("sans-bold".into()),
        color: "#FF0000".into(),
        opacity: 0.6,
        rotation: 0.0,
        anchor: Default::default(),
        margin: 20.0,
        scale: 0.5,
        tile: false,
        behind: false,
    };
    edit::watermark(&source(&pdf), &options, &output).expect("нанести знак");

    let fonts = embedded_fonts(&output);
    assert!(
        fonts.iter().any(|f| f.base_font.contains("+MicrosoftYaHei-Bold")),
        "{:?}",
        fonts.iter().map(|f| &f.base_font).collect::<Vec<_>>()
    );
    let text = info::extract_text(&output, None, None).expect("текст должен извлекаться");
    assert!(text.contains("机密文件"), "знак читается как {text:?}");
}

/// Текстовый файл по-китайски: строки переносятся между знаками и не выходят
/// за поля, ни один знак не теряется.
#[test]
fn a_chinese_text_file_wraps_between_characters() {
    if !pdfium_engine::is_available() || !Path::new(r"C:\Windows\Fonts\msyh.ttc").exists() {
        return;
    }
    let sandbox = Sandbox::new("text-zh");
    let output = sandbox.path("text.pdf");
    let text = "人工智能翻译的结果需要在原始文档的版面中保持相同的位置和字号，这是排版中最困难的部分之一。".repeat(3);
    convert_to::text_to_pdf(&text, &Default::default(), &output).expect("собрать текстовый PDF");

    let fonts = embedded_fonts(&output);
    assert!(fonts.iter().any(|f| f.base_font.contains("+MicrosoftYaHei")));
    let layer = info::page_text_layer(&output, None, 1).expect("текстовый слой");
    assert!(layer.lines.len() >= 3, "абзац без пробелов не перенёсся: {} строк", layer.lines.len());
    // A4 без полей по 56,7 пт с каждой стороны.
    let usable = 595.0 - 2.0 * 56.7;
    for line in &layer.lines {
        assert!(line.width <= usable + 1.0, "строка шириной {} при поле {usable}", line.width);
    }
    let read: String = layer.lines.iter().map(|l| l.text.as_str()).collect::<String>().replace(' ', "");
    assert_eq!(read, text);
}

#[test]
fn ocr_engine_probe_never_panics() {
    // Языкового пакета в системе может не быть — важно, что опрос это
    // переживает и всегда объясняет, что делать.
    let engine = ocr::engine_info();
    assert!(!engine.hint.is_empty());
    if engine.available {
        assert!(!engine.languages.is_empty());
        assert!(engine.max_image_dimension > 0);
    } else {
        assert!(engine.languages.is_empty());
    }
}

#[test]
fn pdfium_reports_its_state() {
    // Строка состояния показывает эту величину; она не должна быть пустой ни
    // при каком раскладе.
    let version = pdfium_engine::version_info();
    assert!(!version.is_empty());
}

/// Сколько тёмных пикселей в области страницы. Область — в пунктах от левого
/// верхнего угла, как её видит пользователь.
///
/// Нужна там, где важно не то, что написано в файле, а то, что видно на
/// бумаге: пропали ли соседние слова после анонимизации, текстом они остались
/// или картинкой — глазу всё равно, а тесту нужно проверить именно глаз.
fn ink_in_region(path: &Path, page_number: u32, left: f32, top: f32, width: f32, height: f32) -> u32 {
    let doc = pdfium_engine::open(path, None).expect("открыть документ");
    let page = doc.pages().get((page_number - 1) as i32).expect("страница");
    let page_width = page.width().value;
    let page_height = page.height().value;
    let image = info::render_page_image(&page, 150).expect("нарисовать страницу").to_luma8();

    let sx = image.width() as f32 / page_width;
    let sy = image.height() as f32 / page_height;
    let x0 = (left * sx).max(0.0) as u32;
    let x1 = ((left + width) * sx).min(image.width() as f32) as u32;
    let y0 = (top * sy).max(0.0) as u32;
    let y1 = ((top + height) * sy).min(image.height() as f32) as u32;

    let mut count = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            if image.get_pixel(x, y)[0] < 128 {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn redaction_keeps_the_neighbouring_words() {
    if !pdfium_engine::is_available() {
        return;
    }

    let sandbox = Sandbox::new("redact-neighbours");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let with_text = sandbox.path("with-text.pdf");

    // Одна строка — один текстовый объект. Именно на этом ломалась прежняя
    // анонимизация: она снимала объект целиком, и вместе с адресом со страницы
    // исчезала вся строка.
    let stamps = edit::StampSet {
        texts: vec![edit::TextStamp {
            page: 1,
            x: 40.0,
            y: 600.0,
            text: "Договор подписан ivanov@example.com в среду".into(),
            font_size: 14.0,
            font_family: None,
            color: "#000000".into(),
            rotation: 0.0,
        }],
        shapes: Vec::new(),
        images: Vec::new(),
    };
    edit::apply_stamps(&source(&pdf), &stamps, &with_text).expect("подготовка страницы");

    // Слово «Договор» стоит в начале строки: смотрим на первые полсотни
    // пунктов, адрес туда заведомо не попадает.
    let head = (40.0, 600.0);
    let region = |path: &Path| {
        let doc = pdfium_engine::open(path, None).expect("открыть");
        let height = doc.pages().get(0).expect("страница").height().value;
        // Штамп задаётся в системе PDF, а измеряем сверху — переводим.
        ink_in_region(path, 1, head.0, height - head.1 - 16.0, 55.0, 22.0)
    };
    let before = region(&with_text);
    assert!(before > 20, "подготовка не удалась: чернил в начале строки {before}");

    let options = privacy::RedactOptions {
        presets: vec![privacy::PiiPreset::Email],
        ..Default::default()
    };
    let redacted = sandbox.path("redacted.pdf");
    let report = privacy::redact(&source(&with_text), &options, &redacted)
        .expect("анонимизация должна проходить");

    // Первое: адреса в файле больше нет.
    let after_text = info::extract_text(&redacted, None, None).unwrap();
    assert!(
        !after_text.contains("ivanov@example.com"),
        "адрес обязан исчезнуть, а получили: {after_text:?}"
    );

    // Второе, ради чего тест и написан: соседние слова остались на странице —
    // неважно, текстом или растровой заплаткой.
    let after = region(&redacted);
    assert!(
        after as f32 >= before as f32 * 0.6,
        "соседние слова пропали: было {before} чернил, стало {after}; \
         объектов пересобрано {}, заменено картинкой {}",
        report.objects_rewritten,
        report.objects_patched
    );
}

// ---------------------------------------------------------------------------
// Аннотации под плашками
// ---------------------------------------------------------------------------
//
// Аннотации лежат не в содержимом страницы, а в `/Annots`, и любой
// просмотрщик рисует их поверх. Цензура, которая правит только содержимое,
// оставляла заметку над замазанным словом висеть прямо на плашке — с текстом
// в `/Contents`, `/RC` и потоке `/AP`. Файл пишет то lopdf, то PDFium, а
// читаем здесь обоими: списком аннотаций PDFium и построчным обходом всех
// объектов lopdf — осиротевший объект с текстом тоже утечка.

/// Рамка слова в собственных координатах страницы — так, как её видит PDFium.
fn word_rect(path: &Path, word: &str) -> pdfdoc::Rect {
    let doc = pdfium_engine::open(path, None).expect("открыть");
    let page = doc.pages().get(0).expect("страница");
    info::page_text_lines(&page)
        .expect("строки страницы")
        .iter()
        .flat_map(|line| line.words.iter())
        .find(|candidate| candidate.text.contains(word))
        .map(|found| found.rect)
        .unwrap_or_else(|| panic!("слова «{word}» на странице нет"))
}

/// Дописывает аннотацию в `/Annots` первой страницы.
fn push_annotation(doc: &mut lopdf::Document, annotation: lopdf::ObjectId) {
    let page_id = pdfdoc::page_ids(doc)[0];
    let page = doc.get_dictionary_mut(page_id).expect("страница");
    match page.get_mut(b"Annots") {
        Ok(lopdf::Object::Array(items)) => items.push(annotation.into()),
        _ => page.set("Annots", vec![annotation.into()]),
    }
}

/// Заметка `/FreeText` так, как её ставит редактор: текст в `/Contents` и
/// `/RC`, вид — поток `/AP` со светлой подложкой и надписью `drawn`.
/// Возвращает номер объекта заметки.
///
/// Надпись в виде — латиницей и базовой Helvetica: в потоке она лежит как
/// есть, и после распаковки её видно поиском. Внедрённый шрифт записал бы
/// номера глифов, и утечку через `/AP` проверить было бы нечем.
fn add_free_text(
    doc: &mut lopdf::Document,
    rect: pdfdoc::Rect,
    text: &str,
    drawn: &str,
) -> lopdf::ObjectId {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Object, Stream};

    let font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let (width, height) = (rect.width(), rect.height());
    let operations = vec![
        Operation::new("q", vec![]),
        Operation::new("rg", vec![Object::Real(1.0), Object::Real(1.0), Object::Real(0.8)]),
        Operation::new("re", vec![0.into(), 0.into(), Object::Real(width), Object::Real(height)]),
        Operation::new("f", vec![]),
        Operation::new("BT", vec![]),
        Operation::new("rg", vec![0.into(), 0.into(), 0.into()]),
        Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), Object::Real(8.0)]),
        Operation::new("Td", vec![2.into(), 3.into()]),
        Operation::new("Tj", vec![Object::string_literal(drawn)]),
        Operation::new("ET", vec![]),
        Operation::new("Q", vec![]),
    ];
    let form = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), Object::Real(width), Object::Real(height)],
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
        },
        Content { operations }.encode().expect("поток вида"),
    ));
    let page_id = pdfdoc::page_ids(doc)[0];
    let annotation = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "FreeText",
        "Rect" => rect.to_object(),
        "P" => page_id,
        "F" => 4,
        "T" => pdfdoc::text_string("Проверяющий"),
        "Contents" => pdfdoc::text_string(text),
        "RC" => pdfdoc::text_string(&format!(
            "<body xmlns=\"http://www.w3.org/1999/xhtml\"><p>{text}</p></body>"
        )),
        "DA" => Object::string_literal("/Helv 8 Tf 0 g"),
        "AP" => dictionary! { "N" => form },
    });
    push_annotation(doc, annotation);
    annotation
}

/// Ищет строку в файле: во всех строках PDF и во всех потоках после
/// распаковки, а заодно в сырых байтах. Кириллица в строках PDF лежит в
/// UTF-16BE, поэтому ищем в обеих кодировках.
fn traces_of(path: &Path, secret: &str) -> Vec<String> {
    fn strings(object: &lopdf::Object, out: &mut Vec<Vec<u8>>) {
        match object {
            lopdf::Object::String(bytes, _) => out.push(bytes.clone()),
            lopdf::Object::Array(items) => items.iter().for_each(|item| strings(item, out)),
            lopdf::Object::Dictionary(dict) => dict.iter().for_each(|(_, value)| strings(value, out)),
            lopdf::Object::Stream(stream) => {
                stream.dict.iter().for_each(|(_, value)| strings(value, out))
            }
            _ => {}
        }
    }

    let utf8 = secret.as_bytes().to_vec();
    let utf16: Vec<u8> = secret.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let has = |bytes: &[u8]| {
        [&utf8, &utf16]
            .iter()
            .any(|needle| bytes.windows(needle.len()).any(|window| window == needle.as_slice()))
    };

    let doc = lopdf::Document::load(path).expect("lopdf читает результат");
    let mut found = Vec::new();
    for (id, object) in &doc.objects {
        let mut inside = Vec::new();
        strings(object, &mut inside);
        if inside.iter().any(|bytes| has(bytes)) {
            found.push(format!("строка в объекте {id:?}"));
        }
        if let lopdf::Object::Stream(stream) = object {
            let content = stream
                .decompressed_content()
                .unwrap_or_else(|_| stream.content.clone());
            if has(&content) {
                found.push(format!("поток {id:?}"));
            }
        }
    }
    if has(&std::fs::read(path).expect("прочитать файл")) {
        found.push("сырые байты файла".into());
    }
    found
}

/// Что PDFium видит на первой странице: вид аннотации и её текст.
fn annotations_seen(path: &Path) -> Vec<(String, String)> {
    use pdfium_render::prelude::PdfPageAnnotationCommon;

    let doc = pdfium_engine::open(path, None).expect("открыть результат");
    let page = doc.pages().get(0).expect("страница");
    page.annotations()
        .iter()
        .map(|annotation| {
            (
                format!("{:?}", annotation.annotation_type()),
                annotation.contents().unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn markup_redaction_takes_the_note_over_the_word_away() {
    if !pdfium_engine::is_available() {
        return;
    }
    use lopdf::dictionary;

    let sandbox = Sandbox::new("redact-annots");
    let plain = make_text_pdf(&sandbox, "plain", "Совершенно секретная строка документа.");
    let word = word_rect(&plain, "секретная");
    let secret = "Петров Пётр, паспорт 4510 123456";

    // Над словом — заметка с окном и ответом на неё; поодаль — чужая заметка,
    // которую трогать нельзя.
    let pdf = sandbox.path("annotated.pdf");
    {
        let mut doc = pdfdoc::load(&plain, None).expect("открыть");
        let page_id = pdfdoc::page_ids(&doc)[0];
        let note = add_free_text(&mut doc, word, secret, "Petrov 4510 123456");
        let popup = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Popup",
            "Rect" => vec![400.into(), 700.into(), 580.into(), 800.into()],
            "Parent" => note,
            "Open" => false,
        });
        doc.get_dictionary_mut(note).unwrap().set("Popup", popup);
        push_annotation(&mut doc, popup);
        // Ответ лежит далеко от плашки, но без исходной реплики он —
        // обсуждение того, что замазали.
        let reply = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Text",
            "Rect" => vec![20.into(), 20.into(), 40.into(), 40.into()],
            "P" => page_id,
            "IRT" => note,
            "Contents" => pdfdoc::text_string(&format!("Ответ: {secret}")),
        });
        push_annotation(&mut doc, reply);
        add_free_text(
            &mut doc,
            pdfdoc::Rect::new(300.0, 60.0, 500.0, 90.0),
            "Оставить на месте",
            "Keep me",
        );
        pdfdoc::save(&mut doc, &pdf).expect("записать");
    }

    // Подготовка обязана удаться, иначе тест проверял бы пустоту.
    let before = annotations_seen(&pdf);
    assert!(
        before.iter().any(|(kind, text)| kind == "FreeText" && text == secret),
        "PDFium не видит заметку над словом: {before:?}"
    );
    for trace in ["Петров", "Petrov"] {
        assert!(!traces_of(&pdf, trace).is_empty(), "«{trace}» нет в исходном файле");
    }

    // Плашка ровно по слову — в координатах экрана.
    let height = info::document_info(&pdf, None).expect("сведения").pages[0].height_pt;
    let zone = annotate::MarkupRect {
        left: word.x0,
        top: height - word.y1,
        width: word.width(),
        height: word.height(),
    };
    let output = sandbox.path("clean.pdf");
    let report = annotate::apply(
        &source(&pdf),
        &[annotate::MarkupItem {
            kind: annotate::MarkupKind::Redact,
            page: 1,
            id: None,
            rects: vec![zone],
            strokes: Vec::new(),
            color: "#000000".into(),
            width: 1.0,
            text: None,
            font_size: None,
            text_color: None,
            font_family: None,
            align: None,
            line_height: None,
            fill: None,
        }],
        &output,
    )
    .expect("замазать");

    // Писал lopdf — читает PDFium.
    let after = annotations_seen(&output);
    assert_eq!(
        after,
        vec![("FreeText".to_string(), "Оставить на месте".to_string())],
        "под плашкой обязаны уйти заметка, её окно и ответ, а чужая — остаться"
    );
    // Кириллица — из `/Contents`, `/RC` и ответа, латиница — из потока `/AP`.
    for trace in ["Петров", "Petrov"] {
        let leaks = traces_of(&output, trace);
        assert!(leaks.is_empty(), "«{trace}» осталось в файле: {leaks:?}");
    }
    assert!(!traces_of(&output, "Keep me").is_empty(), "вид чужой заметки пропал");

    // Слово под плашкой тоже ушло, а на плашке ничего не нарисовано: при
    // уцелевшей заметке её светлая подложка легла бы поверх чёрного.
    let document = pdfium_engine::open(&output, None).expect("открыть");
    let text = document.pages().get(0).expect("страница").text().expect("текст").all();
    assert!(!text.contains("секретная"), "слово осталось под плашкой: {text}");
    drop(document);
    let inset = 1.5;
    let dark = ink_in_region(
        &output,
        1,
        zone.left + inset,
        zone.top + inset,
        zone.width - inset * 2.0,
        zone.height - inset * 2.0,
    );
    let area = ((zone.width - inset * 2.0) * 150.0 / 72.0) * ((zone.height - inset * 2.0) * 150.0 / 72.0);
    assert!(
        dark as f32 >= area * 0.9,
        "плашка перекрыта: тёмных точек {dark} из примерно {area:.0}"
    );

    // Окно не считается отдельной находкой: заметка и ответ.
    assert_eq!(report.annotations_removed, 2, "{:?}", report.outcome.notes);
    assert_eq!(report.fields_removed, 0);
    assert!(
        report.outcome.notes.iter().any(|note| note.contains("аннотаций: 2")),
        "в отчёте нет пояснения: {:?}",
        report.outcome.notes
    );
}

#[test]
fn anonymization_takes_the_note_and_the_field_over_the_address_away() {
    if !pdfium_engine::is_available() {
        return;
    }
    use lopdf::{dictionary, Object};

    let sandbox = Sandbox::new("anon-annots");
    let pdf = make_pdf(&sandbox, "doc", 1);
    let stamped = sandbox.path("stamped.pdf");
    let stamps = edit::StampSet {
        texts: vec![edit::TextStamp {
            page: 1,
            x: 40.0,
            y: 560.0,
            text: "email: ivanov@example.com".into(),
            font_size: 14.0,
            font_family: None,
            color: "#000000".into(),
            rotation: 0.0,
        }],
        shapes: Vec::new(),
        images: Vec::new(),
    };
    edit::apply_stamps(&source(&pdf), &stamps, &stamped).expect("подготовка страницы");
    let address = word_rect(&stamped, "ivanov@example.com");

    // Над адресом — заметка и поле формы со значением; поодаль — второе поле,
    // которое обязано уцелеть вместе со своим значением.
    let with_annots = sandbox.path("annotated.pdf");
    {
        let mut doc = pdfdoc::load(&stamped, None).expect("открыть");
        let page_id = pdfdoc::page_ids(&doc)[0];
        add_free_text(&mut doc, address, "Иван Иванов, личный адрес", "Ivanov");
        let field = |name: &str, value: &str, rect: pdfdoc::Rect| {
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "FT" => "Tx",
                "T" => Object::string_literal(name),
                "V" => pdfdoc::text_string(value),
                "Rect" => rect.to_object(),
                "P" => page_id,
                "F" => 4,
                "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
            }
        };
        let hidden = doc.add_object(field("fio", "Сидоров Семён", address));
        let kept = doc.add_object(field(
            "city",
            "Самара",
            pdfdoc::Rect::new(300.0, 60.0, 500.0, 80.0),
        ));
        push_annotation(&mut doc, hidden);
        push_annotation(&mut doc, kept);
        let form = doc.add_object(dictionary! {
            "Fields" => vec![hidden.into(), kept.into()],
            "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
        });
        doc.catalog_mut().unwrap().set("AcroForm", form);
        pdfdoc::save(&mut doc, &with_annots).expect("записать");
    }

    let before = annotations_seen(&with_annots);
    assert_eq!(before.len(), 3, "подготовка не удалась: {before:?}");
    assert!(!traces_of(&with_annots, "Сидоров").is_empty(), "значения поля нет в исходном файле");

    let options = privacy::RedactOptions {
        presets: vec![privacy::PiiPreset::Email],
        ..Default::default()
    };
    let redacted = sandbox.path("redacted.pdf");
    let report = privacy::redact(&source(&with_annots), &options, &redacted)
        .expect("анонимизация должна проходить");

    // Писал PDFium — перечитываем им же список аннотаций, а lopdf — всё
    // остальное, вплоть до осиротевших объектов.
    let after = annotations_seen(&redacted);
    assert_eq!(after.len(), 1, "уцелеть должно только дальнее поле: {after:?}");
    assert_eq!(after[0].0, "Widget");
    for secret in ["Иванов", "Ivanov", "Сидоров"] {
        let leaks = traces_of(&redacted, secret);
        assert!(leaks.is_empty(), "«{secret}» осталось в файле: {leaks:?}");
    }
    assert!(!traces_of(&redacted, "Самара").is_empty(), "значение дальнего поля пропало");

    let doc = lopdf::Document::load(&redacted).expect("lopdf читает результат");
    let form = match doc.catalog().unwrap().get(b"AcroForm").unwrap() {
        Object::Reference(id) => doc.get_dictionary(*id).unwrap(),
        Object::Dictionary(dict) => dict,
        other => panic!("неожиданная форма: {other:?}"),
    };
    let fields = form.get(b"Fields").unwrap().as_array().unwrap();
    assert_eq!(fields.len(), 1, "в /Fields обязано остаться одно поле");

    assert_eq!(report.annotations_removed, 2, "{:?}", report.outcome.notes);
    assert_eq!(report.fields_removed, 1);
    assert!(
        report.outcome.notes.iter().any(|note| note.contains("полей формы: 1")),
        "в отчёте нет пояснения: {:?}",
        report.outcome.notes
    );
}

/// Ищет строку там, куда не смотрит [`traces_of`]: в шестнадцатеричной записи
/// (`<FEFF041F…>` — так пишут строки в потоках) и в процентах адреса
/// (`%D0%9F…`), а заодно в каждой строке PDF после раскрытия кодировки и в
/// строках-операндах потоков страниц, разобранных целиком.
fn encoded_traces_of(path: &Path, secret: &str) -> Vec<String> {
    use lopdf::content::Content;
    use lopdf::Object;

    fn hex(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().flat_map(|b| format!("{b:02X}").into_bytes()).collect()
    }
    let utf16: Vec<u8> = secret.encode_utf16().flat_map(u16::to_be_bytes).collect();
    let percent: Vec<u8> = secret
        .as_bytes()
        .iter()
        .flat_map(|b| format!("%{b:02X}").into_bytes())
        .collect();
    let needles = [hex(&utf16), hex(secret.as_bytes()), percent];
    let has = |bytes: &[u8]| {
        let upper = bytes.to_ascii_uppercase();
        needles
            .iter()
            .any(|needle| upper.windows(needle.len()).any(|window| window == needle.as_slice()))
    };
    let lower = secret.to_lowercase();

    fn strings(object: &Object, out: &mut Vec<String>) {
        match object {
            Object::String(..) => out.push(
                lopdf::decode_text_string(object)
                    .unwrap_or_else(|_| String::from_utf8_lossy(object.as_str().unwrap()).into_owned()),
            ),
            Object::Array(items) => items.iter().for_each(|item| strings(item, out)),
            Object::Dictionary(dict) => dict.iter().for_each(|(_, value)| strings(value, out)),
            Object::Stream(stream) => stream.dict.iter().for_each(|(_, value)| strings(value, out)),
            _ => {}
        }
    }

    let doc = lopdf::Document::load(path).expect("lopdf читает результат");
    let mut found = Vec::new();
    for (id, object) in &doc.objects {
        let mut inside = Vec::new();
        strings(object, &mut inside);
        if inside.iter().any(|text| text.to_lowercase().contains(&lower) || has(text.as_bytes())) {
            found.push(format!("строка в объекте {id:?}"));
        }
        if let Object::Stream(stream) = object {
            let content = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
            if has(&content) {
                found.push(format!("запись в потоке {id:?}"));
            }
        }
    }
    for (number, page_id) in doc.get_pages() {
        let content = doc.get_page_content(page_id);
        let mut operands = Vec::new();
        for operation in Content::decode(&content).expect("поток разбирается").operations {
            operation.operands.iter().for_each(|operand| strings(operand, &mut operands));
        }
        if operands.iter().any(|text| text.to_lowercase().contains(&lower)) {
            found.push(format!("операнд в потоке страницы {number}"));
        }
    }
    if has(&std::fs::read(path).expect("прочитать файл")) {
        found.push("сырые байты файла".into());
    }
    found
}

/// Фамилия, найденная на листе, лежит в файле ещё в десятке мест, которых на
/// листе не видно. После анонимизации её не должно остаться нигде: ни в
/// закладке, ни в свойствах и XMP, ни в замещающем тексте дерева структуры и
/// `BDC`, ни в адресе ссылки, ни в примечании, ни в имени вложения вместе с
/// самим файлом, ни в значении поля формы.
///
/// Проверка — поиском по распакованным байтам файла во всех кодировках, в
/// каких строка ложится в PDF, и разбором потоков страницы. Закладка и
/// свойства при этом остаются — с «[скрыто]» на месте фамилии, а поле
/// закрыто плашкой, как текст листа.
#[test]
fn anonymization_finds_the_name_outside_the_page_too() {
    if !pdfium_engine::is_available() {
        return;
    }
    use lopdf::{dictionary, Object, Stream};

    let sandbox = Sandbox::new("anon-offpage");
    let plain = make_text_pdf(&sandbox, "plain", "Справка выдана: Петров П. П.");
    let prepared = sandbox.path("prepared.pdf");
    let field_rect = pdfdoc::Rect::new(300.0, 100.0, 500.0, 120.0);
    {
        let mut doc = pdfdoc::load(&plain, None).expect("открыть");
        let page_id = pdfdoc::page_ids(&doc)[0];
        let utf16 = |text: &str| match pdfdoc::text_string(text) {
            Object::String(bytes, _) => bytes,
            other => panic!("не строка: {other:?}"),
        };

        // Свойства и их копия в XMP — элементом и атрибутом.
        let info = doc.add_object(dictionary! {
            "Title" => pdfdoc::text_string("Справка: Петров П. П."),
            "Author" => pdfdoc::text_string("Петров П. П."),
        });
        doc.trailer.set("Info", info);
        let xmp = "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\
            <x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF \
            xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description \
            rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
            xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" pdf:Keywords=\"Петров, справка\">\
            <dc:creator><rdf:Seq><rdf:li>Петров П. П.</rdf:li></rdf:Seq></dc:creator>\
            </rdf:Description></rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>";
        let metadata = doc.add_object(Stream::new(
            dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
            xmp.as_bytes().to_vec(),
        ));

        // Закладка.
        let outlines = doc.new_object_id();
        let item = doc.add_object(dictionary! {
            "Title" => pdfdoc::text_string("Петров П. П., справка"),
            "Parent" => outlines,
            "Dest" => vec![page_id.into(), "Fit".into()],
        });
        doc.objects.insert(
            outlines,
            Object::Dictionary(dictionary! { "Type" => "Outlines", "First" => item, "Last" => item, "Count" => 1 }),
        );

        // Дерево структуры и `BDC`: замещающий текст прямо в потоке — строкой
        // в шестнадцатеричной записи — и в `/Properties` ресурсов.
        let element = doc.add_object(dictionary! {
            "Type" => "StructElem",
            "S" => "P",
            "Pg" => page_id,
            "K" => 0,
            "ActualText" => pdfdoc::text_string("Петров П. П."),
            "Alt" => pdfdoc::text_string("Подпись Петрова"),
        });
        let root = doc.add_object(dictionary! { "Type" => "StructTreeRoot", "K" => element });
        let mut marked = b"/Span <</MCID 0 /ActualText <".to_vec();
        marked.extend(utf16("Петров П. П.").iter().flat_map(|b| format!("{b:02X}").into_bytes()));
        marked.extend_from_slice(b">>> BDC EMC\n/Span /MC0 BDC EMC\n");
        let prefix = doc.add_object(Stream::new(dictionary! {}, marked));
        {
            let page = doc.get_dictionary_mut(page_id).expect("страница");
            let old = page.get(b"Contents").expect("содержимое").clone();
            page.set("Contents", vec![Object::Reference(prefix), old]);
            page.get_mut(b"Resources")
                .and_then(Object::as_dict_mut)
                .expect("ресурсы прямо в странице")
                .set(
                    "Properties",
                    dictionary! { "MC0" => dictionary! { "ActualText" => pdfdoc::text_string("Петров") } },
                );
        }

        // Ссылки, примечание и поле — внизу листа, далеко от строки текста:
        // зона на фамилии их не задевает, и найтись они обязаны сами.
        let link = |rect: pdfdoc::Rect, uri: &str| {
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Link",
                "Rect" => rect.to_object(),
                "Border" => vec![0.into(), 0.into(), 0.into()],
                "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal(uri) },
            }
        };
        let site = doc.add_object(link(
            pdfdoc::Rect::new(40.0, 40.0, 200.0, 60.0),
            "https://example.com/people/%D0%9F%D0%B5%D1%82%D1%80%D0%BE%D0%B2",
        ));
        let mail = doc.add_object(link(pdfdoc::Rect::new(40.0, 70.0, 200.0, 90.0), "mailto:petrov@example.com"));
        let note = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Text",
            "Rect" => pdfdoc::Rect::new(500.0, 40.0, 520.0, 60.0).to_object(),
            "Contents" => pdfdoc::text_string("Позвонить Петрову до пятницы"),
        });
        let widget = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Widget",
            "FT" => "Tx",
            "T" => Object::string_literal("fio"),
            "V" => pdfdoc::text_string("Петров П. П."),
            "Rect" => field_rect.to_object(),
            "P" => page_id,
            "F" => 4,
            "DA" => Object::string_literal("/Helv 10 Tf 0 g"),
        });
        for annotation in [site, mail, note, widget] {
            push_annotation(&mut doc, annotation);
        }
        let form = doc.add_object(dictionary! {
            "Fields" => vec![widget.into()],
            "DA" => Object::string_literal("/Helv 0 Tf 0 g"),
        });

        // Вложение: имя совпадает, а в самом файле — та же фамилия.
        let file = doc.add_object(Stream::new(
            dictionary! { "Type" => "EmbeddedFile" },
            "Досье: Петров П. П.".as_bytes().to_vec(),
        ));
        let spec = doc.add_object(dictionary! {
            "Type" => "Filespec",
            "F" => Object::string_literal("dossier.txt"),
            "UF" => pdfdoc::text_string("Досье Петрова.txt"),
            "EF" => dictionary! { "F" => file },
        });

        let catalog = doc.catalog_mut().expect("каталог");
        catalog.set("Metadata", metadata);
        catalog.set("Outlines", outlines);
        catalog.set("StructTreeRoot", root);
        catalog.set("MarkInfo", dictionary! { "Marked" => true });
        catalog.set("AcroForm", form);
        catalog.set(
            "Names",
            dictionary! {
                "EmbeddedFiles" => dictionary! {
                    "Names" => vec![Object::string_literal("dossier.txt"), spec.into()],
                },
            },
        );
        pdfdoc::save(&mut doc, &prepared).expect("записать");
    }
    assert!(!traces_of(&prepared, "Петров").is_empty(), "подготовка не удалась");
    assert_eq!(annotations_seen(&prepared).len(), 4, "подготовка не удалась");

    let options = privacy::RedactOptions {
        literals: vec!["Петров".into()],
        presets: vec![privacy::PiiPreset::Email],
        ..Default::default()
    };
    // Предпросмотр видит всё то же, что потом уберёт применение.
    let preview = privacy::scan(&source(&prepared), &options).expect("поиск");
    let redacted = sandbox.path("redacted.pdf");
    let report = privacy::redact(&source(&prepared), &options, &redacted)
        .expect("анонимизация должна проходить");
    assert_eq!(preview.elsewhere.len(), report.elsewhere.len(), "{:?}", report.elsewhere);

    for secret in ["Петров", "петров", "petrov@example.com", "Досье"] {
        let mut leaks = traces_of(&redacted, secret);
        leaks.extend(encoded_traces_of(&redacted, secret));
        assert!(leaks.is_empty(), "«{secret}» осталось в файле: {leaks:?}");
    }
    let text = info::extract_text(&redacted, None, None).expect("текст");
    assert!(!text.contains("Петров"), "фамилия осталась на листе: {text:?}");

    // Закладка и свойства на месте — с маской вместо фамилии.
    let doc = lopdf::Document::load(&redacted).expect("lopdf читает результат");
    let read = |object: &Object| lopdf::decode_text_string(object).expect("текстовая строка");
    let info = pdfdoc::info_dict(&doc);
    assert_eq!(read(info.get(b"Author").unwrap()), "[скрыто] П. П.");
    assert_eq!(read(info.get(b"Title").unwrap()), "Справка: [скрыто] П. П.");
    let outlines = match doc.catalog().unwrap().get(b"Outlines").unwrap() {
        Object::Reference(id) => doc.get_dictionary(*id).unwrap(),
        other => panic!("закладки пропали: {other:?}"),
    };
    let item = doc.get_dictionary(outlines.get(b"First").unwrap().as_reference().unwrap()).unwrap();
    assert_eq!(read(item.get(b"Title").unwrap()), "[скрыто] П. П., справка");

    // Ссылки, примечание и поле сняты; на месте поля — плашка.
    assert!(annotations_seen(&redacted).is_empty(), "{:?}", annotations_seen(&redacted));
    assert_eq!(report.fields_removed, 1);
    let field_zone = report
        .hits
        .iter()
        .find(|hit| hit.page == 1 && hit.rect.y < 110.0)
        .expect("поле формы стало зоной на листе")
        .rect
        .to_rect();
    assert!(
        field_zone.x0 <= field_rect.x0 && field_zone.x1 >= field_rect.x1,
        "плашка не накрывает поле: {field_zone:?}"
    );

    let places: std::collections::HashSet<&str> = report.elsewhere.iter().map(|hit| hit.place.as_str()).collect();
    for place in [
        "Свойства документа: заголовок",
        "Свойства документа: автор",
        "XMP",
        "Закладка",
        "Дерево структуры: ActualText",
        "Дерево структуры: Alt",
        "Содержимое страницы: ActualText",
        "Ссылка",
        "Примечание",
        "Вложение",
    ] {
        assert!(places.contains(place), "в отчёте нет «{place}»: {places:?}");
    }
    assert!(
        report.outcome.notes.iter().any(|note| note.starts_with("Вне листа убрано")),
        "в отчёте нет пояснения: {:?}",
        report.outcome.notes
    );
}

// ---------------------------------------------------------------------------
// Обрезка
// ---------------------------------------------------------------------------

#[test]
fn crop_follows_the_frame_drawn_on_the_page() {
    let sandbox = Sandbox::new("crop-frame");
    let pdf = make_pdf(&sandbox, "doc", 2);
    let cropped = sandbox.path("cropped.pdf");

    let options = edit::CropOptions {
        pages: None,
        rect: None,
        // Рамка задана так, как её видит пользователь: от левого верхнего угла.
        view_rect: Some(annotate::MarkupRect {
            left: 20.0,
            top: 30.0,
            width: 200.0,
            height: 300.0,
        }),
        page_rects: Vec::new(),
        margin_left: 0.0,
        margin_bottom: 0.0,
        margin_right: 0.0,
        margin_top: 0.0,
        apply_to_media_box: false,
    };
    edit::crop(&source(&pdf), &options, &cropped).expect("обрезка должна проходить");

    let info = info::document_info(&cropped, None).expect("перечитать документ");
    let page = &info.pages[0];
    assert!(
        (page.width_pt - 200.0).abs() < 0.5 && (page.height_pt - 300.0).abs() < 0.5,
        "видимый размер обязан совпасть с рамкой, а вышло {} × {}",
        page.width_pt,
        page.height_pt
    );
}

#[test]
fn auto_crop_finds_the_content_and_leaves_the_margins_out() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("crop-auto");
    let pdf = make_text_pdf(&sandbox, "letter", "Первая строка.\nВторая строка.");

    let boxes = edit::detect_content(&source(&pdf), None, &edit::AutoCropOptions::default())
        .expect("поиск содержимого должен работать");
    assert_eq!(boxes.len(), 1);
    let found = boxes[0];
    assert!(found.found, "текст на странице обязан найтись");
    assert!(
        found.left > 0.5 && found.top > 0.5,
        "поля обязаны быть ненулевыми: {found:?}"
    );
    assert!(
        found.width < found.page_width && found.height < found.page_height,
        "рамка содержимого не может совпасть с листом: {found:?}"
    );

    // Обрезаем по найденной рамке и проверяем, что текст никуда не делся.
    let cropped = sandbox.path("cropped.pdf");
    let options = edit::CropOptions {
        pages: None,
        rect: None,
        view_rect: None,
        page_rects: vec![edit::PageViewRect {
            page: 1,
            rect: annotate::MarkupRect {
                left: found.left,
                top: found.top,
                width: found.width,
                height: found.height,
            },
        }],
        margin_left: 0.0,
        margin_bottom: 0.0,
        margin_right: 0.0,
        margin_top: 0.0,
        apply_to_media_box: false,
    };
    edit::crop(&source(&pdf), &options, &cropped).expect("обрезка по найденной рамке");

    let text = info::extract_text(&cropped, None, None).unwrap();
    assert!(text.contains("Первая"), "текст обязан уцелеть: {text:?}");
}

// ---------------------------------------------------------------------------
// Печать
// ---------------------------------------------------------------------------

/// Виртуальный принтер Windows: печатает в файл, бумагу не тратит. Если его
/// в системе нет, проверять нечем — но и падать не за что.
fn print_to_pdf_printer() -> Option<String> {
    print::list_printers()
        .expect("список принтеров должен читаться")
        .into_iter()
        .map(|p| p.name)
        .find(|name| name.contains("Microsoft Print to PDF"))
}

/// Драйвер пишет файл асинхронно: ждём появления, но не бесконечно.
fn wait_for_pdf(output: &Path) -> Vec<u8> {
    for _ in 0..40 {
        if let Ok(data) = std::fs::read(output) {
            if data.len() > 1024 {
                return data;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Vec::new()
}

#[test]
fn printing_goes_through_the_device_context() {
    if !pdfium_engine::is_available() {
        return;
    }
    let Some(target) = print_to_pdf_printer() else {
        return;
    };
    let can_duplex = print::capabilities_of(&target)
        .expect("возможности принтера должны читаться")
        .has_duplex;

    let sandbox = Sandbox::new("print");
    let pdf = make_text_pdf(&sandbox, "letter", "Первая строка.\nВторая строка.");

    // Каждый режим — отдельным заданием. В отчёте — `dmDuplex` из `DEVMODE`
    // задания в очереди печати, то есть то, что драйвер принял на деле.
    // «Microsoft Print to PDF» двусторонней печати не объявляет и при
    // согласовании сбрасывает её без единой ошибки: тогда задание обязано
    // быть односторонним, а человек — узнать об этом из примечания.
    for duplex in [
        print::PrintDuplex::Simplex,
        print::PrintDuplex::LongEdge,
        print::PrintDuplex::ShortEdge,
    ] {
        let output = sandbox.path(&format!("printed-{}.pdf", duplex.code()));
        let options = print::PrintOptions {
            printer: Some(target.clone()),
            output_file: Some(util::path_str(&output)),
            duplex,
            ..Default::default()
        };
        let report = print::print(&source(&pdf), &options).expect("печать должна проходить");
        assert_eq!(report.sheets, 1, "одна страница — один лист");

        let expected = if can_duplex {
            duplex
        } else {
            print::PrintDuplex::Simplex
        };
        assert_eq!(report.duplex, expected, "{duplex:?}: в задании не то");
        let warned = report.notes.iter().any(|note| note.contains("двусторонн"));
        assert_eq!(
            warned,
            duplex != expected,
            "{duplex:?}: примечание о двусторонней печати: {:?}",
            report.notes
        );

        let bytes = wait_for_pdf(&output);
        assert!(
            bytes.starts_with(b"%PDF"),
            "{duplex:?}: принтер не создал документ: получено {} байт",
            bytes.len()
        );
    }
}

/// Переплёт доходит до драйвера, который двустороннюю печать умеет, — и в
/// книжной, и в альбомной ориентации одним и тем же кодом.
///
/// Без печати: спрашивается только согласование `DEVMODE`, бумага не
/// тратится. Принтеры с такой возможностью есть не на каждой машине; на
/// машине разработки это сетевой драйвер с двусторонней печатью.
#[test]
fn duplex_binding_reaches_a_driver_that_can_do_it() {
    let printers = print::list_printers().expect("список принтеров должен читаться");
    for printer in printers {
        let Ok(caps) = print::capabilities_of(&printer.name) else {
            continue;
        };
        if !caps.has_duplex {
            continue;
        }
        for orientation in [print::PrintOrientation::Portrait, print::PrintOrientation::Landscape] {
            for duplex in [
                print::PrintDuplex::Simplex,
                print::PrintDuplex::LongEdge,
                print::PrintDuplex::ShortEdge,
            ] {
                let options = print::PrintOptions {
                    orientation,
                    duplex,
                    ..Default::default()
                };
                let Ok(setup) = print::prepare(&printer.name, &options) else {
                    continue;
                };
                assert_eq!(
                    setup.duplex, duplex,
                    "{}: {orientation:?}, {duplex:?} — драйвер записал другое",
                    printer.name
                );
                assert_eq!(
                    setup.paper.landscape,
                    orientation == print::PrintOrientation::Landscape,
                    "{}: ориентация потерялась",
                    printer.name
                );
            }
        }
    }
}

/// `DEVMODE` из окна свойств — основа задания: то, чего нет в наших полях,
/// доходит как есть.
#[test]
fn printer_properties_become_the_base_of_the_job() {
    let Some(target) = print_to_pdf_printer() else {
        return;
    };
    // A5 альбомом — так, будто их выбрали в окне драйвера.
    let chosen = print::prepare(
        &target,
        &print::PrintOptions {
            paper: Some(11),
            orientation: print::PrintOrientation::Landscape,
            ..Default::default()
        },
    )
    .expect("драйвер должен согласовать настройки");
    assert_eq!(chosen.paper.name, "A5");
    assert!(chosen.paper.landscape);

    // Наши поля — «как у принтера» и «авто»: они основу не трогают.
    let job = print::prepare(
        &target,
        &print::PrintOptions {
            device_mode: Some(chosen.device_mode.clone()),
            ..Default::default()
        },
    )
    .expect("основа из свойств должна приниматься");
    assert_eq!(job.paper.name, "A5", "формат из свойств потерялся");
    assert!(job.paper.landscape, "ориентация из свойств потерялась");

    // Испорченный блок не роняет печать: остаются умолчания принтера.
    let fallback = print::prepare(
        &target,
        &print::PrintOptions {
            device_mode: Some("не base64".into()),
            ..Default::default()
        },
    )
    .expect("испорченная основа — не повод отказывать");
    assert_ne!(fallback.paper.name, "");
}

/// Глагол `printto` из проводника: настоящий исполняемый файл, без окна,
/// тем же путём печати — и выход с кодом успеха.
#[test]
fn printing_from_explorer_runs_without_a_window_and_exits() {
    if !pdfium_engine::is_available() {
        return;
    }
    let Some(target) = print_to_pdf_printer() else {
        return;
    };

    let sandbox = Sandbox::new("print-shell");
    let pdf = make_text_pdf(&sandbox, "letter", "Печать из проводника.");
    let output = sandbox.path("from explorer.pdf");

    // Так проводник зовёт `printto`: файл, принтер, драйвер и порт.
    let run = |file: &Path| {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_marinpdf"))
            .arg("--print-to")
            .arg(file)
            .arg(&target)
            .arg("winspool")
            .arg("PORTPROMPT:")
            .env("MARINPDF_PRINT_OUTPUT", &output)
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .spawn()
            .expect("приложение должно запускаться");
        // Окно — главного или «Сохранить как» — означало бы вечное ожидание.
        for _ in 0..240 {
            if let Some(status) = child.try_wait().expect("процесс должен опрашиваться") {
                return status;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        let _ = child.kill();
        panic!("печать из проводника не завершилась за минуту");
    };

    let status = run(&pdf);
    assert!(status.success(), "код выхода: {status}");
    let bytes = wait_for_pdf(&output);
    assert!(
        bytes.starts_with(b"%PDF"),
        "принтер не создал документ: получено {} байт",
        bytes.len()
    );

    // Нет файла — код ошибки, а не тишина.
    let status = run(&sandbox.path("нет такого.pdf"));
    assert_eq!(status.code(), Some(1));
}

// ---------------------------------------------------------------------------
// Поиск границ нейросетью
// ---------------------------------------------------------------------------

/// Сквозная проверка движка поиска границ: загрузка, контракт, прогон.
///
/// Помечен `#[ignore]` намеренно: тест качает из сети полтора мегабайта весов,
/// и в обычном прогоне это было бы и медленно, и зависимо от интернета.
/// Запуск: `cargo test --test pipeline -- --ignored page_detection`.
///
/// Проверяется здесь **контракт**, а не точность. Точность меряют на MIDV-500
/// и SmartDoc, а вот раскладка тензоров — ровно то, что может разъехаться
/// молча: карточка модели называет вход `image`, тогда как в файле он зовётся
/// `input`, и такое расхождение не даст отказа при сборке.
#[test]
#[ignore]
fn the_page_detection_model_honours_its_contract() {
    use marinpdf_lib::scan::neural;

    if !neural::is_installed() {
        marinpdf_lib::ai::install(marinpdf_lib::ai::catalog::PAGE_DETECTION_ID, |_, _| {})
            .expect("модель поиска границ должна скачиваться");
    }
    assert!(neural::is_installed(), "после загрузки модель обязана быть на месте");

    // Светлый лист с тёмными полосами вместо строк: на настоящий снимок это
    // не похоже, но для проверки контракта и не должно — важно, что сеть
    // отработала и вернула четыре угла в границах кадра.
    let mut canvas = image::RgbImage::from_pixel(900, 1200, image::Rgb([30u8, 32, 36]));
    for y in 120..1080 {
        for x in 90..810 {
            canvas.put_pixel(x, y, image::Rgb([246u8, 244, 238]));
        }
    }
    for row in 0..14 {
        let top = 200 + row * 60;
        for y in top..top + 18 {
            for x in 150..750 {
                canvas.put_pixel(x, y, image::Rgb([40u8, 40, 44]));
            }
        }
    }
    let image = image::DynamicImage::ImageRgb8(canvas);

    let found = neural::detect_corners(&image).expect("движок обязан отработать");

    assert!(
        (0.0..=1.0).contains(&found.confidence),
        "уверенность {} вне 0…1 — похоже, забыли сигмоиду у логита",
        found.confidence
    );

    // Углы обязаны лежать в кадре с небольшим запасом: у снимка с рук угол
    // листа нередко оказывается чуть за краем, а вот уход на полкадра
    // означает перепутанные оси или неверный обратный пересчёт.
    for corner in found.quad.corners() {
        assert!(
            corner.x > -90.0 && corner.x < 990.0 && corner.y > -120.0 && corner.y < 1320.0,
            "угол {corner:?} улетел за пределы кадра 900x1200"
        );
    }
    assert!(found.quad.is_convex(), "рамка обязана быть выпуклой: {:?}", found.quad);
}

// ---------------------------------------------------------------------------
// Распознавание PP-OCR
// ---------------------------------------------------------------------------

#[test]
fn both_recognition_engines_are_offered() {
    // Окно распознавания строит выбор из этого списка: движок, которого в нём
    // нет, выбрать нельзя, даже если его модели скачаны.
    let engine = ocr::engine_info();
    let ids: Vec<&str> = engine.engines.iter().map(|option| option.id).collect();
    assert_eq!(ids, ["windows", "ppocr"]);
    let ppocr = &engine.engines[1];
    assert!(ppocr.reports_confidence, "PP-OCR сообщает уверенность — в этом его смысл");
    if !ppocr.available {
        assert!(ppocr.hint.is_some(), "недоступный движок обязан сказать, чего не хватает");
    }
}

/// Сквозная проверка PP-OCR: загрузка моделей, контракт, текст с уверенностью.
///
/// `#[ignore]` — тест качает около 13 МБ весов (детектор и кириллический
/// распознаватель). Запуск: `cargo test --test pipeline -- --ignored ppocr`.
///
/// Документ собирается нашим же `text_to_pdf`, рисуется PDFium и читается
/// PP-OCR — три движка, и ни один не проверяет сам себя. Перепутанные оси,
/// сдвинутый на единицу номер класса или логиты вместо вероятностей здесь не
/// дают правдоподобного текста: слов из оригинала просто не находится.
#[test]
#[ignore]
fn ppocr_reads_a_rendered_russian_page() {
    use marinpdf_lib::ppocr;

    for id in ["ocr/ppocrv5-det-mobile", "ocr/ppocrv5-rec-eslav"] {
        marinpdf_lib::ai::install(id, |_, _| {}).expect("модель PP-OCR должна скачиваться");
    }
    assert!(ppocr::is_ready(Some("ru")));

    let sandbox = Sandbox::new("ppocr");
    let text = "Распознавание текста проверяется на настоящей странице.\n\
                Детектор находит строки, распознаватель читает кириллицу.\n\
                Уверенность сообщается по каждому слову отдельно.";
    let pdf = make_text_pdf(&sandbox, "страница", text);
    let image = info::render_page(&pdf, None, 1, 300).expect("нарисовать страницу");

    let words = ppocr::recognize(&image, Some("ru")).expect("распознавание обязано отработать");
    assert!(!words.is_empty(), "на странице с текстом не найдено ни слова");
    for word in &words {
        let confidence = word.confidence.expect("PP-OCR сообщает уверенность");
        assert!((0.0..=1.0).contains(&confidence), "уверенность {confidence} вне 0…1");
        assert!(word.width > 0.0 && word.height > 0.0);
    }

    let found: Vec<String> = words
        .iter()
        .map(|w| w.text.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .collect();
    let expected: Vec<String> = text
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| w.chars().count() >= 4)
        .collect();
    let hits = expected.iter().filter(|w| found.contains(w)).count();
    assert!(
        hits * 10 >= expected.len() * 7,
        "узнано {hits} слов из {}: {found:?}",
        expected.len()
    );

    // Порядок чтения: первая строка оригинала — первой.
    assert_eq!(words[0].line, 0);
    assert!(found.iter().position(|w| w == "распознавание") < found.iter().position(|w| w == "уверенность"));
}

// ---------------------------------------------------------------------------
// Многоязычный перевод M2M100
// ---------------------------------------------------------------------------

/// Сквозная проверка M2M100: объединённый декодер с кэшем и токены языков.
///
/// `#[ignore]` — тест качает около 640 МБ. Запуск:
/// `cargo test --test pipeline -- --ignored m2m100`.
///
/// Направление выбрано такое, для которого своей пары Opus-MT нет, — иначе
/// маршрут ушёл бы в Marian и M2M100 не проверялась бы вовсе.
#[test]
#[ignore]
fn m2m100_translates_where_no_pair_exists() {
    use marinpdf_lib::nmt;

    marinpdf_lib::ai::install("translate/m2m100-418m", |_, _| {})
        .expect("M2M100 должна скачиваться");
    assert!(nmt::find_pair("ru", "it").is_none(), "для проверки нужна пара без Opus-MT");
    assert!(nmt::is_ready("ru", "it"));

    let translated = nmt::translate("Добрый день, как дела?", "ru", "it", None).expect("перевод обязан отработать");
    assert!(!translated.trim().is_empty());
    assert!(
        !translated.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')),
        "в переводе на итальянский осталась кириллица: {translated}"
    );
    assert!(!translated.contains("__it__"), "служебный токен языка попал в текст: {translated}");
}

// ---------------------------------------------------------------------------
// DjVu → PDF
// ---------------------------------------------------------------------------

/// Пиксели страницы DjVu (300 dpi) → пункты PDF.
const DJVU_PT: f32 = 72.0 / 300.0;

fn luma(image: &image::DynamicImage, x: u32, y: u32) -> u8 {
    image.to_luma8().get_pixel(x, y).0[0]
}

/// Книга на четыре листа, в которой есть всё, что умеет сборка:
/// штриховой лист со слоем в две строки, штриховой без слоя, цветной и
/// повёрнутый со слоем; оглавление с вложенным пунктом, ссылкой по имени
/// компонента и внешней ссылкой; название и автор.
fn make_djvu_book(sandbox: &Sandbox) -> PathBuf {
    use djvu_fixture::{bilevel_page, bookmark, book, colour_page, ink, set_rotation};

    // «мир» ниже «Привет», «руку» с хвостами — рамки слов одной строки
    // разные, как у настоящего слоя.
    let first = bilevel_page(
        2480,
        3508,
        300,
        &[
            &[ink("Привет", 200, 300, 400, 60), ink("мир", 700, 312, 200, 48)],
            &[ink("руку", 200, 450, 300, 80)],
        ],
        true,
    );
    let second = bilevel_page(2480, 3508, 300, &[&[ink("", 1000, 1000, 300, 300)]], false);
    let third = colour_page(1240, 1754, 150);
    let mut fourth = bilevel_page(2480, 3508, 300, &[&[ink("Повёрнутый", 200, 300, 400, 60)]], true);
    set_rotation(&mut fourth, 5);

    let bytes = book(
        &[first, second, third, fourth],
        &[
            bookmark("Глава 1", "#1", vec![bookmark("Раздел", "#page=2", vec![])]),
            bookmark("Цвет", "#p0003.djvu", vec![]),
            bookmark("Сайт", "https://example.org/", vec![]),
        ],
        Some(djvu_rs::metadata::DjVuMetadata {
            title: Some("Тестовая книга".into()),
            author: Some("Составитель".into()),
            ..Default::default()
        }),
    );
    let path = sandbox.path("книга.djvu");
    std::fs::write(&path, bytes).expect("записать DjVu");
    path
}

#[test]
fn djvu_book_becomes_a_searchable_pdf() {
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка пропущена");
        return;
    }
    let sandbox = Sandbox::new("djvu");
    let djvu = make_djvu_book(&sandbox);
    let pdf = sandbox.path("книга.pdf");

    let outcome = convert_to::djvu_to_pdf(&djvu, &pdf, &Default::default()).expect("DjVu собирается в PDF");
    assert_eq!(outcome.page_count, 4);
    assert!(
        outcome.notes.iter().any(|n| n.contains("Текстовый слой перенесён со страниц: 2")),
        "{:?}",
        outcome.notes
    );

    // --- Геометрия, поворот, признак текста, сведения ---
    let doc = info::document_info(&pdf, None).expect("PDFium открывает результат");
    assert_eq!(doc.page_count, 4);
    for page in &doc.pages[..3] {
        assert!((page.width_pt - 595.2).abs() < 0.5 && (page.height_pt - 841.92).abs() < 0.5, "{page:?}");
    }
    assert_eq!(doc.pages[3].rotation, 90, "поворот из INFO стал /Rotate");
    // Признак текста приходит отдельным ленивым запросом — уже после того,
    // как документ открыт.
    let presence = info::document_text_layer(&pdf, None).expect("признак текста");
    assert!(presence.available, "структура документа разобрана");
    assert_eq!(
        presence.pages,
        [Some(true), Some(false), Some(false), Some(true)]
    );
    assert_eq!(doc.title.as_deref(), Some("Тестовая книга"));
    assert_eq!(doc.author.as_deref(), Some("Составитель"));

    // --- Текстовый слой: слова одной строки — одна строка, на своём месте ---
    let layer = info::page_text_layer(&pdf, None, 1).expect("текстовый слой первой страницы");
    let texts: Vec<&str> = layer.lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(texts, ["Привет мир", "руку"], "строки слоя: {texts:?}");
    let line = &layer.lines[0];
    assert!((line.left - 200.0 * DJVU_PT).abs() < 3.0, "{line:?}");
    assert!((line.left + line.width - 900.0 * DJVU_PT).abs() < 5.0, "{line:?}");
    let centre = line.top + line.height / 2.0;
    assert!((centre - 336.0 * DJVU_PT).abs() < 6.0, "{line:?}");

    // На повёрнутом листе слово стоит там, где его видно: брусок
    // (200, 300, 400×60) после четверти по часовой — (3148, 200, 60×400).
    let rotated = info::page_text_layer(&pdf, None, 4).expect("слой повёрнутой страницы");
    assert_eq!(rotated.lines.len(), 1);
    let word = &rotated.lines[0];
    assert_eq!(word.text, "Повёрнутый");
    let (cx, cy) = (word.left + word.width / 2.0, word.top + word.height / 2.0);
    assert!((cx - 3178.0 * DJVU_PT).abs() < 6.0 && (cy - 400.0 * DJVU_PT).abs() < 6.0, "{word:?}");

    // --- Растр: JBIG2 разбирает независимый декодер, чёрное осталось чёрным ---
    let page = info::render_page(&pdf, None, 1, 75).expect("PDFium рисует штриховой лист");
    assert!(luma(&page, 100, 82) < 64, "брусок под словом должен быть чёрным");
    assert!(luma(&page, 20, 20) > 200, "поле должно быть белым");
    let raw = pdfdoc::load(&pdf, None).expect("lopdf читает результат");
    let first_page = pdfdoc::page_ids(&raw)[0];
    let image = raw
        .get_dictionary(first_page)
        .and_then(|page| page.get(b"Resources"))
        .and_then(|res| res.as_dict())
        .and_then(|res| res.get(b"XObject"))
        .and_then(|xo| xo.as_dict())
        .and_then(|xo| xo.get(b"Im0"))
        .and_then(|im| im.as_reference())
        .and_then(|id| raw.get_object(id))
        .and_then(|obj| obj.as_stream())
        .expect("картинка листа");
    assert_eq!(image.dict.get(b"Filter").unwrap().as_name().unwrap(), b"JBIG2Decode");
    assert_eq!(image.dict.get(b"BitsPerComponent").unwrap().as_i64().unwrap(), 1);
    // `Decode` у JBIG2 лишний: фильтр сам отдаёт краску нулём, как ждёт
    // `DeviceGray`. С ним лист вышел бы негативом — это и проверено выше.
    assert!(image.dict.get(b"Decode").is_err(), "{:?}", image.dict);

    // Повёрнутый лист: брусок там же, где его рисует сам `djvu-rs`.
    let turned = info::render_page(&pdf, None, 4, 75).expect("PDFium рисует повёрнутый лист");
    assert_eq!((turned.width(), turned.height()), (877, 620));
    assert!(luma(&turned, 794, 100) < 64, "брусок после поворота");
    assert!(luma(&turned, 100, 500) > 200, "поле повёрнутого листа");
    let reference = {
        let doc = djvu_rs::djvu_document::MmapDocument::open(&djvu).unwrap();
        let page = doc.page(3).unwrap();
        // Размер — до поворота: движок рисует в нём и поворачивает потом.
        // `RenderOptions::fit_to_width` считает его уже повёрнутым, и на
        // таком листе дал бы сплющенную картинку: размер берётся до поворота.
        let options = djvu_rs::djvu_render::RenderOptions {
            width: 620,
            height: 877,
            ..Default::default()
        };
        djvu_rs::djvu_render::render_pixmap(page, &options).unwrap()
    };
    assert_eq!((reference.width, reference.height), (877, 620));
    assert_eq!(reference.get_rgb(794, 100), (0, 0, 0), "djvu-rs поворачивает туда же");

    // Цветной лист: то же, что рисует сам `djvu-rs`, с поправкой на JPEG.
    let colour = info::render_page(&pdf, None, 3, 75).expect("PDFium рисует цветной лист").to_rgb8();
    let original = marinpdf_lib::djvu_reader::DjvuReader::open(&djvu)
        .unwrap()
        .page(2)
        .unwrap()
        .render(75)
        .unwrap()
        .image
        .to_rgb8();
    assert_eq!(colour.dimensions(), original.dimensions());
    let total: u64 = colour
        .as_raw()
        .iter()
        .zip(original.as_raw())
        .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64)
        .sum();
    let mean = total as f64 / colour.as_raw().len() as f64;
    assert!(mean < 8.0, "цветной лист разошёлся с оригиналом: {mean:.1} на канал");

    // --- Оглавление ---
    let outline = info::outline(&pdf, None).expect("оглавление");
    let top: Vec<(&str, Option<u32>)> = outline.iter().map(|n| (n.title.as_str(), n.page)).collect();
    assert_eq!(top, [("Глава 1", Some(1)), ("Цвет", Some(3)), ("Сайт", None)]);
    assert_eq!(outline[0].children.len(), 1);
    assert_eq!((outline[0].children[0].title.as_str(), outline[0].children[0].page), ("Раздел", Some(2)));
}

/// Листы готовят несколько потоков, а пишет один и по порядку: файл обязан
/// выйти тем же, что и при подготовке по листу подряд, — те же объекты под
/// теми же номерами. Иначе параллельность меняла бы результат от запуска к
/// запуску, а это не ускорение, а лотерея.
#[test]
fn parallel_djvu_conversion_writes_the_same_objects() {
    let sandbox = Sandbox::new("djvu-parallel");
    let djvu = make_djvu_book(&sandbox);
    let one = sandbox.path("one.pdf");
    let many = sandbox.path("many.pdf");
    convert_to::djvu_to_pdf(&djvu, &one, &convert_to::DjvuToPdfOptions { threads: 1, ..Default::default() })
        .expect("по листу подряд");
    convert_to::djvu_to_pdf(&djvu, &many, &convert_to::DjvuToPdfOptions { threads: 4, ..Default::default() })
        .expect("в четыре потока");
    let a = lopdf::Document::load(&one).expect("читается");
    let b = lopdf::Document::load(&many).expect("читается");
    // Сведения о документе могут нести время сборки — им различаться можно.
    let info = |doc: &lopdf::Document| doc.trailer.get(b"Info").ok().and_then(|o| o.as_reference().ok());
    assert_eq!(a.objects.len(), b.objects.len(), "разное число объектов");
    for (id, object) in &a.objects {
        if Some(*id) == info(&a) {
            continue;
        }
        let other = b.objects.get(id).unwrap_or_else(|| panic!("объекта {id:?} нет в параллельной сборке"));
        // Поток ссылок хранит в своём словаре трейлер, а в трейлере —
        // идентификатор файла: при каждой сборке он свой. Словарь сравниваем
        // без него, а содержимое — целиком: там сама таблица ссылок, и она
        // обязана совпасть до байта.
        if let Some((словарь, содержимое)) = части_потока_ссылок(object) {
            let (другой_словарь, другое_содержимое) =
                части_потока_ссылок(other).expect("поток ссылок должен быть на месте");
            assert_eq!(словарь, другой_словарь, "словарь потока ссылок разошёлся");
            assert_eq!(содержимое, другое_содержимое, "таблица ссылок разошлась");
            continue;
        }
        assert_eq!(format!("{object:?}"), format!("{other:?}"), "объект {id:?} разошёлся");
    }
}

/// Словарь и содержимое потока ссылок — без идентификатора файла, который
/// при каждой сборке новый.
fn части_потока_ссылок(object: &lopdf::Object) -> Option<(String, Vec<u8>)> {
    let lopdf::Object::Stream(stream) = object else {
        return None;
    };
    if !stream.dict.has_type(b"XRef") {
        return None;
    }
    let mut словарь = stream.dict.clone();
    словарь.remove(b"ID");
    Some((format!("{словарь:?}"), stream.content.clone()))
}

/// Замер: книга из публичного корпуса `djvu-rs` по листу подряд и во все
/// потоки. Путь — `MARINPDF_DJVU_BENCH`; без него тест молчит. Печатает время
/// и сверяет, что результаты совпадают по объектам.
///
/// `cargo test --test pipeline -- --ignored --nocapture djvu_conversion_speed`
#[test]
#[ignore]
fn djvu_conversion_speed_on_a_public_book() {
    let Some(book) = std::env::var_os("MARINPDF_DJVU_BENCH").map(PathBuf::from) else {
        eprintln!("MARINPDF_DJVU_BENCH не задан — замер пропущен");
        return;
    };
    let sandbox = Sandbox::new("djvu-bench");
    let mut timings = Vec::new();
    for threads in [1usize, 0] {
        let output = sandbox.path(&format!("threads-{threads}.pdf"));
        let started = std::time::Instant::now();
        let outcome = convert_to::djvu_to_pdf(&book, &output, &convert_to::DjvuToPdfOptions { threads, ..Default::default() })
            .expect("сборка PDF");
        let seconds = started.elapsed().as_secs_f64();
        let pages = outcome.page_count;
        eprintln!(
            "потоков {}: {pages} листов за {seconds:.1} с ({:.2} с на лист), {:.1} МБ",
            if threads == 0 { "авто".to_string() } else { threads.to_string() },
            seconds / pages.max(1) as f64,
            std::fs::metadata(&output).map(|m| m.len()).unwrap_or(0) as f64 / 1_048_576.0
        );
        timings.push(seconds);
    }
    eprintln!("ускорение: {:.1}×", timings[0] / timings[1].max(1e-6));
}

/// Родная отрисовка листа средствами самого `djvu-rs`.
///
/// В родном размере шаг его компоновщика ровно шестнадцать шестнадцатых
/// пикселя, и картинка сходится с `ddjvu` до половины уровня на канал. Всё
/// остальное сверяется с ней.
fn djvu_native_render(path: &Path, index: usize) -> image::RgbImage {
    let doc = djvu_rs::djvu_document::MmapDocument::open(path).expect("открыть DjVu");
    let page = doc.page(index).expect("страница");
    let options = djvu_rs::djvu_render::RenderOptions {
        width: page.width() as u32,
        height: page.height() as u32,
        ..Default::default()
    };
    let pixmap = djvu_rs::djvu_render::render_pixmap(page, &options).expect("родная отрисовка");
    let mut image = image::RgbImage::new(pixmap.width, pixmap.height);
    for (pixel, source) in image.pixels_mut().zip(pixmap.data.chunks_exact(4)) {
        *pixel = image::Rgb([source[0], source[1], source[2]]);
    }
    image
}

/// Уменьшение усреднением по площади — то же, что делает `ddjvu -size=…`.
///
/// Считается в лоб, по каждому пикселю: медленно, зато ни строчкой не
/// повторяет то, чем уменьшает ядро, — иначе тест проверял бы код им самим.
fn shrink_by_area(image: &image::RgbImage, (out_w, out_h): (u32, u32)) -> image::RgbImage {
    let ratio = (image.width() as f64 / out_w as f64, image.height() as f64 / out_h as f64);
    let mut out = image::RgbImage::new(out_w, out_h);
    for oy in 0..out_h {
        let (y0, y1) = (oy as f64 * ratio.1, (oy + 1) as f64 * ratio.1);
        for ox in 0..out_w {
            let (x0, x1) = (ox as f64 * ratio.0, (ox + 1) as f64 * ratio.0);
            let (mut sum, mut weight) = ([0f64; 3], 0f64);
            for y in y0.floor() as u32..(y1.ceil() as u32).min(image.height()) {
                let wy = (y1.min((y + 1) as f64) - y0.max(y as f64)).max(0.0);
                for x in x0.floor() as u32..(x1.ceil() as u32).min(image.width()) {
                    let area = wy * (x1.min((x + 1) as f64) - x0.max(x as f64)).max(0.0);
                    let pixel = image.get_pixel(x, y).0;
                    for channel in 0..3 {
                        sum[channel] += area * pixel[channel] as f64;
                    }
                    weight += area;
                }
            }
            let value = |channel: usize| (sum[channel] / weight.max(f64::EPSILON) + 0.5).clamp(0.0, 255.0) as u8;
            out.put_pixel(ox, oy, image::Rgb([value(0), value(1), value(2)]));
        }
    }
    out
}

/// Центр тяжести краски в окне вокруг ожидаемого места метки. Краской
/// считается всё темнее порога двоичной разметки — фон листа светлее.
fn ink_centre(image: &image::RgbImage, centre: (f64, f64), radius: f64) -> (f64, f64) {
    let range = |middle: f64, limit: u32| {
        let low = (middle - radius).max(0.0) as u32;
        low..((middle + radius) as u32 + 1).min(limit)
    };
    let (mut ink, mut moment) = (0f64, (0f64, 0f64));
    for y in range(centre.1, image.height()) {
        for x in range(centre.0, image.width()) {
            let pixel = image.get_pixel(x, y).0;
            let luma = 0.299 * pixel[0] as f64 + 0.587 * pixel[1] as f64 + 0.114 * pixel[2] as f64;
            let weight = (128.0 - luma).max(0.0);
            ink += weight;
            moment.0 += weight * (x as f64 + 0.5);
            moment.1 += weight * (y as f64 + 0.5);
        }
    }
    assert!(ink > 0.0, "в окне вокруг {centre:?} нет краски");
    (moment.0 / ink, moment.1 / ink)
}

/// Цветной лист с разрешением выше 300 dpi ложится в PDF без искажения
/// масштаба.
///
/// `djvu-rs` считает шаг «пикселей источника на пиксель растра» целыми
/// шестнадцатыми долями пикселя и остаток отбрасывает: при уменьшении до 0,6
/// родного размера шаг 26,67/16 превращался в 26/16, лист растягивался на
/// 2,6 %, и у дальнего угла метка уезжала на десятки пикселей. Поэтому ядро
/// заказывает движку только родной размер или половину, а до нужного
/// уменьшает само.
///
/// Сверяется дважды. Растр ядра — с родной отрисовкой, уменьшенной по
/// площади: это и есть проверяемая геометрия, и допуск здесь строгий. Готовый
/// PDF рисует PDFium, и его картинка сверяется с родной напрямую.
///
/// Лист для PDFium рисуется в **родном** разрешении, чтобы страница легла в
/// целое число пикселей: у страницы шириной 288,18 пункта на 300 dpi выходит
/// 1200,75 пикселя, и тогда сверка ловит округление движка, а не нашу
/// геометрию — замерено 0,9 пикселя у дальнего края при верном растре.
#[test]
fn a_colour_djvu_above_300_dpi_keeps_its_scale() {
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка пропущена");
        return;
    }
    use djvu_fixture::{book, mark, marked_colour_page, Mark};

    // Лист, его разрешение и допустимый сдвиг растра ядра в пикселях. Первые
    // три пути точны целиком; у четвёртого стороны нечётные, и половинный
    // растр не добирает до края полпикселя — см. `Drawing::plan`.
    let sheets: [(u32, u32, u16, f64); 4] = [
        // родной размер и уменьшение в 4/3
        (1600, 2000, 400, 0.25),
        // половина — ровно то, что нужно, уменьшать нечего
        (2000, 2400, 600, 0.25),
        // половина и уменьшение в полтора раза
        (1200, 1500, 900, 0.25),
        // нечётные стороны: в половину не попадает последний столбец
        (801, 1001, 600, 0.8),
    ];
    let marks = |width: u32, height: u32| -> Vec<Mark> {
        let size = (width / 25).max(16);
        let pad = size * 2;
        vec![
            mark(pad, pad, size),
            mark(width - pad - size, pad, size),
            mark(pad, height - pad - size, size),
            mark(width - pad - size, height - pad - size, size),
            mark((width - size) / 2, (height - size) / 2, size),
        ]
    };

    let sandbox = Sandbox::new("djvu-scale");
    let pages: Vec<Vec<u8>> = sheets
        .iter()
        .map(|&(width, height, dpi, _)| marked_colour_page(width, height, dpi, &marks(width, height)))
        .collect();
    let djvu = sandbox.path("масштаб.djvu");
    std::fs::write(&djvu, book(&pages, &[], None)).expect("записать DjVu");
    let pdf = sandbox.path("масштаб.pdf");
    convert_to::djvu_to_pdf(&djvu, &pdf, &Default::default()).expect("книга собирается");

    for (index, &(width, height, dpi, allowed)) in sheets.iter().enumerate() {
        let native = djvu_native_render(&djvu, index);
        let core = marinpdf_lib::djvu_reader::DjvuReader::open(&djvu)
            .unwrap()
            .page(index)
            .unwrap()
            .render(300)
            .unwrap()
            .image
            .to_rgb8();
        let reference = shrink_by_area(&native, core.dimensions());
        let in_pdf = info::render_page(&pdf, None, index as u32 + 1, dpi as u32)
            .expect("PDFium рисует лист")
            .to_rgb8();
        assert_eq!(
            in_pdf.dimensions(),
            (width, height),
            "{dpi} dpi: страница обязана лечь в целое число пикселей"
        );

        let scale = (
            core.width() as f64 / width as f64,
            core.height() as f64 / height as f64,
        );
        let (mut core_worst, mut pdf_worst) = (0.0f64, 0.0f64);
        for spot in marks(width, height) {
            let centre = ((spot.x + spot.size / 2) as f64, (spot.y + spot.size / 2) as f64);
            let scaled = (centre.0 * scale.0, centre.1 * scale.1);
            // Окно заведомо шире метки: прежнее искажение уводило её на
            // десятки пикселей, и поймать её тест обязан и там.
            let radius = spot.size as f64 * scale.0 / 2.0 + 48.0;
            let (core_x, core_y) = ink_centre(&core, scaled, radius);
            let (ref_x, ref_y) = ink_centre(&reference, scaled, radius);
            let (pdf_x, pdf_y) = ink_centre(&in_pdf, centre, radius / scale.0);
            let (native_x, native_y) = ink_centre(&native, centre, radius / scale.0);
            // Сдвиг через PDF меряется в родных пикселях — приводим к
            // пикселям растра ядра, чтобы допуски были об одном и том же.
            let (pdf_dx, pdf_dy) = ((pdf_x - native_x) * scale.0, (pdf_y - native_y) * scale.1);
            println!(
                "{dpi} dpi, метка ({}, {}): растр ядра {:+.2}, {:+.2}; через PDF {pdf_dx:+.2}, {pdf_dy:+.2}",
                spot.x,
                spot.y,
                core_x - ref_x,
                core_y - ref_y
            );
            core_worst = core_worst.max((core_x - ref_x).abs()).max((core_y - ref_y).abs());
            pdf_worst = pdf_worst.max(pdf_dx.abs()).max(pdf_dy.abs());
        }
        assert!(core_worst < allowed, "{dpi} dpi: растр ядра уехал на {core_worst:.2} пикселя");
        // Через PDF к этому добавляются JPEG и растяжение картинки обратно до
        // родного размера. На замере это меньше десятой пикселя, но запас
        // нужен: округления PDFium зависят от размера страницы.
        assert!(
            pdf_worst < allowed + 0.8,
            "{dpi} dpi: лист в PDF уехал на {pdf_worst:.2} пикселя"
        );

        let total: u64 = core
            .as_raw()
            .iter()
            .zip(reference.as_raw())
            .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64)
            .sum();
        let mean = total as f64 / core.as_raw().len() as f64;
        println!("{dpi} dpi: {}×{}, расхождение с эталоном {mean:.2} на канал", core.width(), core.height());
        assert!(mean < 6.0, "{dpi} dpi: растр ядра разошёлся с эталоном на {mean:.1} на канал");
    }
}

#[test]
fn djvu_opens_through_ensure_pdf() {
    let sandbox = Sandbox::new("djvu-open");
    let djvu = make_djvu_book(&sandbox);
    let pdf = convert_to::ensure_pdf(&djvu, Some(&sandbox.dir), office::OfficeEngineId::parse(None))
        .expect("DjVu открывается без внешних программ");
    assert_eq!(pdf.extension().and_then(|e| e.to_str()), Some("pdf"));
    let doc = pdfdoc::load(&pdf, None).expect("результат — PDF");
    assert_eq!(pdfdoc::page_count(&doc), 4);
}

/// Лист, маску которого `djvu-rs` раскодировать не берётся, становится
/// пустым с понятным примечанием, а книга собирается дальше.
///
/// Предел — предохранитель декодера JB2: 64 млн пикселей на лист
/// (`MAX_PIXELS` в `djvu-jb2`) и 64 млн работы на страницу. Прямой растр
/// A4 в 600 dpi — 34,8 млн, он проходит; A4 в 1200 dpi — 139 млн, уже нет.
/// Если тест начал падать, предел в `djvu-rs` подняли: стоит обновить
/// заметки проекта и сообщение в `DjvuSheet::mask`.
#[test]
fn a_page_the_decoder_refuses_is_left_blank_with_a_clear_note() {
    use djvu_fixture::{bilevel_page, bilevel_page_direct, book, ink};
    let sandbox = Sandbox::new("djvu-limit");
    let fine = bilevel_page(2480, 3508, 300, &[&[ink("Первая", 200, 300, 400, 60)]], true);
    // 8192×8320 — 68,2 млн пикселей: больше предохранителя декодера.
    let huge = bilevel_page_direct(8192, 8320, 1200);
    let djvu = sandbox.path("предел.djvu");
    std::fs::write(&djvu, book(&[fine, huge], &[], None)).unwrap();
    let pdf = sandbox.path("предел.pdf");

    let outcome = convert_to::djvu_to_pdf(&djvu, &pdf, &Default::default()).expect("книга собирается");
    assert_eq!(outcome.page_count, 2);
    assert!(
        outcome
            .notes
            .iter()
            .any(|n| n.starts_with("Страница 2: маска крупнее") && n.ends_with("Лист оставлен пустым")),
        "{:?}",
        outcome.notes
    );
    let doc = pdfdoc::load(&pdf, None).expect("результат — PDF");
    assert_eq!(pdfdoc::page_count(&doc), 2);
}

/// Лист скана ложится в PDF слоями, как он лежит в DjVu: бумага — мелким
/// JPEG, буквы — однобитной маской в полном разрешении, цвет краски —
/// картинкой переднего плана через трафарет.
///
/// Проверяется и то, что цвет не перепутан местами: слева краска синяя,
/// справа красная — подмена слоёв или сдвиг маски это меняет.
#[test]
fn a_scan_page_goes_into_the_pdf_in_layers() {
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка пропущена");
        return;
    }
    use djvu_fixture::{book, ink, scan_page, scan_page_black_ink};
    let sandbox = Sandbox::new("djvu-layers");
    let words = [ink("Слева", 300, 400, 500, 70), ink("Справа", 1500, 400, 500, 70)];
    let coloured = scan_page(2480, 3508, 300, &[&words]);
    let black = scan_page_black_ink(2480, 3508, 300, &[&words]);
    let djvu = sandbox.path("скан.djvu");
    std::fs::write(&djvu, book(&[coloured, black], &[], None)).unwrap();
    let pdf = sandbox.path("скан.pdf");

    let outcome = convert_to::djvu_to_pdf(&djvu, &pdf, &Default::default()).expect("скан собирается");
    assert_eq!(outcome.page_count, 2);
    assert!(
        outcome.notes.iter().any(|n| n.contains("Слоями") && n.ends_with("2")),
        "{:?}",
        outcome.notes
    );

    // --- Что лежит в файле: три картинки вместо одного растра ---
    let raw = pdfdoc::load(&pdf, None).expect("lopdf читает результат");
    let page_id = pdfdoc::page_ids(&raw)[0];
    let xobjects = raw
        .get_dictionary(page_id)
        .and_then(|page| page.get(b"Resources"))
        .and_then(|res| res.as_dict())
        .and_then(|res| res.get(b"XObject"))
        .and_then(|xo| xo.as_dict())
        .expect("картинки листа");
    let stream = |name: &[u8]| {
        xobjects
            .get(name)
            .and_then(|im| im.as_reference())
            .and_then(|id| raw.get_object(id))
            .and_then(|obj| obj.as_stream())
            .unwrap_or_else(|_| panic!("нет картинки {}", String::from_utf8_lossy(name)))
    };
    let number = |stream: &lopdf::Stream, key: &[u8]| stream.dict.get(key).unwrap().as_i64().unwrap();

    // Фон втрое мельче листа по стороне — 2480 / 3, как он и лежит в DjVu.
    let background = stream(b"Im0");
    assert_eq!(background.dict.get(b"Filter").unwrap().as_name().unwrap(), b"DCTDecode");
    assert_eq!(number(background, b"Width"), 827);

    // Краска — картинка переднего плана, а форму ей задаёт трафарет из маски
    // в полном разрешении листа.
    let foreground = stream(b"Im1");
    assert_eq!(number(foreground, b"Width"), 207);
    let stencil = foreground
        .dict
        .get(b"Mask")
        .and_then(|m| m.as_reference())
        .and_then(|id| raw.get_object(id))
        .and_then(|obj| obj.as_stream())
        .expect("трафарет у переднего плана");
    assert!(stencil.dict.get(b"ImageMask").unwrap().as_bool().unwrap());
    assert_eq!(number(&stencil, b"Width"), 2480);
    assert_eq!(number(&stencil, b"BitsPerComponent"), 1);
    // Трафарет — та же маска в JBIG2. Перепутанный смысл бита здесь не дал бы
    // отказа, а залил бы краской бумагу вместо букв: это ловит сверка ниже.
    let filter = stencil.dict.get(b"Filter").unwrap().as_name().unwrap();
    assert_eq!(filter, b"JBIG2Decode", "{:?}", String::from_utf8_lossy(filter));

    // --- Что видно на листе ---
    // 150 dpi — ровно половина от 300: движок `djvu-rs` уменьшает точно, без
    // ошибки геометрии, которая у него есть на дробных масштабах.
    let shown = info::render_page(&pdf, None, 1, 150).expect("PDFium рисует лист").to_rgb8();
    assert_eq!(shown.dimensions(), (1240, 1754));
    let at = |x: u32, y: u32| shown.get_pixel(x, y).0;

    let left = at(275, 217);
    assert!(left[2] > left[0] + 40, "слева краска синяя: {left:?}");
    let right = at(875, 217);
    assert!(right[0] > right[2] + 40, "справа краска красная: {right:?}");
    let paper = at(600, 600);
    assert!(paper[0] > 200 && paper[0] >= paper[2], "бумага светлая и тёплая: {paper:?}");

    // --- То же, что рисует сам `djvu-rs`, с поправкой на JPEG ---
    //
    // Сверка идёт в родном разрешении листа, и это важно: ошибка геометрии
    // слоёв (например, если трафарет растянут по своей картинке, а не по
    // листу) на уменьшенной картинке размазывается и проходит мимо порога, а
    // здесь видна сразу — строки внизу листа уезжают на пиксели.
    let native = info::render_page(&pdf, None, 1, 300).expect("PDFium рисует лист 1:1").to_rgb8();
    let original = marinpdf_lib::djvu_reader::DjvuReader::open(&djvu)
        .unwrap()
        .page(0)
        .unwrap()
        .render(300)
        .unwrap()
        .image
        .to_rgb8();
    assert_eq!(native.dimensions(), original.dimensions());
    let total: u64 = native
        .as_raw()
        .iter()
        .zip(original.as_raw())
        .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64)
        .sum();
    let mean = total as f64 / native.as_raw().len() as f64;
    assert!(mean < 8.0, "лист разошёлся с отрисовкой движка: {mean:.1} на канал");

    // --- Лист без слоя переднего плана: краска одного цвета ---
    // Такой лист ложится самой маской с заливкой — картинка переднего плана
    // и трафарет ему не нужны вовсе.
    let second = pdfdoc::page_ids(&raw)[1];
    let ink_only = raw
        .get_dictionary(second)
        .and_then(|page| page.get(b"Resources"))
        .and_then(|res| res.as_dict())
        .and_then(|res| res.get(b"XObject"))
        .and_then(|xo| xo.as_dict())
        .and_then(|xo| xo.get(b"Im1"))
        .and_then(|im| im.as_reference())
        .and_then(|id| raw.get_object(id))
        .and_then(|obj| obj.as_stream())
        .expect("краска второго листа");
    assert!(ink_only.dict.get(b"ImageMask").unwrap().as_bool().unwrap());
    assert!(ink_only.dict.get(b"Mask").is_err(), "трафарет не нужен: цвет один");
    let black_page = info::render_page(&pdf, None, 2, 150).expect("PDFium рисует второй лист").to_rgb8();
    let ink_pixel = black_page.get_pixel(275, 217).0;
    assert!(ink_pixel.iter().all(|&c| c < 90), "краска чёрная: {ink_pixel:?}");
    let paper_pixel = black_page.get_pixel(600, 600).0;
    assert!(paper_pixel[0] > 200, "бумага на месте: {paper_pixel:?}");
}

/// Маска листа ложится в PDF кодеком JBIG2, и PDFium — другой декодер, не тот,
/// которым кодек сверяет себя сам, — рисует её обратно пиксель в пиксель.
///
/// Первый лист — «текст»: повторяющиеся буквы и их почти-копии без одного
/// пикселя. Он уходит словарём символов, а почти-копии — уточнением от
/// образца: это самая хитрая часть формата, и проверить её стоит чужим
/// декодером. Второй лист — полутон, который не ужимается вчетверо; он уходит
/// generic region, без словаря. Ширина обоих не кратна восьми: хвосты строк
/// тоже на проверке.
///
/// Размер первого листа взят у корпуса: 764×1112 при 129 dpi. На нём размер
/// листа и масштаб картинки расходились в пятом знаке (426.4186 против
/// 426.41864), картинка выходила на волосок шире листа, и PDFium растягивал её
/// на лишний столбец — половина листа съезжала на пиксель.
#[test]
fn a_mask_goes_into_jbig2_and_comes_back_pixel_for_pixel() {
    if !pdfium_engine::is_available() {
        eprintln!("PDFium недоступен — проверка пропущена");
        return;
    }
    use djvu_fixture::{bilevel_page_with_mask, book};
    let sandbox = Sandbox::new("djvu-jbig2");

    // Четыре буквы 14×20 с толщиной штриха в два пикселя; каждая пятая —
    // без одного пикселя внутри штриха.
    // Буквы стоят не строгой сеткой, а с разбросом в пару пикселей и в
    // случайном порядке, как в настоящем тексте. На сетке строки листа
    // повторяются целиком, и Flate ужимает их копиями лучше словаря: 648 байт
    // против 5 272 с разбросом — тогда тест проверял бы не JBIG2.
    let mut text = djvu_rs::Bitmap::new(764, 1112);
    let mut glyphs = 0;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    for line in 0..25u32 {
        for column in 0..30u32 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let kind = (state % 4) as u32;
            let left = 80 + column * 22 + ((state >> 8) % 4) as u32;
            let top = 100 + line * 40 + ((state >> 16) % 3) as u32;
            for y in 0..20u32 {
                for x in 0..14u32 {
                    let ink = match kind {
                        0 => x < 2 || x >= 12 || y < 2 || y >= 18,
                        1 => (6..9).contains(&x),
                        2 => y < 2 || x < 2 || x >= 12,
                        _ => y >= 18 || x < 2 || (6..8).contains(&x) || x >= 12,
                    };
                    let punched = glyphs % 5 == 4 && x == 0 && y == 9;
                    if ink && !punched {
                        text.set(left + x, top + y, true);
                    }
                }
            }
            glyphs += 1;
        }
    }

    // Полутон: плавное поле, растрированное по Флойду — Стейнбергу, как
    // иллюстрация в книге. Случайные точки не годятся: у них нет соседства, на
    // котором держится контекстный код, и Flate их ужимает не хуже JBIG2. Здесь
    // же Flate берёт 16 012 байт из 20 400, а JBIG2 generic — 9 314.
    let mut dots = djvu_rs::Bitmap::new(403, 400);
    let mut error = vec![0f32; 403 * 400];
    for y in 0..400usize {
        for x in 0..403usize {
            let (fx, fy) = (x as f32, y as f32);
            let field = 0.5 + 0.25 * (fx / 23.0 + fy / 37.0).sin() + 0.2 * (fx / 11.0 - fy / 17.0 + 1.3).sin();
            let value = field + error[y * 403 + x];
            let paper = if value < 0.5 { 0.0 } else { 1.0 };
            if paper == 0.0 {
                dots.set(x as u32, y as u32, true);
            }
            let spill = value - paper;
            if x + 1 < 403 {
                error[y * 403 + x + 1] += spill * 7.0 / 16.0;
            }
            if y + 1 < 400 {
                if x > 0 {
                    error[(y + 1) * 403 + x - 1] += spill * 3.0 / 16.0;
                }
                error[(y + 1) * 403 + x] += spill * 5.0 / 16.0;
                if x + 1 < 403 {
                    error[(y + 1) * 403 + x + 1] += spill / 16.0;
                }
            }
        }
    }

    let djvu = sandbox.path("маски.djvu");
    std::fs::write(
        &djvu,
        book(&[bilevel_page_with_mask(&text, 129), bilevel_page_with_mask(&dots, 150)], &[], None),
    )
    .unwrap();
    let pdf = sandbox.path("маски.pdf");
    let outcome = convert_to::djvu_to_pdf(&djvu, &pdf, &Default::default()).expect("книга собирается");
    assert!(!outcome.notes.iter().any(|n| n.contains("JBIG2")), "{:?}", outcome.notes);

    let raw = pdfdoc::load(&pdf, None).expect("lopdf читает результат");
    let image = |index: usize| {
        raw.get_dictionary(pdfdoc::page_ids(&raw)[index])
            .and_then(|page| page.get(b"Resources"))
            .and_then(|res| res.as_dict())
            .and_then(|res| res.get(b"XObject"))
            .and_then(|xo| xo.as_dict())
            .and_then(|xo| xo.get(b"Im0"))
            .and_then(|im| im.as_reference())
            .and_then(|id| raw.get_object(id))
            .and_then(|obj| obj.as_stream())
            .expect("картинка листа")
    };

    // --- Текст: словарь символов, и в нём есть уточнённые буквы ---
    let letters = image(0);
    assert_eq!(letters.dict.get(b"Filter").unwrap().as_name().unwrap(), b"JBIG2Decode");
    let globals = letters
        .dict
        .get(b"DecodeParms")
        .and_then(|p| p.as_dict())
        .and_then(|p| p.get(b"JBIG2Globals"))
        .and_then(|g| g.as_reference())
        .and_then(|id| raw.get_object(id))
        .and_then(|obj| obj.as_stream())
        .expect("словарь символов у текстового листа");
    assert!(!globals.content.is_empty());
    // Флаги текстовой области: сегмент сведений о странице занимает 30
    // байтов, заголовок текстовой области — ещё 12, флаги — 17-й и 18-й байты
    // её данных. `SBREFINE` (0x0002) — значит, почти-копии уточнялись от
    // образца, и PDFium ниже раскодировал и это.
    assert_eq!(letters.content[59..61], [0, 2], "уточнения в текстовой области");

    // --- Полутон: generic region, без словаря ---
    let noise = image(1);
    assert_eq!(noise.dict.get(b"Filter").unwrap().as_name().unwrap(), b"JBIG2Decode");
    assert!(noise.dict.get(b"DecodeParms").is_err(), "у generic region словаря нет");

    // --- PDFium рисует оба листа ровно такими, какими были маски ---
    let mismatches = |number: u32, mask: &djvu_rs::Bitmap, dpi: u32| {
        let shown = info::render_page(&pdf, None, number, dpi).expect("PDFium рисует лист").to_luma8();
        assert_eq!(shown.dimensions(), (mask.width, mask.height));
        let stride = mask.row_stride();
        (0..mask.height)
            .flat_map(|y| (0..mask.width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let ink = mask.data[y as usize * stride + x as usize / 8] >> (7 - x % 8) & 1 == 1;
                ink != (shown.get_pixel(x, y).0[0] < 128)
            })
            .count()
    };
    // Сверка — с маской, раскодированной из файла, а не с исходной: именно она
    // ушла в кодек, а точность кодировщика DjVu здесь не на проверке.
    let reader = marinpdf_lib::djvu_reader::DjvuReader::open(&djvu).unwrap();
    let mask = |index: usize| reader.page(index).unwrap().mask().unwrap().expect("маска листа");
    assert_eq!(mismatches(1, &mask(0), 129), 0, "текстовый лист разошёлся с маской");
    assert_eq!(mismatches(2, &mask(1), 150), 0, "полутон разошёлся с маской");
}

#[test]
fn a_broken_djvu_is_refused_without_leftovers() {
    let sandbox = Sandbox::new("djvu-broken");
    let djvu = sandbox.path("битый.djvu");
    std::fs::write(&djvu, b"AT&TFORM\x00\x00\x00\x10DJVMnot a djvu at all").unwrap();
    let pdf = sandbox.path("битый.pdf");

    let error = convert_to::djvu_to_pdf(&djvu, &pdf, &Default::default())
        .err()
        .expect("испорченный файл — отказ, а не паника");
    assert!(error.to_string().contains("битый.djvu"), "{error}");
    assert!(!pdf.exists());
    let leftovers: Vec<_> = std::fs::read_dir(&sandbox.dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

// ---------------------------------------------------------------------------
// Гиперссылки
// ---------------------------------------------------------------------------

/// Адрес, набранный текстом, виден просмотрщику ссылкой, «Из адресов» пишет
/// его в файл, а PDFium — другой движок, чем lopdf, который писал, — читает
/// записанное обратно.
#[test]
fn addresses_in_text_become_links_and_are_read_back() {
    use marinpdf_lib::ops::links::{self, LinkTarget};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("links");
    let pdf = make_text_pdf(
        &sandbox,
        "адреса",
        "Сайт: https://example.com/docs и почта support@example.com\nВторая строка без адресов.",
    );

    let before = info::page_text_layer(&pdf, None, 1).expect("прочитать слой");
    let guessed: Vec<_> = before.links.iter().filter(|link| !link.stored).collect();
    assert_eq!(guessed.len(), 2, "ссылки по тексту: {:?}", before.links);
    assert!(guessed.iter().any(|link| link.target
        == LinkTarget::Uri { uri: "https://example.com/docs".into() }));
    assert!(guessed.iter().any(|link| link.target
        == LinkTarget::Uri { uri: "mailto:support@example.com".into() }));

    let linked = sandbox.path("со-ссылками.pdf");
    let report = links::autolink(&source(&pdf), &linked).expect("поставить ссылки");
    assert_eq!(report.added, 2);

    let after = info::page_text_layer(&linked, None, 1).expect("перечитать слой");
    let stored: Vec<_> = after.links.iter().filter(|link| link.stored).collect();
    assert_eq!(stored.len(), 2, "записанные ссылки: {:?}", after.links);
    assert!(
        after.links.iter().all(|link| link.stored),
        "угаданная ссылка поверх записанной — дубль: {:?}",
        after.links
    );
    // Рамка записанной ссылки обязана лечь туда же, где была угаданная.
    for link in &guessed {
        let twin = stored
            .iter()
            .find(|other| other.target == link.target)
            .expect("ссылка переехала в файл");
        assert!((twin.left - link.left).abs() < 1.0 && (twin.top - link.top).abs() < 1.0);
    }

    // Второй раз ставить нечего — это ответ «ноль», а не отказ и не дубли:
    // файл не пишется вовсе.
    let again = sandbox.path("дважды.pdf");
    let second = links::autolink(&source(&linked), &again).expect("повтор — не отказ");
    assert_eq!(second.added, 0);
    assert!(second.outcome.outputs.is_empty(), "файл повторно не пишется");
    assert!(!again.exists(), "повторный файл не создан");
}

/// Ссылка, поставленная рамкой на повёрнутой странице, обязана вернуться в
/// просмотрщик той же рамкой: пересчёт экран → файл и файл → экран — два
/// разных места, и на `/Rotate` они уже однажды разъезжались.
#[test]
fn a_link_drawn_on_a_rotated_page_comes_back_in_place_and_goes_away() {
    use marinpdf_lib::ops::annotate::MarkupRect;
    use marinpdf_lib::ops::links::{self, LinkTarget};
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("link-rotated");
    let pdf = make_text_pdf(&sandbox, "лист", "Текст на повёрнутой странице.");

    let rotated = sandbox.path("повёрнут.pdf");
    let mut doc = lopdf::Document::load(&pdf).expect("открыть");
    let page_id = pdfdoc::page_ids(&doc)[0];
    doc.get_object_mut(page_id)
        .and_then(lopdf::Object::as_dict_mut)
        .expect("словарь страницы")
        .set("Rotate", 90);
    doc.save(&rotated).expect("сохранить");

    let rect = MarkupRect {
        left: 60.0,
        top: 80.0,
        width: 150.0,
        height: 24.0,
    };
    let linked = sandbox.path("ссылка.pdf");
    links::add_link(
        &source(&rotated),
        1,
        rect,
        &LinkTarget::Page { page: 1, top: None },
        &linked,
    )
        .expect("поставить ссылку");

    let layer = info::page_text_layer(&linked, None, 1).expect("перечитать");
    assert_eq!(layer.rotation, 90);
    let link = layer
        .links
        .iter()
        .find(|link| link.stored)
        .expect("ссылка обязана читаться");
    assert_eq!(link.target, LinkTarget::Page { page: 1, top: None });
    assert!(
        (link.left - rect.left).abs() < 1.0
            && (link.top - rect.top).abs() < 1.0
            && (link.width - rect.width).abs() < 1.0
            && (link.height - rect.height).abs() < 1.0,
        "рамка уехала: {link:?} против {rect:?}"
    );

    let removed = sandbox.path("без-ссылки.pdf");
    links::remove_link(&source(&linked), 1, rect, &removed).expect("убрать ссылку");
    let layer = info::page_text_layer(&removed, None, 1).expect("перечитать");
    assert!(layer.links.iter().all(|link| !link.stored), "{:?}", layer.links);
}

// ---------------------------------------------------------------------------
// Шрифт заметки по имени
// ---------------------------------------------------------------------------

/// Заметка, набранная Times New Roman, уходит в файл именно этим шрифтом, а
/// текст читается обратно — PDFium, не тем, кто писал.
#[cfg(windows)]
#[test]
fn a_note_in_times_new_roman_embeds_that_font() {
    if !pdfium_engine::is_available() {
        return;
    }
    let sandbox = Sandbox::new("note-font");
    let pdf = make_text_pdf(&sandbox, "основа", "Лист для заметки.");
    let item: annotate::MarkupItem = serde_json::from_value(serde_json::json!({
        "kind": "note",
        "page": 1,
        "rects": [{ "left": 60.0, "top": 200.0, "width": 300.0, "height": 60.0 }],
        "color": "transparent",
        "text": "Заметка шрифтом Times",
        "fontSize": 14.0,
        "fontFamily": "Times New Roman|bold",
    }))
    .expect("разобрать заметку");
    let output = sandbox.path("заметка.pdf");
    annotate::apply(&source(&pdf), &[item], &output).expect("записать заметку");

    let doc = lopdf::Document::load(&output).expect("открыть результат");
    let fonts: Vec<String> = doc
        .objects
        .values()
        .filter_map(|object| object.as_dict().ok())
        .filter(|dict| {
            dict.get(b"Type").and_then(lopdf::Object::as_name).ok() == Some(b"Font".as_slice())
        })
        .filter_map(|dict| dict.get(b"BaseFont").and_then(lopdf::Object::as_name).ok())
        .map(|name| String::from_utf8_lossy(name).to_string())
        .collect();
    assert!(
        fonts.iter().any(|name| name.contains("TimesNewRoman") && name.contains("Bold")),
        "в файле нет Times New Roman Bold: {fonts:?}"
    );

    let text = info::extract_text(&output, None, None).expect("прочитать текст");
    assert!(text.contains("Заметка шрифтом Times"), "{text}");
}

// ---------------------------------------------------------------------------
// Модели, которые уже лежат на машине разработки
// ---------------------------------------------------------------------------

/// Маска листа U-2-Net: светлый лист на тёмном столе обязан выйти белым, а
/// угол стола — чёрным. Проверяется контракт — вход, выход, сигмоида, — а
/// не точность.
///
/// `#[ignore]`: веса 4,5 МБ. Запуск: `cargo test --test pipeline -- --ignored u2netp`.
#[test]
#[ignore]
fn u2netp_masks_a_sheet_on_a_table() {
    use marinpdf_lib::scan::neural;

    marinpdf_lib::ai::install("detect/u2netp", |_, _| {}).expect("U-2-Net должна скачиваться");
    let entry = marinpdf_lib::ai::catalog::find("detect/u2netp").expect("модель в каталоге");

    let mut canvas = image::RgbImage::from_pixel(900, 1200, image::Rgb([52u8, 38, 30]));
    for y in 160..1040 {
        for x in 140..760 {
            canvas.put_pixel(x, y, image::Rgb([244u8, 242, 236]));
        }
    }
    for row in 0..12 {
        let top = 240 + row * 64;
        for y in top..top + 16 {
            for x in 200..700 {
                canvas.put_pixel(x, y, image::Rgb([40u8, 40, 44]));
            }
        }
    }
    let image = image::DynamicImage::ImageRgb8(canvas);
    let mask = neural::document_mask(&entry, &image).expect("маска обязана посчитаться");

    let (width, height) = mask.dimensions();
    let centre = mask.get_pixel(width / 2, height / 2).0[0];
    let corner = mask.get_pixel(3, 3).0[0];
    assert!(centre > 128, "середина листа не попала в маску: {centre}");
    assert!(corner < 128, "угол стола попал в маску: {corner}");
}

/// Opus-MT en→ru: токенизатор, кодировщик, декодер и разбор ответа.
///
/// `#[ignore]`: веса около 110 МБ. Запуск: `cargo test --test pipeline -- --ignored opus_mt`.
#[test]
#[ignore]
fn opus_mt_translates_english_into_russian() {
    use marinpdf_lib::nmt;

    if !nmt::is_ready("en", "ru") {
        marinpdf_lib::ai::install(&marinpdf_lib::ai::catalog::translate_id("en", "ru"), |_, _| {})
            .expect("пара en→ru должна скачиваться");
    }
    let translated = nmt::translate("The weather is very good today.", "en", "ru", None)
        .expect("перевод обязан отработать");
    assert!(
        translated.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')),
        "в переводе нет кириллицы: {translated}"
    );
    assert!(!translated.to_lowercase().contains("weather"), "{translated}");
}

/// Сколько стоит локальный перевод абзаца — базовый счётчик.
///
/// Без него любая правка скорости выглядит как «стало быстрее» на глаз.
/// Абзац взят типовой: четыре предложения, как в книге.
///
/// `#[ignore]`: веса около 110 МБ. Запуск:
/// `cargo test --test pipeline -- --ignored local_speed`.
#[test]
#[ignore]
fn the_local_translator_is_measured() {
    use marinpdf_lib::nmt;

    if !nmt::is_ready("en", "ru") {
        marinpdf_lib::ai::install(&marinpdf_lib::ai::catalog::translate_id("en", "ru"), |_, _| {})
            .expect("пара en→ru должна скачиваться");
    }
    let paragraph = "The quick brown fox jumps over the lazy dog near the old mill. \
        Every morning the miller counted the sacks of flour and the barrels of grain. \
        The river below the mill was cold and slow, and the boys swam there in summer. \
        By evening the light turned the water copper and the village went quiet.";

    // Прогрев: первый вызов поднимает модель, и его время к переводу не
    // относится.
    nmt::translate("Hello.", "en", "ru", None).expect("перевод обязан отработать");

    let rounds = 5;
    let started = std::time::Instant::now();
    for _ in 0..rounds {
        nmt::translate(paragraph, "en", "ru", None).expect("перевод обязан отработать");
    }
    let each = started.elapsed() / rounds;
    eprintln!(
        "по одному: абзац переводится за {} мс; документ на 300 абзацев — {} с",
        each.as_millis(),
        each.as_millis() * 300 / 1000
    );

    // Пачкой: абзацы за один проход модели. Размер пачки можно менять
    // переменной окружения — на нём и мерили, какая величина выгоднее.
    let size: usize = std::env::var("MARIN_NMT_BATCH")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(16);
    let batch: Vec<String> = (0..size).map(|_| paragraph.to_string()).collect();
    let started = std::time::Instant::now();
    let translated = nmt::translate_batch(&batch, "en", "ru", None).expect("пачка обязана отработать");
    let each = started.elapsed() / batch.len() as u32;
    eprintln!(
        "пачкой по {size}: абзац переводится за {} мс; документ на 300 абзацев — {} с",
        each.as_millis(),
        each.as_millis() * 300 / 1000
    );
    assert_eq!(translated.len(), batch.len());
    for text in &translated {
        assert!(
            text.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')),
            "в переводе нет кириллицы: {text}"
        );
    }
    // Все восемь строк одинаковы — перевод должен совпасть с поабзацным.
    assert!(
        translated.windows(2).all(|pair| pair[0] == pair[1]),
        "пачка дала разные переводы: {translated:?}"
    );
    let single = nmt::translate(paragraph, "en", "ru", None).expect("перевод обязан отработать");
    assert_eq!(single.trim(), translated[0].trim(), "пачка и по одному разошлись");

    // Абзацы разной длины: короткий дополняется до общего, и пустота не
    // должна попасть в его перевод.
    let mixed = vec![
        "Hello.".to_string(),
        paragraph.to_string(),
        "The train was late again.".to_string(),
    ];
    let packed = nmt::translate_batch(&mixed, "en", "ru", None).expect("пачка обязана отработать");
    assert_eq!(packed.len(), mixed.len());
    for (text, source) in packed.iter().zip(mixed.iter()) {
        let alone = nmt::translate(source, "en", "ru", None).expect("перевод обязан отработать");
        assert_eq!(text.trim(), alone.trim(), "разные длины разошлись: {text} / {alone}");
    }
}

/// Движок Firefox Translations: перевод, пачка и сходимость с поабзацным.
///
/// Отдельно от замера Opus-MT, потому что это другой движок и другой файл
/// модели: 31 МБ вместо 110.
///
/// `#[ignore]`: веса около 35 МБ, и модель скачивается. Запуск:
/// `cargo test --test pipeline -- --ignored firefox_engine`.
#[test]
#[ignore]
fn the_firefox_engine_translates_and_batches() {
    use marinpdf_lib::ai::catalog;
    use marinpdf_lib::fxengine;

    let id = "translate/firefox-en-ru";
    let entry = catalog::find(id).expect("запись Firefox Translations должна быть в каталоге");
    if !entry.is_installed() {
        marinpdf_lib::ai::install(id, |_, _| {}).expect("модель должна скачиваться");
    }
    assert!(
        fxengine::is_ready("en", "ru"),
        "пара en→ru обязана быть готова после установки"
    );

    let paragraph = "The quick brown fox jumps over the lazy dog near the old mill. \
        Every morning the miller counted the sacks of flour and the barrels of grain. \
        The river below the mill was cold and slow, and the boys swam there in summer. \
        By evening the light turned the water copper and the village went quiet.";

    // Прогрев: первый вызов поднимает модель.
    fxengine::translate("Hello.", "en", "ru").expect("перевод обязан отработать");

    let started = std::time::Instant::now();
    let alone = fxengine::translate(paragraph, "en", "ru").expect("перевод обязан отработать");
    let each = started.elapsed();
    eprintln!(
        "Firefox Translations: абзац переводится за {} мс; документ на 300 абзацев — {} с",
        each.as_millis(),
        each.as_millis() * 300 / 1000
    );
    assert!(
        alone.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')),
        "в переводе нет кириллицы: {alone}"
    );

    // Пачка: абзацы независимы, поэтому перевод обязан совпасть с поабзацным
    // до знака — и для одинаковых абзацев, и для разной длины.
    let mixed = vec![
        "Hello.".to_string(),
        paragraph.to_string(),
        "The train was late again.".to_string(),
    ];
    let started = std::time::Instant::now();
    let packed = fxengine::translate_batch(&mixed, "en", "ru").expect("пачка обязана отработать");
    eprintln!(
        "пачкой из трёх: {} мс",
        started.elapsed().as_millis()
    );
    assert_eq!(packed.len(), mixed.len());
    for (text, source) in packed.iter().zip(mixed.iter()) {
        let one = fxengine::translate(source, "en", "ru").expect("перевод обязан отработать");
        assert_eq!(
            text.trim(),
            one.trim(),
            "пачка и по одному разошлись: {text} / {one}"
        );
    }
}

/// Английский распознаватель PP-OCR — отдельно от кириллического, который
/// при подборе по языку его заслоняет (он тоже читает латиницу).
///
/// `#[ignore]`: веса около 13 МБ. Запуск: `cargo test --test pipeline -- --ignored ppocr`.
#[test]
#[ignore]
fn ppocr_reads_a_rendered_english_page() {
    use marinpdf_lib::ai::catalog;
    use marinpdf_lib::ppocr;

    for id in ["ocr/ppocrv5-det-mobile", "ocr/ppocrv5-rec-en"] {
        marinpdf_lib::ai::install(id, |_, _| {}).expect("модель PP-OCR должна скачиваться");
    }
    let models = ppocr::Models {
        detector: catalog::find("ocr/ppocrv5-det-mobile").expect("детектор"),
        recognizer: catalog::find("ocr/ppocrv5-rec-en").expect("распознаватель"),
    };

    let sandbox = Sandbox::new("ppocr-en");
    let text = "Recognition is checked on a real rendered page.\n\
                The detector finds lines and the recognizer reads them.";
    let pdf = make_text_pdf(&sandbox, "page", text);
    let image = info::render_page(&pdf, None, 1, 300).expect("нарисовать страницу");

    let words = ppocr::recognize_with(&models, &image).expect("распознавание обязано отработать");
    let found: Vec<String> = words
        .iter()
        .map(|w| w.text.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .collect();
    let expected: Vec<String> = text
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase())
        .filter(|w| w.chars().count() >= 4)
        .collect();
    let hits = expected.iter().filter(|w| found.contains(w)).count();
    assert!(hits * 10 >= expected.len() * 7, "узнано {hits} из {}: {found:?}", expected.len());
}
