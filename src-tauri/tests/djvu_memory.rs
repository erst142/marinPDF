//! Память при сборке PDF из DjVu: книга не должна оседать в куче.
//!
//! Отдельный исполняемый файл тестов — ради своего распределителя памяти: он
//! считает живые байты кучи и их пик. Тест в файле один, и это не случайно:
//! соседние тесты шли бы параллельно и путали бы счёт.
//!
//! Отображённый в память файл кучей не является и сюда не попадает — ровно
//! так и задумано: его страницы система подкачивает и отпускает сама.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use marinpdf_lib::ops::convert_to;

mod djvu_fixture;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grew(by: usize) {
    let now = LIVE.fetch_add(by, Ordering::Relaxed) + by;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            grew(layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            grew(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            if new_size >= layout.size() {
                grew(new_size - layout.size());
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Пик кучи сверх того, что было занято до вызова.
fn peak_during(work: impl FnOnce()) -> usize {
    let base = LIVE.load(Ordering::Relaxed);
    PEAK.store(base, Ordering::Relaxed);
    work();
    PEAK.load(Ordering::Relaxed).saturating_sub(base)
}

/// Книга из `pairs` пар листов: штриховой с текстовым слоем и цветной.
fn write_book(path: &Path, pairs: usize) {
    use djvu_fixture::{bilevel_page, book, colour_page, ink};
    let text = bilevel_page(
        2480,
        3508,
        300,
        &[&[ink("Страница", 200, 300, 500, 60), ink("книги", 800, 300, 300, 60)]],
        true,
    );
    let colour = colour_page(1240, 1754, 150);
    let pages: Vec<Vec<u8>> = (0..pairs).flat_map(|_| [text.clone(), colour.clone()]).collect();
    std::fs::write(path, book(&pages, &[], None)).expect("записать DjVu");
}

#[test]
fn a_long_djvu_book_costs_as_much_memory_as_two_pages() {
    let dir = std::env::temp_dir()
        .join("marinpdf-tests")
        .join(format!("djvu-memory-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let short = dir.join("short.djvu");
    let long = dir.join("long.djvu");
    write_book(&short, 1);
    write_book(&long, 15);

    let convert = |input: &Path, threads: usize| {
        let output = input.with_extension("pdf");
        let options = convert_to::DjvuToPdfOptions { threads, ..Default::default() };
        convert_to::djvu_to_pdf(input, &output, &options).expect("сборка PDF");
        let _ = std::fs::remove_file(output);
    };

    // Первый прогон — разогрев: ленивые статики и шрифт из системы
    // поднимаются один раз и остаются, их не следует записывать на счёт книги.
    // По листу подряд — так видно, что держит в памяти один лист.
    convert(&short, 1);
    let two_pages = peak_during(|| convert(&short, 1));
    let thirty_pages = peak_during(|| convert(&long, 1));

    // В несколько потоков в памяти не лист, а окно листов (потоков плюс два),
    // и пик выше. Проверяется другое: окно не растёт вместе с книгой — книга
    // вдвое длиннее обходится тем же. Запас шире, чем у подряд: какие листы
    // окажутся в окне одновременно, решает планировщик.
    let longer = dir.join("longer.djvu");
    write_book(&longer, 30);
    convert(&long, 4);
    let thirty_parallel = peak_during(|| convert(&long, 4));
    let sixty_parallel = peak_during(|| convert(&longer, 4));
    let _ = std::fs::remove_dir_all(&dir);

    let mb = |bytes: usize| bytes as f64 / 1_048_576.0;
    eprintln!(
        "пик кучи: две страницы {:.1} МБ, тридцать страниц {:.1} МБ",
        mb(two_pages),
        mb(thirty_pages)
    );

    // Проверка чувствительна: у одной пары листов пик в мегабайты, так что
    // утечка хотя бы маски на лист (1 МБ) дала бы здесь десятки мегабайт.
    assert!(two_pages > 4 * 1_048_576, "слишком лёгкая страница для проверки: {:.1} МБ", mb(two_pages));
    // На всю книгу копятся только номера объектов и смещения — байты на
    // страницу. Запас в мегабайт — на них и на разброс распределителя.
    assert!(
        thirty_pages < two_pages + 1_048_576,
        "книга оседает в памяти: {:.1} МБ на 30 страниц против {:.1} МБ на две",
        mb(thirty_pages),
        mb(two_pages)
    );
    eprintln!(
        "в четыре потока: тридцать страниц {:.1} МБ, шестьдесят {:.1} МБ",
        mb(thirty_parallel),
        mb(sixty_parallel)
    );
    assert!(
        sixty_parallel < thirty_parallel + thirty_parallel / 4 + 2 * 1_048_576,
        "окно параллельной сборки растёт с книгой: {:.1} МБ на 60 страниц против {:.1} МБ на 30",
        mb(sixty_parallel),
        mb(thirty_parallel)
    );
}
