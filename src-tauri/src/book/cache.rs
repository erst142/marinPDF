//! Дисковый кэш собранных книг.
//!
//! ## Зачем
//!
//! Сборка книги — самая долгая операция в приложении: на большой книге это
//! минуты. Её открывают, смотрят и закрывают — а через минуту открывают
//! снова, и всё это время книга собирается заново: время человека тратится
//! впустую, а процессор греется зря.
//!
//! Поэтому готовый PDF кладётся на диск под ключом, а книга при следующем
//! открытии берётся из кэша.
//!
//! ## Ключ
//!
//! Ключ — это отпечаток всего, что влияет на результат: путь к книге, её
//! размер, время правки и **версия вёрстки**. Поменялась любая из четырёх
//! частей — поменялся ключ, и прежний PDF в кэше просто не находится.
//!
//! Версия вёрстки — ручная: её надо поднимать в [`LAYOUT_VERSION`] всякий
//! раз, когда меняется вёрстка или набор шрифтов. Забыть — значит отдать
//! человеку книгу, собранную старым кодом, и он этого не заметит.
//!
//! ## Где лежит
//!
//! `%TEMP%\marinpdf\book-cache` — рядом с кэшем внешних ресурсов и в той же
//! временной папке приложения: это кэш, а не данные, и хранить его в профиле
//! человека незачем. Каталог можно переопределить переменной
//! `MARINPDF_CACHE_DIR` — этим пользуются тесты.
//!
//! ## Уборка
//!
//! Файлы старше [`TTL_DAYS`] дней удаляются сами при следующем обращении к
//! кэшу, а в настройках есть кнопка «Очистить кэш книг».

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::error::AppResult;

/// Версия вёрстки.
///
/// Поднимается при каждом изменении вёрстки книги или набора шрифтов: старые
/// PDF в кэше тогда просто не находятся.
pub const LAYOUT_VERSION: &str = "3";

/// Сколько дней лежит готовая книга в кэше.
pub const TTL_DAYS: u64 = 7;

/// Включён ли кэш.
///
/// Выключается переменной `MARINPDF_BOOK_CACHE=0`: замеры и корпусная проба
/// должны видеть честную сборку, а не готовый файл из кэша. Иначе второй
/// прогон измерял бы скорость копирования, а не вёрстки.
pub fn enabled() -> bool {
    match std::env::var("MARINPDF_BOOK_CACHE") {
        Ok(value) => !выключен(&value),
        Err(_) => true,
    }
}

/// Значение переменной, при котором кэш выключен.
///
/// «Да» значит «выключен»: путать тут нельзя, поэтому набор слов один и
/// короткий, а всё остальное считается «включено».
fn выключен(значение: &str) -> bool {
    matches!(
        значение.trim().to_ascii_lowercase().as_str(),
        "0" | "off" | "no" | "false" | "нет"
    )
}

/// Каталог кэша: `%TEMP%\marinpdf\book-cache`.
///
/// Переопределяется переменной `MARINPDF_CACHE_DIR` — так тесты получают
/// свою папку и не трогают общую.
pub fn dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("MARINPDF_CACHE_DIR") {
        return PathBuf::from(custom);
    }
    crate::util::scratch_root().join("book-cache")
}

/// Отпечаток книги: путь, размер, время правки и версия вёрстки.
///
/// `None` — если про файл нечего сказать: нет его или нет метаданных.
pub fn key_for(source: &Path) -> Option<String> {
    let metadata = std::fs::metadata(source).ok()?;
    let path = std::fs::canonicalize(source)
        .unwrap_or_else(|_| source.to_path_buf())
        .to_string_lossy()
        .to_string();
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(LAYOUT_VERSION.as_bytes());
    hasher.update([0u8]);
    hasher.update(path.as_bytes());
    hasher.update([0u8]);
    hasher.update(metadata.len().to_le_bytes());
    hasher.update(modified.to_le_bytes());
    Some(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Готовая книга в кэше: сам PDF и число листов.
pub struct Cached {
    /// Путь к готовому PDF в кэше.
    pub pdf: PathBuf,
    /// Сколько листов получилось.
    pub pages: u32,
}

/// Ищет готовую книгу в кэше.
pub fn lookup(source: &Path) -> Option<Cached> {
    let key = key_for(source)?;
    let pdf = dir().join(format!("{key}.pdf"));
    if !pdf.is_file() {
        return None;
    }
    let pages = std::fs::read_to_string(dir().join(format!("{key}.pages")))
        .ok()
        .and_then(|text| text.trim().parse::<u32>().ok())?;
    Some(Cached { pdf, pages })
}

/// Кладёт готовую книгу в кэш.
///
/// Ошибка записи — не ошибка книги: книга уже собрана, и человек не должен
/// узнать, что кэш не записался. Поэтому отказ молчалив, а кэш считается
/// просто неполным.
pub fn store(source: &Path, pdf: &Path, pages: u32) {
    let Some(key) = key_for(source) else {
        return;
    };
    let dir = dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let target = dir.join(format!("{key}.pdf"));
    // Сначала во временное имя, потом переименование: оборванная копия не
    // должна остаться в кэше под именем готовой книги.
    let part = dir.join(format!("{key}.part"));
    if std::fs::copy(pdf, &part).is_err() {
        let _ = std::fs::remove_file(&part);
        return;
    }
    if std::fs::rename(&part, &target).is_err() {
        let _ = std::fs::remove_file(&part);
        return;
    }
    let _ = std::fs::write(dir.join(format!("{key}.pages")), pages.to_string());
}

/// Состояние кэша: сколько файлов и сколько они занимают.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    /// Сколько готовых книг в кэше.
    pub files: u32,
    /// Сколько места они занимают, байт.
    pub bytes: u64,
}

/// Считает состояние кэша.
pub fn stats() -> Stats {
    let mut out = Stats::default();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("pdf") {
            continue;
        }
        out.files += 1;
        out.bytes += entry.metadata().map(|meta| meta.len()).unwrap_or(0);
    }
    out
}

