//! Замер поиска по документу на реальном файле.
//!
//! Проверочный инструмент: сравнивает прежний путь (разбор текста всего
//! документа, затем поиск по страницам в интерфейсе) с новым (текст без
//! геометрии + рамки только у найденного) и меряет время повторного поиска —
//! по кэшу. Заодно сверяет число совпадений: новый путь обязан найти ровно
//! столько же, сколько даёт независимый подсчёт по тексту старого пути.
//!
//! Запуск:
//! `cargo test --manifest-path src-tauri\Cargo.toml --test search_probe -- --nocapture --ignored`
//!
//! Переменные окружения: `MARINPDF_SEARCH_PDF` — файл для замера,
//! `MARINPDF_SEARCH_QUERY` — слово для поиска (иначе берётся самое частое
//! слово книги).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use marinpdf_lib::ops::info;
use marinpdf_lib::ops::search;
use marinpdf_lib::ops::BoxRect;
use marinpdf_lib::pdfium_engine;

/// Доля тёмных пикселей в куске страницы: буквы — тёмные, бумага — светлая.
///
/// Если рамка уехала на соседнюю строку или за край листа, тёмного в ней
/// почти не будет: подсветка лежит на буквах, а не рядом с ними.
fn ink_ratio(path: &Path, page: u32, rect: &search::SearchRect) -> Option<f32> {
    let region = BoxRect {
        x: rect.left,
        y: rect.top,
        width: rect.width,
        height: rect.height,
    };
    let (image, _dpi) = info::render_page_region(path, None, page, region, Some(150)).ok()?;
    let rgb = image.to_rgb8();
    let (mut dark, mut total) = (0usize, 0usize);
    for pixel in rgb.pixels() {
        total += 1;
        let [r, g, b] = pixel.0;
        let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        if luma < 140.0 {
            dark += 1;
        }
    }
    (total > 0).then(|| dark as f32 / total as f32)
}

/// Слова с «ё» и переносы — по ним проверяют новые правила поиска.
///
/// Перенос движок отдаёт знаком U+0002 вместо дефиса: на стыке строк стоит
/// именно он. Склеенное слово печатается слитно — так его и ищет человек.
fn samples(text: &str) -> (Vec<String>, Vec<String>) {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut with_yo: Vec<String> = Vec::new();
    let mut hyphens: Vec<String> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let clean = token.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\u{2}');
        if clean.chars().count() > 3 && with_yo.len() < 8 && clean.contains('ё') {
            with_yo.push(clean.to_string());
        }
        // Слово кончилось строкой: продолжение — в следующем слове.
        let head = clean.trim_end_matches(|c: char| c == '\u{2}' || c == '-');
        if head.chars().count() > 3 && head.len() < clean.len() {
            if let Some(next) = tokens.get(index + 1) {
                let next = next.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
                if next.chars().count() > 2 && hyphens.len() < 8 {
                    hyphens.push(format!("{head}{next}"));
                }
            }
        }
    }
    (with_yo, hyphens)
}

/// Файл для замера. Путь можно задать переменной окружения.
fn sample() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_SEARCH_PDF") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let candidate = PathBuf::from("..")
        .join("testdata")
        .join("djvu-corpus-pdf")
        .join("cyrillic_simonovich_co2.pdf");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Слово для поиска: из окружения, иначе — самое частое в книге.
fn choose_query(pages: &[&str]) -> Option<String> {
    if let Ok(query) = std::env::var("MARINPDF_SEARCH_QUERY") {
        let query = query.trim().to_lowercase();
        if !query.is_empty() {
            return Some(query);
        }
    }
    let mut count: HashMap<String, usize> = HashMap::new();
    for page in pages {
        for word in page.split_whitespace() {
            let word: String = word
                .chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase();
            if word.chars().count() >= 3 {
                *count.entry(word).or_default() += 1;
            }
        }
    }
    count
        .into_iter()
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.len().cmp(&a.0.len())))
        .map(|(word, _)| word)
}

