//! JBIG2 в компрессоре: монохромная страница уходит в один бит, пустая
//! альфа-маска вырезается, а на листе остаются те же тёмные штрихи.
//!
//! Отдельно проверяется полярность: в JBIG2 единица — чёрный, а фильтр
//! `/JBIG2Decode` в PDF инвертирует её сам. Если это не так, страница
//! выйдет наоборот — белым по чёрному, и читать её нельзя.

use std::path::{Path, PathBuf};

use lopdf::{dictionary, Document, Object, Stream};
use marinpdf_lib::ops::{info, optimize};
use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::{pdfium_engine, util};

/// Сторона листа и картинки в пикселях.
const SIZE: u32 = 600;

fn source(path: &Path) -> SourceRef {
    SourceRef {
        path: util::path_str(path),
        pages: None,
        password: None,
    }
}

/// Лист-скан: белый фон, тёмные полосы «текста» и сверху непрозрачная
/// альфа-маска — как у настоящего скана.
fn build_scanned_pdf(path: &Path) {
    let mut pixels = vec![255u8; (SIZE * SIZE * 3) as usize];
    for row in 0..(SIZE / 12) {
        let top = 8 + row * 12;
        for y in top..top + 3 {
            if y >= SIZE {
                break;
            }
            for x in 8..SIZE - 8 {
                // Штрихи «текста» с разрывами между словами.
                if (x / 7) % 3 == 0 {
                    continue;
                }
                for channel in 0..3 {
                    pixels[((y * SIZE + x) * 3 + channel) as usize] = 20;
                }
            }
        }
    }

    let mut doc = Document::with_version("1.6");

    let mut image = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => SIZE as i64,
            "Height" => SIZE as i64,
            "ColorSpace" => "DeviceRGB",
            "BitsPerComponent" => 8i64,
        },
        pixels,
    );
    image.compress().expect("сжать картинку");
    let image_id = doc.add_object(image);

    // Альфа-маска: непрозрачная всюду — она ничего не скрывает.
    let mut mask = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => SIZE as i64,
            "Height" => SIZE as i64,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8i64,
        },
        vec![255u8; (SIZE * SIZE) as usize],
    );
    mask.compress().expect("сжать маску");
    let mask_id = doc.add_object(mask);
    doc.get_object_mut(image_id)
        .expect("объект картинки")
        .as_stream_mut()
        .expect("поток картинки")
        .dict
        .set("SMask", Object::Reference(mask_id));

    let content = format!("q {SIZE} 0 0 {SIZE} 0 0 cm /Im1 Do Q");
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let resources = dictionary! { "XObject" => dictionary! { "Im1" => image_id } };
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), SIZE.into(), SIZE.into()],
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
    );    let root_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", root_id);
    doc.save(path).expect("сохранить документ");
}

/// Картинка со страницы готового документа.
///
/// `page_number` — номер страницы, как его считают читатели: с единицы.
fn page_image(doc: &Document, page_number: u32) -> lopdf::Dictionary {
    /// Разрешает ссылку в объект.
    fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
        match object {
            Object::Reference(id) => doc.get_object(*id).unwrap_or(&Object::Null),
            other => other,
        }
    }

    let page_id = doc
        .get_pages()
        .get(&page_number)
        .copied()
        .expect("страница");
    let page = doc.get_dictionary(page_id).expect("словарь страницы");
    let resources = resolve(doc, &page.get(b"Resources").expect("ресурсы"));
    let xobjects = resolve(doc, &resources.as_dict().expect("ресурсы-словарь").get(b"XObject").expect("картинки"));
    xobjects
        .as_dict()
        .expect("словарь картинок")
        .iter()
        .find_map(|(_, value)| {
            let stream = resolve(doc, value).as_stream().ok()?;
            if stream.dict.get(b"Subtype").ok()?.as_name().ok()? == b"Image" {
                Some(stream.dict.clone())
            } else {
                None
            }
        })
        .expect("картинка на странице")
}

#[test]
fn monochrome_page_goes_to_jbig2_and_loses_its_empty_mask() {
    let dir: PathBuf = std::env::temp_dir().join("marinpdf-jbig2-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("временная папка");
    let input = dir.join("скан.pdf");
    let output = dir.join("сжатый.pdf");
    build_scanned_pdf(&input);

    let options = optimize::CompressOptions {
        level: optimize::CompressLevel::Strong,
        jbig2: true,
        ..Default::default()
    };
    let report = optimize::compress(&source(&input), &options, &output).expect("сжать документ");
    assert_eq!(report.images_processed, 1, "картинка должна быть обработана");
    assert!(
        report.compressed_size < report.original_size,
        "файл должен уменьшиться: {} → {}",
        report.original_size,
        report.compressed_size
    );

    let doc = Document::load(&output).expect("открыть результат");
    let image = page_image(&doc, 1);
    assert_eq!(
        image.get(b"Filter").ok().and_then(|f| f.as_name().ok()),
        Some(&b"JBIG2Decode"[..]),
        "монохромная страница должна уйти в JBIG2"
    );
    assert_eq!(
        image.get(b"BitsPerComponent").ok().and_then(|b| b.as_i64().ok()),
        Some(1),
        "в JBIG2 один бит на пиксель"
    );
    assert!(
        image.get(b"SMask").is_err(),
        "пустая альфа-маска должна быть вырезана"
    );

    // Маска стала ненужной — её объекта в файле быть не должно. Отличаем её
    // от самой картинки: та стала `/DeviceGray`, но с одним битом на пиксель.
    let orphans = doc
        .objects
        .values()
        .filter(|object| {
            object
                .as_stream()
                .map(|stream| {
                    stream.dict.get(b"Width").ok().and_then(|w| w.as_i64().ok()) == Some(SIZE as i64)
                        && stream.dict.get(b"ColorSpace").ok().and_then(|c| c.as_name().ok())
                            == Some(&b"DeviceGray"[..])
                        && stream.dict.get(b"BitsPerComponent").ok().and_then(|b| b.as_i64().ok())
                            == Some(8)
                })
                .unwrap_or(false)
        })
        .count();
    assert_eq!(orphans, 0, "объект осиротевшей маски должен исчезнуть");

    // Полярность: тёмные штрихи остаются тёмными, бумага — белой.
    if !pdfium_engine::is_available() {
        return;
    }
    let rendered = pdfium_engine::open(&output, None)
        .expect("открыть результат движком")
        .pages()
        .get(0)
        .expect("страница");
    let bitmap = info::render_page_image(&rendered, 72)
        .expect("нарисовать страницу")
        .to_rgb8();
    assert_eq!(bitmap.width(), SIZE, "размер отрисовки");
    let ink = bitmap.get_pixel(20, 9);
    let paper = bitmap.get_pixel(3, 9);
    assert!(
        ink[0] < 120,
        "штрих должен остаться тёмным, а он {:?}",
        ink.0
    );
    assert!(
        paper[0] > 200,
        "бумага должна остаться белой, а она {:?}",
        paper.0
    );
}
