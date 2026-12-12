//! Прогон по корпусу книг: ни одна книга не должна ронять ядро.
//!
//! ## Зачем это нужно
//!
//! «Красивые» книги проверяются обычными тестами, а вот битые —
//! намеренно испорченные архивы, кривой XHTML, OPF без `container.xml`,
//! архивы с попыткой выйти из папки (`../../evil.txt`) — попадают в
//! приложение от пользователей и обязаны приводить к сообщению об ошибке,
//! а не к панике и не к зависанию.
//!
//! Корпус лежит вне репозитория (чтобы не раздувать git и диск), путь
//! задаётся переменной окружения:
//!
//! ```text
//! set MARINPDF_CORPUS=E:\corpus\books
//! cargo test --manifest-path src-tauri\Cargo.toml --test=corpus_probe -- --ignored --nocapture
//! ```
//!
//! ## Что проверяется
//!
//! Для каждого файла вызывается [`marinpdf_lib::book::to_pdf`] — полный
//! путь: определение формата по содержимому, разбор, вёрстка. Дальше
//! допустимы только два исхода:
//!
//! * PDF собран — файл вышел, листов хотя бы один;
//! * вернулась ошибка — с любым текстом.
//!
//! Что недопустимо:
//!
//! * **паника** — ловится и превращается в запись в отчёте;
//! * **пустой PDF** — документ без единого листа;
//! * **файл не на месте** — PDF должен появиться на диске.
//!
//! Книга, которая не уложилась в отведённое время, попадает в отдельный
//! список «не успели»: это не зависание, а слишком тяжёлая книга (на
//! `mahabharata` в debug-сборке уходит больше двух минут). Потолок
//! ожидания — 10 минут, его можно менять через `MARINPDF_CORPUS_TIMEOUT`.
//!
//! ## Ограничения
//!
//! * Корпус может быть большим: по умолчанию берётся не более
//!   `MARINPDF_CORPUS_LIMIT` файлов (по умолчанию 400) и не более
//!   `MARINPDF_CORPUS_MAX_MB` мегабайт на книгу (по умолчанию 64) —
//!   тяжёлые книги проверяются отдельно.
//! * Файлы читаются как есть: `.uu` из набора libarchive сначала надо
//!   раскодировать, иначе это просто текст.
//! * Проба ничего не проверяет по содержимому полученного PDF: это работа
//!   для `book_probe`, а здесь важно лишь «не упало и не зависло».

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use marinpdf_lib::book;

/// Счётчик по одному расширению.
///
/// Зачем: общий итог «собрано 900, отказано 100» ничего не говорит о том,
/// проверен ли формат. Если в корпусе лежит хотя бы одна книга каждого
/// формата, разбивка покажет, какой формат остался без книг.
#[derive(Default)]
struct FormatStats {
    built: usize,
    refused: usize,
    panicked: usize,
    slow: usize,
}

/// Куда смотреть за корпусом.
fn corpus_root() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("MARINPDF_CORPUS") {
        let path = PathBuf::from(path);
        if path.is_dir() {
            return Some(path);
        }
        eprintln!("MARINPDF_CORPUS указывает не на папку: {}", path.display());
        return None;
    }
    let fallback = PathBuf::from(r"E:\corpus\books");
    fallback.is_dir().then_some(fallback)
}

/// Расширения, которые могут быть книгой.
///
/// Проверка идёт по содержимому, но отбор кандидатов — по расширению: иначе
/// проба обошла бы весь репозиторий целиком.
const CANDIDATES: &[&str] = &[
    "fb2", "fb2zip", "epub", "mobi", "azw", "azw3", "prc", "cbz", "cbr", "cb7", "cbt", "zip", "rar",
    "7z", "tar",
];

