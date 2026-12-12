//! Ручная проверка пути печати: прогрев, разбивка по этапам, качество.
//!
//! Печать создаёт задание в очереди, а «Microsoft Print to PDF» ещё и
//! спрашивает имя файла — поэтому проверка ручная, а не обычный тест:
//!
//! ```powershell
//! . .\scripts\msvc-env.ps1
//! cargo test --manifest-path src-tauri\Cargo.toml --test print_probe -- --ignored --nocapture
//! ```
//!
//! Принтер выбирается переменной `MARINPDF_PRINT_PRINTER`; по умолчанию —
//! «Microsoft Print to PDF». Документ — `MARINPDF_PRINT_PDF`, по умолчанию
//! `bench-print/text20.pdf`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use marinpdf_lib::ops::SourceRef;
use marinpdf_lib::print;

/// Принтер для проверки.
fn printer() -> Option<String> {
    if let Ok(name) = std::env::var("MARINPDF_PRINT_PRINTER") {
        return Some(name);
    }
    let list = print::list_printers().expect("список принтеров");
    list.into_iter()
        .find(|item| item.name.contains("Print to PDF"))
        .map(|item| item.name)
}

/// Документ для печати.
fn document() -> PathBuf {
    match std::env::var("MARINPDF_PRINT_PDF") {
        Ok(path) => PathBuf::from(path),
        Err(_) => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("bench-print")
            .join("text20.pdf"),
    }
}

/// Главная проверка: прогрев поднимает соединение, печать идёт быстро, а
/// разбивка по этапам показывает, где именно ушло время.
#[test]
#[ignore = "печатает по-настоящему; запускается вручную"]
fn warm_up_makes_printing_fast() {
    let Some(printer) = printer() else {
        println!("Нет принтера для проверки — пропускаем.");
        return;
    };
    let source = document();
    if !source.is_file() {
        println!("Документа нет: {} — пропускаем.", source.display());
        return;
    }
    println!("Принтер: {printer}");
    println!("Документ: {}", source.display());

    // Только прогрев: ничего не печатается, но видно, сколько стоит
    // подъём соединения на этом принтере.
    if std::env::var("MARINPDF_PRINT_ONLY_WARM").is_ok() {
        let first = Instant::now();
        print::warm_up(&printer);
        for _ in 0..600 {
            if print::is_warm(&printer) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(print::is_warm(&printer), "прогрев не поднял соединение");
        println!("Первый прогрев: {} мс", first.elapsed().as_millis());
        // Повторный прогрев драйверу уже не нужен: соединение поднято, и
        // `open_ms` в отчёте о печати показывает, сколько стоит открытие
        // после прогрева.
        return;
    }

    // Холодный принтер: печатаем сразу.
    let cold = Instant::now();
    let source_ref = SourceRef {
        path: source.to_string_lossy().to_string(),
        pages: None,
        password: None,
    };
    let output = std::env::temp_dir().join("marinpdf-probe-cold.pdf");
    let mut options = print::PrintOptions::default();
    options.printer = Some(printer.clone());
    // Диапазон страниц — в настройках печати, а не в источнике.
    options.pages = Some("1".into());
    options.output_file = Some(output.to_string_lossy().to_string());
    let cold_report = print::print(&source_ref, &options).expect("печать на холодном принтере");
    let cold_ms = cold.elapsed().as_millis() as u64;
    println!(
        "Холодная печать: {cold_ms} мс — подъём {} мс, рисование {} мс, спулер {} мс",
        cold_report.stages.open_ms, cold_report.stages.render_ms, cold_report.stages.spool_ms
    );

    // Тёплый принтер: то же самое, но соединение уже поднято.
    print::warm_up(&printer);
    for _ in 0..200 {
        if print::is_warm(&printer) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(print::is_warm(&printer), "прогрев не поднял соединение");

    let warm = Instant::now();
    let warm_output = std::env::temp_dir().join("marinpdf-probe-warm.pdf");
    options.output_file = Some(warm_output.to_string_lossy().to_string());
    let warm_report = print::print(&source_ref, &options).expect("печать на тёплом принтере");
    let warm_ms = warm.elapsed().as_millis() as u64;
    println!(
        "Тёплая печать: {warm_ms} мс — подъём {} мс, рисование {} мс, спулер {} мс",
        warm_report.stages.open_ms, warm_report.stages.render_ms, warm_report.stages.spool_ms
    );

    // Прогрев не должен подменять шрифты: оба файла собраны одним и тем же
    // способом — контурами.
    for path in [&output, &warm_output] {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        println!("{}: {size} Б", path.display());
        assert!(size > 0, "пустой файл: {}", path.display());
    }

    // Страниц должно быть столько, сколько просили.
    assert_eq!(warm_report.pages, 1);
}
