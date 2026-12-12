//! Проверки на живом железе.
//!
//! Все тесты здесь помечены `#[ignore]`: на машине сборки сканера может не
//! быть, и обычный прогон `cargo test` не должен от этого краснеть. Запуск —
//! явный:
//!
//! ```text
//! cargo test --test hardware -- --ignored --nocapture
//! ```
//!
//! Смысл файла не в утверждениях, а в **воспроизведении**. Падение драйвера —
//! это исключение уровня системы, а не паника: `catch_unwind` его не ловит, и
//! в приложении оно выглядит как молча закрывшееся окно. Здесь же процесс
//! короткий, вывод виден целиком, а код возврата называет причину.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use marinpdf_lib::scan::{self, ColourMode, PaperSource, ScanProgress, ScanRequest};

/// Печатает всё, что подсистемы рассказали о себе.
#[test]
#[ignore]
fn enumerate_every_backend() {
    let support = scan::support(0);
    println!("доступна хоть одна ветвь: {}", support.available);
    if let Some(note) = &support.note {
        println!("общее примечание: {note}");
    }
    for note in &support.backend_notes {
        println!(
            "[{}] доступна={} устройств={} {}",
            note.backend.label(),
            note.available,
            note.devices,
            note.note.as_deref().unwrap_or("")
        );
    }
    for device in &support.devices {
        println!(
            "устройство: id={} имя={} производитель={} ветвь={}",
            device.id,
            device.name,
            device.vendor,
            device.backend.label()
        );
    }
}

/// Спрашивает возможности у каждого найденного устройства.
#[test]
#[ignore]
fn ask_every_device_what_it_can_do() {
    for device in scan::support(0).devices {
        println!("--- {} ({}) ---", device.name, device.backend.label());
        match scan::capabilities(Some(&device.id), 0) {
            Ok(caps) => {
                println!("  разрешения: {:?}", caps.resolutions);
                println!("  диапазон:   {:?}", caps.resolution_range);
                println!("  цветность:  {:?}", caps.colour_modes);
                println!(
                    "  стекло={} податчик={} двусторонний={}",
                    caps.has_flatbed, caps.has_feeder, caps.has_duplex
                );
                for note in &caps.notes {
                    println!("  примечание: {note}");
                }
            }
            Err(error) => println!("  отказ: {error}"),
        }
    }
}

/// Полный проход сканирования со стекла на первом же устройстве ветви.
///
/// Разрешение намеренно низкое: цель — дойти до конца пути, а не получить
/// красивый лист.
fn scan_first(backend: scan::Backend) {
    let support = scan::support(0);
    let Some(device) = support
        .devices
        .into_iter()
        .find(|entry| entry.backend == backend)
    else {
        println!("устройств ветви {} нет — пропускаем", backend.label());
        return;
    };

    println!("сканируем на «{}» ({})", device.name, device.id);

    let request = ScanRequest {
        device_id: Some(device.id.clone()),
        dpi: 150,
        colour: ColourMode::Grayscale,
        source: PaperSource::Flatbed,
        pages: 1,
        folder: None,
        name_template: "Проверка_{время}".into(),
        native_ui: false,
    };

    let progress: scan::Progress = Arc::new(|update: ScanProgress| {
        println!(
            "  ход: лист {} готово {} {}% — {}",
            update.page, update.pages_done, update.percent, update.message
        );
    });

    match scan::scan(&request, 0, progress, Arc::new(AtomicBool::new(false))) {
        Ok(report) => {
            println!("готово. dpi={} отменено={}", report.dpi, report.cancelled);
            for note in &report.notes {
                println!("  примечание: {note}");
            }
            for file in &report.files {
                let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
                println!("  файл: {file} ({size} байт)");
            }
            assert!(
                !report.files.is_empty() || report.cancelled,
                "устройство не отдало ни одного листа"
            );
        }
        Err(error) => panic!("сканирование не удалось: {error}"),
    }
}

#[test]
#[ignore]
fn wia_scans_a_sheet() {
    scan_first(scan::Backend::Wia);
}

#[test]
#[ignore]
fn twain_scans_a_sheet() {
    scan_first(scan::Backend::Twain);
}