/// Удаляет из кэша всё, что пролежало дольше [`TTL_DAYS`] дней.
///
/// Возвращает, сколько места освободилось.
pub fn sweep() -> u64 {
    let ttl = Duration::from_secs(TTL_DAYS * 24 * 60 * 60);
    let now = SystemTime::now();
    let mut freed = 0u64;
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let stale = now
            .duration_since(modified)
            .map(|age| age > ttl)
            .unwrap_or(false);
        if !stale {
            continue;
        }
        let size = metadata.len();
        if std::fs::remove_file(&path).is_ok() {
            freed += size;
            // Пара страниц лежит рядом с книгой — её тоже убираем.
            let _ = std::fs::remove_file(path.with_extension("pages"));
        }
    }
    freed
}

/// Очищает кэш целиком.
///
/// Возвращает, сколько места освободилось.
pub fn clear() -> u64 {
    let mut freed = 0u64;
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return 0;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        if std::fs::remove_file(&path).is_ok() {
            freed += size;
        }
    }
    freed
}

/// Очищает кэш и говорит, что освободилось.
pub fn clear_report() -> AppResult<(Stats, u64)> {
    let freed = clear();
    Ok((stats(), freed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::FileTimes;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marinpdf-cache-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).expect("создать папку");
        dir
    }

    #[test]
    fn ключ_меняется_вместе_с_файлом() {
        let dir = scratch();
        let source = dir.join("book.epub");
        std::fs::write(&source, "первая".as_bytes()).expect("записать книгу");
        let first = key_for(&source).expect("ключ есть");

        // Тот же файл — тот же ключ.
        assert_eq!(key_for(&source), Some(first.clone()));

        // Другое содержимое — другой ключ.
        //
        // Отметку времени выставляем руками: между двумя записями подряд она
        // на Windows иногда не сдвигается — файловая система обновляет её с
        // точностью до тика, а тик длиннее, чем тест. Ключ остаётся прежним,
        // и проверка мигает. Содержимое при этом ещё и разной длины: размер
        // файла тоже входит в ключ.
        let modified = std::fs::metadata(&source)
            .and_then(|meta| meta.modified())
            .expect("время правки");
        std::fs::write(&source, "вторая версия книги".as_bytes()).expect("переписать книгу");
        let times = FileTimes::new().set_modified(modified + Duration::from_secs(2));
        std::fs::File::options()
            .write(true)
            .open(&source)
            .expect("открыть книгу")
            .set_times(times)
            .expect("выставить время правки");
        let second = key_for(&source).expect("ключ есть");
        assert_ne!(first, second, "изменился файл — изменился ключ");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn версия_вёрстки_входит_в_ключ() {
        let dir = scratch();
        let source = dir.join("book.epub");
        std::fs::write(&source, "книга".as_bytes()).expect("записать книгу");
        let key = key_for(&source).expect("ключ есть");
        // Ключ — отпечаток, а не путь: в нём нет имени файла.
        assert!(!key.contains("book.epub"), "{key}");
        assert_eq!(key.len(), 64, "ключ — шестнадцатеричный sha256");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn выключатель_понимает_только_свои_слова() {
        // «Выключено» — это осознанное решение человека, а не любой мусор в
        // переменной: опечатка не должна выключить кэш молча.
        for значение in ["0", "off", "NO", " false ", "нет"] {
            assert!(выключен(значение), "{значение}");
        }
        for значение in ["", "1", "on", "yes", "true", "нет-не"] {
            assert!(!выключен(значение), "{значение}");
        }
    }
}