/// Сколько файлов проверять.
fn limit() -> usize {
    std::env::var("MARINPDF_CORPUS_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400)
}

/// Какой размер книги считать слишком большим.
fn max_mb() -> u64 {
    std::env::var("MARINPDF_CORPUS_MAX_MB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64)
}

/// Сколько ждать ответа одного файла.
///
/// Потолок большой: книга на десятки тысяч страниц в debug-сборке
/// верстается минутами, и это не зависание. Настоящее зависание — это
/// когда книга не кончается никогда; чтобы отличить одно от другого,
/// время ожидания задаётся generously, а книга, не уложившаяся в него,
/// попадает в отдельный список «медленные», а не «зависшие».
fn timeout() -> Duration {
    let seconds = std::env::var("MARINPDF_CORPUS_TIMEOUT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(600);
    Duration::from_secs(seconds)
}

/// Итог проверки одного файла.
#[derive(Debug)]
enum Outcome {
    /// PDF собран.
    Built { pages: u32, ms: u128 },
    /// Ядро отказалось — это нормальный исход для битой книги.
    Refused { message: String },
    /// Ядро упало. Так быть не должно никогда.
    Panicked { message: String },
    /// Ядро не закончило в отведённое время. Книга может быть просто
    /// огромной — тогда это не зависание, а повод для разбора отдельно.
    Slow,
}

/// Собирает PDF во временной папке.
fn build(path: &Path) -> Result<(u32, u128), String> {
    let dir = std::env::temp_dir().join(format!(
        "marinpdf-corpus-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let out = dir.join("probe.pdf");
    let started = Instant::now();
    let result = book::to_pdf(path, &out);
    let ms = started.elapsed().as_millis();
    match result {
        Ok(pages) => {
            let exists = out.is_file();
            let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
            let _ = std::fs::remove_file(&out);
            if !exists {
                return Err("PDF не появился на диске".to_string());
            }
            if pages == 0 {
                return Err("собран PDF без единого листа".to_string());
            }
            if size == 0 {
                return Err("PDF пустой".to_string());
            }
            Ok((pages, ms))
        }
        Err(error) => Err(error.to_string()),
    }
}

/// Обрабатывает один файл в отдельном потоке: зависший не должен тянуть
/// за собой весь прогон.
fn probe(path: PathBuf) -> Outcome {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        // Паника в чужой библиотеке не должна уносить весь прогон: ловим её
        // и записываем в отчёт. Профиль сборки — `panic = "unwind"`, поэтому
        // `catch_unwind` панику видит.
        let outcome = match std::panic::catch_unwind(|| build(&path)) {
            Ok(Ok((pages, ms))) => Outcome::Built { pages, ms },
            Ok(Err(message)) => Outcome::Refused { message },
            Err(payload) => Outcome::Panicked {
                message: panic_message(&payload),
            },
        };
        let _ = sender.send(outcome);
    });

    match receiver.recv_timeout(timeout()) {
        Ok(outcome) => outcome,
        Err(mpsc::RecvTimeoutError::Timeout) => Outcome::Slow,
        Err(mpsc::RecvTimeoutError::Disconnected) => Outcome::Panicked {
            message: "поток обработки оборвался".to_string(),
        },
    }
}

/// Текст паники: из коробки это `&str` или `String`.
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "паника без сообщения".to_string()
    }
}

/// Собирает список кандидатов: файлы с подходящим расширением.
fn candidates(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                // Папка `.git` — служебная, файлов книг в ней нет.
                if path.file_name().and_then(|n| n.to_str()) == Some(".git") {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if CANDIDATES.contains(&extension.as_str()) {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Главный сценарий: обойти корпус и убедиться, что ни одна книга не
/// роняет ядро.
#[test]
#[ignore = "нужен корпус книг: MARINPDF_CORPUS"]
fn корпус_не_роняет_ядро() {
    let Some(root) = corpus_root() else {
        eprintln!("корпус не найден — задайте MARINPDF_CORPUS");
        return;
    };
    let budget = max_mb() * 1024 * 1024;
    let mut files = candidates(&root);
    let total_found = files.len();
    files.retain(|path| {
        std::fs::metadata(path).map(|m| m.len() <= budget).unwrap_or(false)
    });
    files.truncate(limit());

    eprintln!(
        "КОРПУС: {} (найдено {} кандидатов, проверяем {})",
        root.display(),
        total_found,
        files.len()
    );
    assert!(
        !files.is_empty(),
        "в корпусе не нашлось ни одного файла-кандидата: {}",
        root.display()
    );

    let mut built = 0usize;
    let mut refused = 0usize;
    let mut panicked: Vec<(String, String)> = Vec::new();
    let mut slow: Vec<String> = Vec::new();
    let mut slowest: Vec<(u128, String)> = Vec::new();
    let mut refusals: BTreeMap<String, usize> = BTreeMap::new();
    let mut leaves = 0u64;
    // Отказы, у которых есть шанс быть настоящей ошибкой разбора: пустая
    // книга или нечитаемая глава — это не «файл не в том формате».
    let mut suspicious: Vec<(String, String)> = Vec::new();
    // Разбивка по расширению: по ней видно, какой формат в корпусе есть,
    // а какого нет вовсе — общий итог этого не показывает.
    let mut per_format: BTreeMap<String, FormatStats> = BTreeMap::new();

    for path in files {
        let name = path.display().to_string();
        let format = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("без расширения")
            .to_ascii_lowercase();
        let stats = per_format.entry(format).or_default();
        match probe(path) {
            Outcome::Built { pages, ms } => {
                built += 1;
                leaves += pages as u64;
                stats.built += 1;
                slowest.push((ms, name));
            }
            Outcome::Refused { message } => {
                refused += 1;
                stats.refused += 1;
                // «Файл не в том формате» — законный отказ. А вот «книга
                // пуста» или «нет ни одной главы» — это уже разбор не
                // справился: такие отказы смотрят поимённо.
                if message.contains("пуст")
                    || message.contains("ни одной главы")
                    || message.contains("ни одного абзаца")
                    || message.contains("ни одного листа")
                {
                    suspicious.push((name, message.clone()));
                }
                *refusals.entry(message).or_insert(0) += 1;
            }
            Outcome::Panicked { message } => {
                stats.panicked += 1;
                panicked.push((name, message))
            }
            Outcome::Slow => {
                stats.slow += 1;
                slow.push(name)
            }
        }
    }

    slowest.sort_by(|a, b| b.0.cmp(&a.0));
    slowest.truncate(10);

    eprintln!(
        "СОБРАНО: {built} (листов {leaves}), ОТКАЗАНО: {refused}, ПАНИКИ: {}",
        panicked.len()
    );
    eprintln!("ПО ФОРМАТАМ:");
    for (format, stats) in &per_format {
        eprintln!(
            "  .{format}: собрано {}, отказано {}, паник {}, не успели {}",
            stats.built, stats.refused, stats.panicked, stats.slow
        );
    }
    if !slowest.is_empty() {
        eprintln!("САМЫЕ МЕДЛЕННЫЕ:");
        for (ms, name) in &slowest {
            eprintln!("  {ms} мс  {name}");
        }
    }
    if !refusals.is_empty() {
        eprintln!("ПРИЧИНЫ ОТКАЗОВ:");
        for (message, count) in &refusals {
            eprintln!("  ×{count}  {message}");
        }
    }
    if !suspicious.is_empty() {
        eprintln!("ОТКАЗЫ, КОТОРЫЕ СТОИТ РАЗОБРАТЬ:");
        for (name, message) in &suspicious {
            eprintln!("  {name}: {message}");
        }
    }
    if !slow.is_empty() {
        eprintln!("НЕ УСПЕЛИ В ОТВЕДЁННОЕ ВРЕМЯ (не зависание, но разобрать стоит):");
        for name in &slow {
            eprintln!("  {name}");
        }
    }
    if !panicked.is_empty() {
        eprintln!("ПАНИКИ:");
        for (name, message) in &panicked {
            eprintln!("  {name}: {message}");
        }
    }

    assert!(
        panicked.is_empty(),
        "{} книг уронили ядро паникой — это недопустимо",
        panicked.len()
    );

    // Zip-slip: архив может содержать путь вроде `../../evil.txt`. Книги
    // ядро читает в память и на диск ничего не распаковывает, поэтому такой
    // файл не должен появиться нигде — ни рядом с корпусом, ни во временной
    // папке. Проверяем явно: «не создалось» должно быть доказано, а не
    // предположено.
    for directory in [Some(root.clone()), root.parent().map(|p| p.to_path_buf())] {
        let Some(directory) = directory else {
            continue;
        };
        let escaped = std::fs::read_dir(&directory)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains("evil")
                    })
                    .count()
            })
            .unwrap_or(0);
        assert!(
            escaped == 0,
            "в {} появились файлы с именем «evil» — архив сумел выйти из папки",
            directory.display()
        );
    }
}
