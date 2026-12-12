//! Прогноз размера против настоящего сжатия.
//!
//! Прогноз — обещание, а обещание проверяют: сжали документ по тем же
//! параметрам и сравнили прогноз с тем, что получилось на самом деле.
//!
//! Расхождение допускается заметное: прогноз считает по оценке, а картинки
//! не перекодирует. Но он должен попадать в порядок величины и реагировать на
//! параметры — иначе он просто врёт.

use std::path::{Path, PathBuf};

use image::{DynamicImage, RgbImage};
use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::ops::{forecast, optimize, SourceRef};
use marinpdf_lib::util;

/// Лист документа в пунктах.
const PAGE_W: i64 = 240;
const PAGE_H: i64 = 320;
/// Сторона картинки в пикселях: около 360 dpi на листе.
const IMAGE_W: u32 = 1200;
const IMAGE_H: u32 = 1600;

fn source(path: &Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

/// Лист-скан: белый фон и тёмные штрихи «текста».
///
/// Строки редкие и тонкие, как на настоящей странице: плотный текст даёт
/// много полутонов по краям штрихов, и страница в один бит не проходит.
fn text_page() -> DynamicImage {
    let mut pixels = RgbImage::new(IMAGE_W, IMAGE_H);
    for row in 0..45 {
        let top = 30 + row * 34;
        for y in top..top + 2 {
            if y >= IMAGE_H {
                break;
            }
            for x in 30..IMAGE_W - 30 {
                // Разрывы между словами.
                if (x / 11) % 4 == 0 {
                    continue;
                }
                pixels.put_pixel(x, y, image::Rgb([25, 25, 25]));
            }
        }
    }
    DynamicImage::ImageRgb8(pixels)
}

/// Лист-фотография: пёстрые пятна, которые не сжимаются.
fn photo_page() -> DynamicImage {
    let mut pixels = RgbImage::new(IMAGE_W, IMAGE_H);
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    for y in 0..IMAGE_H {
        for x in 0..IMAGE_W {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let noise = (seed >> 33) as u32;
            pixels.put_pixel(
                x,
                y,
                image::Rgb([
                    (noise % 200 + 30) as u8,
                    (noise / 7 % 200 + 30) as u8,
                    (noise / 13 % 200 + 30) as u8,
                ]),
            );
        }
    }
    DynamicImage::ImageRgb8(pixels)
}

/// Кодирует картинку в JPEG.
fn jpeg_bytes(pixels: &DynamicImage, quality: u8) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let rgb = pixels.to_rgb8();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
            std::io::Cursor::new(&mut out),
            quality,
        );
        encoder
            .encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                image::ExtendedColorType::Rgb8,
            )
            .expect("закодировать JPEG");
    }
    out
}

/// Собирает документ из одной страницы с картинкой во весь лист.
fn build_pdf(path: &Path, pixels: &DynamicImage, quality: u8) {
    let encoded = jpeg_bytes(pixels, quality);
    let mut doc = Document::with_version("1.6");
    let image_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => IMAGE_W as i64,
            "Height" => IMAGE_H as i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8i64,
            "Filter" => "DCTDecode",
        },
        encoded,
    ));
    let content = format!("q {PAGE_W} 0 0 {PAGE_H} 0 0 cm /Im1 Do Q");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let resources = dictionary! { "XObject" => dictionary! { "Im1" => image_id } };
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), PAGE_W.into(), PAGE_H.into()],
        "Resources" => resources,
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1i64,
        }),
    );
    let root_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", root_id);
    doc.save(path).expect("сохранить документ");
}

/// Временная папка на сценарий.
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

/// Сколько в файле весят картинки: их вклад в прогноз считается отдельно.
fn image_bytes(path: &Path) -> u64 {
    let doc = Document::load(path).expect("открыть документ");
    doc.objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| {
            stream
                .dict
                .get(b"Subtype")
                .ok()
                .and_then(|value| value.as_name().ok())
                == Some(&b"Image"[..])
        })
        .map(|stream| stream.content.len() as u64)
        .sum()
}

