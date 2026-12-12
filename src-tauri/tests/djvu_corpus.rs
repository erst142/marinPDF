//! Прогон DjVu → PDF на публичном корпусе `djvu-rs` (tests/corpus) со сверкой
//! по DjVuLibre: выборочные страницы результата рисует PDFium, оригинал — `ddjvu`,
//! и картинки сравниваются попиксельно. Это другой движок на обоих концах:
//! ни декодер `djvu-rs`, ни наш писатель PDF в эталоне не участвуют.
//!
//! MARINPDF_DJVU_CORPUS=<каталог> MARINPDF_DJVU_OUT=<каталог> \
//!   cargo test --test djvu_corpus -- --ignored --nocapture

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use image::{DynamicImage, RgbImage};
use marinpdf_lib::djvu_reader::DjvuReader;
use marinpdf_lib::ops::{convert_to, info};
use marinpdf_lib::pdfium_engine;

/// Разрешение сверки. Мелко, но рамки, слои и сдвиги видны сразу.
///
/// Задирать его стоит, когда лист записан слоями: однобитную маску PDFium
/// ужимает без сглаживания, и на сильном уменьшении её текст выходит жирнее,
/// чем у `ddjvu`, — при том что данные те же. `MARINPDF_DJVU_DPI`.
fn dpi() -> u32 {
    std::env::var("MARINPDF_DJVU_DPI")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50)
}

fn ddjvu() -> PathBuf {
    std::env::var("MARINPDF_DDJVU")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(r"C:\Program Files\DjVuLibre\ddjvu.exe"))
}

/// Страницы для сверки (с единицы): короткие книги целиком, длинные — выборкой.
fn sample(count: usize) -> Vec<usize> {
    if count <= 24 {
        return (1..=count).collect();
    }
    let mut pages: Vec<usize> = vec![1, 2, 3];
    pages.extend((1..=count).step_by(37).skip(1));
    pages.push(count);
    pages.sort_unstable();
    pages.dedup();
    pages
}

fn read_ppm(path: &Path) -> RgbImage {
    let data = std::fs::read(path).expect("прочитать PPM");
    // Заголовок `ddjvu`: "P6\n<w> <h>\n255\n" — комментариев не пишет.
    let mut fields = Vec::new();
    let mut pos = 0;
    while fields.len() < 4 {
        while data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let start = pos;
        while !data[pos].is_ascii_whitespace() {
            pos += 1;
        }
        fields.push(String::from_utf8_lossy(&data[start..pos]).into_owned());
    }
    assert_eq!(fields[0], "P6", "ожидался PPM");
    let (w, h): (u32, u32) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    let body = data[pos + 1..].to_vec();
    RgbImage::from_raw(w, h, body).expect("размер PPM")
}

/// Средняя разница на канал и доля пикселей, где яркость разошлась сильно.
fn compare(ours: &RgbImage, reference: &RgbImage) -> (f64, f64) {
    let w = ours.width().min(reference.width());
    let h = ours.height().min(reference.height());
    let (mut sum, mut far, mut n) = (0u64, 0u64, 0u64);
    for y in 0..h {
        for x in 0..w {
            let a = ours.get_pixel(x, y).0;
            let b = reference.get_pixel(x, y).0;
            let mut luma = (0i32, 0i32);
            for c in 0..3 {
                sum += (a[c] as i32 - b[c] as i32).unsigned_abs() as u64;
                luma.0 += a[c] as i32;
                luma.1 += b[c] as i32;
            }
            if (luma.0 - luma.1).abs() / 3 > 96 {
                far += 1;
            }
            n += 1;
        }
    }
    (sum as f64 / (3 * n) as f64, 100.0 * far as f64 / n as f64)
}