/// Прогоняет поиск границ на конкретном файле и показывает результат.
///
/// Путь задаётся переменной окружения — так проверяются настоящие снимки,
/// на которых автоматика ошиблась:
///
/// ```text
/// $env:MARINPDF_SAMPLE = "C:\путь\к\скану.png"
/// cargo test --test hardware -- --ignored --nocapture boundary_on_a_real_file
/// ```
///
/// Рядом с исходником появляется копия с обведённой рамкой: глазами видно
/// сразу, а по числам — не всегда.
#[test]
#[ignore]
fn boundary_on_a_real_file() {
    let Ok(path) = std::env::var("MARINPDF_SAMPLE") else {
        println!("не задана переменная MARINPDF_SAMPLE — пропускаем");
        return;
    };

    let image = image::open(&path).expect("открыть снимок");
    println!("снимок: {}×{}", image.width(), image.height());

    // Идём тем же путём, что и приложение: `analyse` сперва уменьшает снимок
    // один раз и только потом ищет границы. Вызывать `detect_boundaries` на
    // полноразмерном файле было бы и медленнее в полсотни раз, и неверно —
    // проверялось бы то, чего в работе не происходит.
    println!("{}", marinpdf_lib::scan::detect::explain_boundaries(&image));

    let started = std::time::Instant::now();
    // «Умный» режим, а не только математика: этот тест — единственное место,
    // где движки встречаются с настоящим снимком, и ради этого он и запускается
    // вручную. Модель не скачана — сеть просто не отзовётся, и останется тот же
    // результат, что был раньше.
    let analysis = marinpdf_lib::scan::session::analyse(
        std::path::Path::new(&path),
        900,
        marinpdf_lib::scan::detect::DetectMode::Auto,
    )
    .expect("разобрать снимок");
    println!("время: {} мс", started.elapsed().as_millis());
    let result = analysis.boundary;
    println!("найдено автоматически: {}", result.detected);
    println!("кто нашёл: {:?}, уверенность {:.2}", result.source, result.score);
    println!("доля кадра: {:.1}%", result.area_ratio * 100.0);
    if let Some(note) = &result.note {
        println!("примечание: {note}");
    }

    let quad = result.quad;
    println!(
        "углы: ЛВ({:.0},{:.0}) ПВ({:.0},{:.0}) ПН({:.0},{:.0}) ЛН({:.0},{:.0})",
        quad.top_left.x,
        quad.top_left.y,
        quad.top_right.x,
        quad.top_right.y,
        quad.bottom_right.x,
        quad.bottom_right.y,
        quad.bottom_left.x,
        quad.bottom_left.y
    );

    let thickness = (image.width().max(image.height()) / 200).max(3);
    let overlay = marinpdf_lib::scan::detect::draw_boundary(&image, quad, thickness);
    let out = std::path::Path::new(&path).with_extension("границы.png");
    overlay.save(&out).expect("сохранить копию с рамкой");
    println!("копия с рамкой: {}", out.display());
}

/// Считает проекции тёмного по строкам и столбцам — вручную, без ядра.
///
/// Нужен, когда рассуждение о поиске границ расходится с тем, что программа
/// делает на самом деле: здесь видно сырые числа, а не их толкование.
#[test]
#[ignore]
fn projection_of_a_real_file() {
    let Ok(path) = std::env::var("MARINPDF_SAMPLE") else {
        println!("не задана переменная MARINPDF_SAMPLE — пропускаем");
        return;
    };
    let level: u8 = std::env::var("MARINPDF_LEVEL")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(163);

    let image = image::open(&path).expect("открыть снимок");
    let gray = marinpdf_lib::scan::geometry::downscale_gray(&image.to_luma8(), 800);
    let (width, height) = (gray.width(), gray.height());
    println!("рабочая копия: {width}×{height}, порог {level}");

    let mut rows = vec![0u32; height as usize];
    let mut cols = vec![0u32; width as usize];
    let mut dark = 0u64;
    for (x, y, pixel) in gray.enumerate_pixels() {
        if pixel.0[0] < level {
            dark += 1;
            rows[y as usize] += 1;
            cols[x as usize] += 1;
        }
    }
    println!(
        "тёмных точек: {dark} из {} ({:.1}%)",
        width as u64 * height as u64,
        dark as f64 / (width as f64 * height as f64) * 100.0
    );

    for floor in [3u32, 5, 20, 50] {
        let first_row = rows.iter().position(|c| *c >= floor);
        let last_row = rows.iter().rposition(|c| *c >= floor);
        let first_col = cols.iter().position(|c| *c >= floor);
        let last_col = cols.iter().rposition(|c| *c >= floor);
        println!(
            "порог {floor:>2}: строки {first_row:?}..{last_row:?}, столбцы {first_col:?}..{last_col:?}"
        );
    }

    // Где именно тёмное встречается вне ожидаемой карточки.
    let noisy: Vec<(usize, u32)> = rows
        .iter()
        .enumerate()
        .filter(|(index, count)| *index > 450 && **count > 0)
        .map(|(index, count)| (index, *count))
        .take(12)
        .collect();
    println!("тёмное ниже строки 450: {noisy:?}");
}

/// Печатает всё, что драйверы рассказали о себе.
///
/// Запуск: `cargo test --test hardware -- --ignored --nocapture printers`
#[test]
#[ignore]
fn ask_every_printer_what_it_can_do() {
    let printers = marinpdf_lib::print::list_printers().expect("перечислить принтеры");
    println!("принтеров: {}", printers.len());

    for printer in printers {
        println!(
            "--- {}{} ---",
            printer.name,
            if printer.is_default { " (по умолчанию)" } else { "" }
        );
        match marinpdf_lib::print::capabilities_of(&printer.name) {
            Ok(caps) => {
                println!(
                    "  цветной={} двусторонний={} разбор пачки={} копий до {}",
                    caps.is_colour, caps.has_duplex, caps.has_collate, caps.max_copies
                );
                println!("  форматов: {}", caps.papers.len());
                for paper in caps.papers.iter().take(6) {
                    match paper.size_mm {
                        Some((w, h)) => println!(
                            "    [{}] {} — {:.0}×{:.0} мм",
                            paper.code, paper.name, w, h
                        ),
                        None => println!("    [{}] {}", paper.code, paper.name),
                    }
                }
                if caps.papers.len() > 6 {
                    println!("    …и ещё {}", caps.papers.len() - 6);
                }
                println!(
                    "  лотков: {:?}",
                    caps.bins.iter().map(|b| &b.name).collect::<Vec<_>>()
                );
                println!(
                    "  носителей: {:?}",
                    caps.media_types.iter().map(|m| &m.name).collect::<Vec<_>>()
                );
                println!("  разрешения: {:?}", caps.resolutions);
                for note in &caps.notes {
                    println!("  примечание: {note}");
                }
            }
            Err(error) => println!("  отказ: {error}"),
        }
    }
}