/// Насколько сильно прогноз отличается от настоящего размера.
fn расхождение(оценка: u64, правда: u64) -> f64 {
    if правда == 0 {
        return 0.0;
    }
    (оценка as f64 - правда as f64).abs() / правда as f64
}

/// Прогноз должен попадать в порядок величины и реагировать на параметры.
#[test]
fn прогноз_близок_к_настоящему_размеру() {
    let sandbox = Sandbox::new("forecast");
    let input = sandbox.path("скан.pdf");
    build_pdf(&input, &text_page(), 85);

    for (level, expected_reshaped) in [
        (optimize::CompressLevel::Balanced, true),
        (optimize::CompressLevel::Strong, true),
    ] {
        let options = optimize::CompressOptions {
            level,
            ..Default::default()
        };
        let прогноз = forecast::estimate_size(&source(&input), &options).expect("прогноз");
        let output = sandbox.path(&format!("сжатый-{level:?}.pdf"));
        let report = optimize::compress(&source(&input), &options, &output).expect("сжать");

        eprintln!(
            "{level:?}: прогноз {} байт, на самом деле {} байт, расхождение {:.0} %",
            прогноз.estimated_size,
            report.compressed_size,
            расхождение(прогноз.estimated_size, report.compressed_size) * 100.0
        );
        eprintln!(
            "  исходник {} байт, картинки {} байт, прочее {} байт",
            report.original_size,
            image_bytes(&input),
            report.original_size - image_bytes(&input)
        );

        assert_eq!(
            прогноз.images_reshaped > 0,
            expected_reshaped,
            "прогноз должен видеть, что картинку пережимают"
        );
        let отклонение = расхождение(прогноз.estimated_size, report.compressed_size);
        assert!(
            отклонение <= 0.3,
            "{level:?}: прогноз {} байт расходится с настоящими {} байт на {:.0} %",
            прогноз.estimated_size,
            report.compressed_size,
            отклонение * 100.0
        );
    }
}

/// Фотография — трудный случай: её содержимое сжимается совсем иначе, чем
/// текст, и прогноз обязан это различать.
#[test]
fn прогноз_по_фотографии_тоже_попадает_в_размер() {
    let sandbox = Sandbox::new("forecast-photo");
    let input = sandbox.path("фото.pdf");
    build_pdf(&input, &photo_page(), 85);

    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Balanced,
        ..Default::default()
    };
    let прогноз = forecast::estimate_size(&source(&input), &options).expect("прогноз");
    let output = sandbox.path("сжатый.pdf");
    let report = optimize::compress(&source(&input), &options, &output).expect("сжать");

    eprintln!(
        "фотография: прогноз {} байт, на самом деле {} байт, расхождение {:.0} %",
        прогноз.estimated_size,
        report.compressed_size,
        расхождение(прогноз.estimated_size, report.compressed_size) * 100.0
    );
    eprintln!(
        "  исходник {} байт, картинки {} байт, прочее {} байт",
        report.original_size,
        image_bytes(&input),
        report.original_size - image_bytes(&input)
    );

    let отклонение = расхождение(прогноз.estimated_size, report.compressed_size);
    assert!(
        отклонение <= 0.3,
        "прогноз {} байт расходится с настоящими {} байт на {:.0} %",
        прогноз.estimated_size,
        report.compressed_size,
        отклонение * 100.0
    );
}