#[test]
#[ignore = "нужен файл с текстом; запускается вручную"]
fn search_speed() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_SEARCH_PDF");
        return;
    };
    println!("Файл: {}", path.display());

    // Прежний путь: текст всего документа — так делал интерфейс.
    let started = Instant::now();
    let text = info::extract_text(&path, None, None).unwrap_or_default();
    let old = started.elapsed();
    let pages: Vec<&str> = text.split('\u{000C}').collect();
    let with_text = pages.iter().filter(|page| !page.trim().is_empty()).count();
    println!(
        "Прежний путь: {} страниц, из них с текстом {with_text}, знаков {}, {old:?}",
        pages.len(),
        text.chars().count(),
    );

    let Some(query) = choose_query(&pages) else {
        println!("В документе нет слов для поиска");
        return;
    };
    println!("Запрос: «{query}»");

    let (with_yo, hyphens) = samples(&text);
    if !with_yo.is_empty() {
        // В управляющих знаках виден перенос: `\u{2}` — метка разорванного слова.
        println!("Слова с «ё»: {with_yo:?}");
    }
    if !hyphens.is_empty() {
        println!("Обрывы на переносе: {hyphens:?}");
    }

    // Поиск по страницам — как в прежнем интерфейсе.
    let needle = query.to_lowercase();
    let started = Instant::now();
    let old_pages = pages
        .iter()
        .filter(|page| page.to_lowercase().contains(&needle))
        .count();
    let old_scan = started.elapsed();
    println!("Прежний путь: страниц с совпадением {old_pages}, поиск {old_scan:?}");

    // Независимый подсчёт совпадений по тексту прежнего пути.
    let folded = search::fold(&query);
    let expected: usize = pages
        .iter()
        .map(|page| search::find_matches(&search::fold(page), &folded).len())
        .sum();

    // Новый путь: первый поиск читает документ, второй идёт по кэшу.
    let started = Instant::now();
    let first = search::search_path(&path, None, &query).expect("поиск");
    let cold = started.elapsed();
    let started = Instant::now();
    let second = search::search_path(&path, None, &query).expect("поиск");
    let warm = started.elapsed();
    println!(
        "Новый путь: {} совпадений на {} страницах, холодный {cold:?}, тёплый {warm:?}",
        first.total,
        first.pages.len(),
    );
    println!(
        "Итого прежний путь {old:?} + поиск {old_scan:?} = {:?}, новый путь {cold:?} (повтор {warm:?})",
        old + old_scan
    );

    if let Some(hit) = first.hits.first() {
        let rect = hit.rects.first();
        println!(
            "Первое совпадение: страница {}, рамок {}, первая {}×{} в точке ({}, {})",
            hit.page,
            hit.rects.len(),
            rect.map(|r| r.width).unwrap_or(0.0),
            rect.map(|r| r.height).unwrap_or(0.0),
            rect.map(|r| r.left).unwrap_or(0.0),
            rect.map(|r| r.top).unwrap_or(0.0),
        );
        // Подсветка должна лежать на буквах: в куске страницы под рамкой
        // должно быть тёмное — это напечатанный текст.
        if let Some(rect) = rect {
            match ink_ratio(&path, hit.page, rect) {
                Some(ratio) => println!("Тёмного под рамкой: {:.1}%", ratio * 100.0),
                None => println!("Тёмного под рамкой: не измерилось"),
            }
        }
    }

    assert_eq!(first.total, second.total, "результат должен совпадать");
    assert_eq!(
        first.total, expected,
        "новый путь должен найти столько же совпадений, сколько их в тексте прежнего пути"
    );
    if expected == 0 {
        // Скан без распознанного текста: искать нечего, и это не ошибка.
        println!("В документе нет текстового слоя — совпадений нет ни у одного пути");
        return;
    }
    assert!(first.total > 0, "в документе должно быть хоть одно совпадение");
}

/// Поиск в открытом документе — как в приложении.
///
/// Просмотрщик держит документ открытым, и любой другой поток, который
/// попытается открыть его же, упрётся в замок движка: PDFium однопоточен, и
/// документ держит его на весь срок жизни. Прежний поиск открывал документ
/// заново — и ждал, пока просмотрщик отпустит файл. Новый поиск идёт по
/// открытому документу и ждать не должен.
#[test]
#[ignore = "нужен файл с текстом; запускается вручную"]
fn поиск_в_открытом_документе() {
    let Some(path) = sample() else {
        println!("Файл не найден — задайте MARINPDF_SEARCH_PDF");
        return;
    };
    let query = std::env::var("MARINPDF_SEARCH_QUERY")
        .ok()
        .map(|value| value.trim().to_lowercase())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "the".to_string());
    println!("Файл: {}", path.display());
    println!("Запрос: «{query}»");

    // Новый путь: документ уже открыт — так работает поиск в приложении.
    {
        let doc = pdfium_engine::open(&path, None).expect("открыть документ");
        let started = Instant::now();
        let first =
            search::search_document(&doc, &path, None, &query, search::HIT_LIMIT).expect("поиск");
        let cold = started.elapsed();
        let started = Instant::now();
        let second =
            search::search_document(&doc, &path, None, &query, search::HIT_LIMIT).expect("поиск");
        let warm = started.elapsed();
        println!(
            "Новый путь на открытом документе: совпадений {}, холодный {cold:?}, тёплый {warm:?}",
            first.total
        );
        assert_eq!(first.total, second.total, "результат должен совпадать");
    }

    // Прежний путь: документ заново открывают, а он занят просмотрщиком.
    let viewer = std::thread::spawn({
        let path = path.clone();
        move || {
            let _doc = pdfium_engine::open(&path, None).expect("открыть документ");
            // Просмотрщик держит документ, пока очередь пуста.
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let started = Instant::now();
    let text = info::extract_text(&path, None, None).unwrap_or_default();
    let old = started.elapsed();
    viewer.join().ok();
    println!(
        "Прежний путь, пока документ открыт просмотрщиком: {old:?} (знаков {})",
        text.chars().count()
    );
}