#[test]
#[ignore = "нужен корпус djvu-rs и DjVuLibre"]
fn corpus_converts_and_matches_djvulibre() {
    let dir = PathBuf::from(std::env::var("MARINPDF_DJVU_CORPUS").expect("MARINPDF_DJVU_CORPUS"));
    let out = PathBuf::from(std::env::var("MARINPDF_DJVU_OUT").expect("MARINPDF_DJVU_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    assert!(pdfium_engine::is_available(), "PDFium недоступен");
    let dpi = dpi();
    println!("Сверка при {dpi} dpi");

    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "djvu"))
        .collect();
    // `MARINPDF_DJVU_ONLY` — часть имени: прогнать одну книгу, а не весь корпус.
    if let Ok(only) = std::env::var("MARINPDF_DJVU_ONLY") {
        files.retain(|p| p.file_name().unwrap().to_string_lossy().contains(&only));
    }
    files.sort();

    let mut failures = Vec::new();
    for djvu in &files {
        let name = djvu.file_stem().unwrap().to_string_lossy().into_owned();
        let pdf = out.join(format!("{name}.pdf"));
        let expected = DjvuReader::open(djvu).map(|r| r.page_count()).unwrap_or(0);

        let timer = Instant::now();
        let outcome = match convert_to::djvu_to_pdf(djvu, &pdf, &Default::default()) {
            Ok(o) => o,
            Err(e) => {
                println!("\n### {name}: ОШИБКА конвертации: {e}");
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let seconds = timer.elapsed().as_secs_f64();
        println!(
            "\n### {name}: {} стр. за {seconds:.1} с, {:.1} МБ (DjVu {:.1} МБ)",
            outcome.page_count,
            outcome.size_bytes as f64 / 1e6,
            std::fs::metadata(djvu).unwrap().len() as f64 / 1e6,
        );
        for note in &outcome.notes {
            println!("  примечание: {note}");
        }
        if outcome.page_count as usize != expected {
            failures.push(format!("{name}: страниц {} вместо {expected}", outcome.page_count));
        }

        let doc = pdfium_engine::open(&pdf, None).expect("PDFium открывает результат");
        let total = doc.pages().len() as usize;
        if total != expected {
            failures.push(format!("{name}: PDFium видит {total} стр. вместо {expected}"));
        }
        for number in sample(total) {
            let page = doc.pages().get((number - 1) as i32).expect("страница");
            let ours = info::render_page_image(&page, dpi).expect("PDFium рисует").to_rgb8();
            drop(page);
            let ppm = out.join(format!("{name}-{number}.ppm"));
            let status = Command::new(ddjvu())
                .arg("-format=ppm")
                .arg(format!("-page={number}"))
                .arg(format!("-size={}x{}", ours.width(), ours.height()))
                .arg("-aspect=no")
                .arg(djvu)
                .arg(&ppm)
                .status()
                .expect("запустить ddjvu");
            assert!(status.success(), "ddjvu не нарисовал {name} стр. {number}");
            let reference = read_ppm(&ppm);
            let (mean, far) = compare(&ours, &reference);
            let flag = if mean > 12.0 || far > 2.0 { "  <-- РАСХОЖДЕНИЕ" } else { "" };
            println!(
                "  стр. {number:>3}: {}×{} разница {mean:5.2}/канал, сильно разошлось {far:5.2}%{flag}",
                ours.width(),
                ours.height()
            );
            if flag.is_empty() {
                std::fs::remove_file(&ppm).ok();
            } else {
                ours.save(out.join(format!("{name}-{number}-pdfium.png"))).unwrap();
                DynamicImage::ImageRgb8(reference)
                    .save(out.join(format!("{name}-{number}-ddjvu.png")))
                    .unwrap();
                std::fs::remove_file(&ppm).ok();
                failures.push(format!("{name} стр. {number}: {mean:.1}/канал, {far:.1}%"));
            }
        }
    }

    println!("\n=== Итог: {} файлов, замечаний {}", files.len(), failures.len());
    for f in &failures {
        println!("  {f}");
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Штриховые листы корпуса, нарисованные PDFium в родном разрешении, обязаны
/// совпасть со своей маской пиксель в пиксель.
///
/// Маска уходит в PDF кодеком JBIG2 — словарём символов с уточнениями от
/// образца, а это самая хитрая часть формата. Кодек сверяет себя сам, но своим
/// же декодером; здесь её читает чужой. Сверка при 50 dpi в тесте выше такую
/// ошибку не поймала бы: одна неверная буква тонет в усреднении.
///
/// MARINPDF_DJVU_CORPUS=<каталог> MARINPDF_DJVU_OUT=<каталог> \
///   cargo test --test djvu_corpus -- --ignored --nocapture masks
#[test]
#[ignore = "нужен корпус djvu-rs"]
fn corpus_masks_come_back_pixel_for_pixel() {
    use marinpdf_lib::djvu_reader::SheetKind;
    let dir = PathBuf::from(std::env::var("MARINPDF_DJVU_CORPUS").expect("MARINPDF_DJVU_CORPUS"));
    let out = PathBuf::from(std::env::var("MARINPDF_DJVU_OUT").expect("MARINPDF_DJVU_OUT"));
    std::fs::create_dir_all(&out).unwrap();
    assert!(pdfium_engine::is_available(), "PDFium недоступен");

    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "djvu"))
        .collect();
    if let Ok(only) = std::env::var("MARINPDF_DJVU_ONLY") {
        files.retain(|p| p.file_name().unwrap().to_string_lossy().contains(&only));
    }
    files.sort();

    let (mut checked, mut failures) = (0usize, Vec::new());
    for djvu in &files {
        let name = djvu.file_stem().unwrap().to_string_lossy().into_owned();
        let pdf = out.join(format!("{name}-masks.pdf"));
        let outcome = convert_to::djvu_to_pdf(djvu, &pdf, &Default::default()).expect("книга собирается");
        for note in outcome.notes.iter().filter(|n| n.contains("JBIG2")) {
            failures.push(format!("{name}: {note}"));
        }
        let reader = DjvuReader::open(djvu).unwrap();
        let doc = pdfium_engine::open(&pdf, None).expect("PDFium открывает результат");
        for number in sample(reader.page_count()) {
            let sheet = reader.page(number - 1).unwrap();
            // Повёрнутый лист PDFium рисует уже развёрнутым, и с маской в
            // исходной ориентации его пришлось бы сверять через поворот.
            if sheet.kind() != SheetKind::Bilevel || sheet.rotation() != 0 {
                continue;
            }
            let Ok(Some(mask)) = sheet.mask() else { continue };
            let page = doc.pages().get((number - 1) as i32).expect("страница");
            let shown = info::render_page_image(&page, sheet.dpi()).expect("PDFium рисует").to_luma8();
            drop(page);
            if shown.dimensions() != (mask.width, mask.height) {
                failures.push(format!(
                    "{name} стр. {number}: {:?} вместо {}×{}",
                    shown.dimensions(),
                    mask.width,
                    mask.height
                ));
                continue;
            }
            let stride = mask.row_stride();
            let wrong = (0..mask.height)
                .flat_map(|y| (0..mask.width).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let ink = mask.data[y as usize * stride + x as usize / 8] >> (7 - x % 8) & 1 == 1;
                    ink != (shown.get_pixel(x, y).0[0] < 128)
                })
                .count();
            println!("{name} стр. {number}: {}×{}, расхождений {wrong}", mask.width, mask.height);
            checked += 1;
            if wrong > 0 {
                failures.push(format!("{name} стр. {number}: {wrong} пикселей мимо маски"));
            }
        }
        drop(doc);
        std::fs::remove_file(&pdf).ok();
    }

    println!("\n=== Сверено штриховых листов: {checked}, замечаний {}", failures.len());
    assert!(checked > 0, "в корпусе не нашлось штриховых листов");
    assert!(failures.is_empty(), "{failures:#?}");
}