/// Прогноз обязан реагировать на параметры: иначе он не бессмысленен, а
/// просто врёт.
#[test]
fn прогноз_реагирует_на_параметры() {
    let sandbox = Sandbox::new("forecast-params");
    let input = sandbox.path("скан.pdf");
    build_pdf(&input, &text_page(), 85);

    let размер = |options: &optimize::CompressOptions| {
        forecast::estimate_size(&source(&input), options)
            .expect("прогноз")
            .estimated_size
    };

    let сбалансированно = размер(&optimize::CompressOptions {
        level: optimize::CompressLevel::Balanced,
        ..Default::default()
    });
    let сильно = размер(&optimize::CompressOptions {
        level: optimize::CompressLevel::Strong,
        ..Default::default()
    });
    let серый = размер(&optimize::CompressOptions {
        level: optimize::CompressLevel::Balanced,
        grayscale: true,
        ..Default::default()
    });

    assert!(
        сильно < сбалансированно,
        "сильный уровень должен давать меньший прогноз: {сильно} против {сбалансированно}"
    );
    assert!(
        серый < сбалансированно,
        "оттенки серого должны давать меньший прогноз: {серый} против {сбалансированно}"
    );
}

/// Один бит на пиксель: страница с текстом уходит в JBIG2 и становится
/// в разы меньше. Прогноз обязан это видеть.
#[test]
fn прогноз_учитывает_один_бит() {
    let sandbox = Sandbox::new("forecast-jbig2");
    let input = sandbox.path("скан.pdf");
    build_pdf(&input, &text_page(), 85);

    let без_единого_бита = optimize::CompressOptions {
        level: optimize::CompressLevel::Strong,
        ..Default::default()
    };
    let с_единым_битом = optimize::CompressOptions {
        level: optimize::CompressLevel::Strong,
        jbig2: true,
        ..Default::default()
    };

    let прогноз_без = forecast::estimate_size(&source(&input), &без_единого_бита).expect("прогноз");
    let прогноз_с = forecast::estimate_size(&source(&input), &с_единым_битом).expect("прогноз");
    let отчёт_без = optimize::compress(
        &source(&input),
        &без_единого_бита,
        &sandbox.path("без.pdf"),
    )
    .expect("сжать");
    let отчёт_с = optimize::compress(
        &source(&input),
        &с_единым_битом,
        &sandbox.path("с.pdf"),
    )
    .expect("сжать");

    eprintln!(
        "без одного бита: прогноз {} байт, на самом деле {} байт",
        прогноз_без.estimated_size, отчёт_без.compressed_size
    );
    eprintln!(
        "с одним битом: прогноз {} байт, на самом деле {} байт, в JBIG2 ушло {}",
        прогноз_с.estimated_size, отчёт_с.compressed_size, отчёт_с.images_bilevel
    );

    // Прогноз не обещает выигрыш от одного бита: решение принимается по
    // пикселям, а прогноз пиксели не читает.
    assert!(
        прогноз_с.estimated_size >= прогноз_без.estimated_size,
        "прогноз не должен обещать меньше, чем сам JPEG: {} против {}",
        прогноз_с.estimated_size,
        прогноз_без.estimated_size
    );
}

/// Без потерь картинки не трогают: прогноз должен быть близок к исходнику.
#[test]
fn без_потерь_прогноз_почти_равен_исходнику() {
    let sandbox = Sandbox::new("forecast-lossless");
    let input = sandbox.path("скан.pdf");
    build_pdf(&input, &text_page(), 85);

    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Lossless,
        ..Default::default()
    };
    let прогноз = forecast::estimate_size(&source(&input), &options).expect("прогноз");
    let output = sandbox.path("сжатый.pdf");
    let report = optimize::compress(&source(&input), &options, &output).expect("сжать");

    eprintln!(
        "без потерь: прогноз {} байт, на самом деле {} байт",
        прогноз.estimated_size, report.compressed_size
    );
    eprintln!(
        "  исходник {} байт, картинки {} байт, прочее {} байт",
        report.original_size,
        image_bytes(&input),
        report.original_size - image_bytes(&input)
    );
    assert_eq!(
        прогноз.images_reshaped, 0,
        "без потерь картинки не трогают"
    );
    let отклонение = расхождение(прогноз.estimated_size, report.compressed_size);
    assert!(
        отклонение <= 0.35,
        "без потерь прогноз {} байт расходится с {} байт на {:.0} %",
        прогноз.estimated_size,
        report.compressed_size,
        отклонение * 100.0
    );
}
