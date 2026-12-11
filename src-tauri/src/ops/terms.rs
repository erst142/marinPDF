//! Справочник терминов Минздрава: расшифровки сокращений, которые встречаются
//! в клинических рекомендациях.
//!
//! ## Зачем
//!
//! Собственный разбор статьи находит расшифровку, только если она есть в
//! тексте. А в клинических рекомендациях сокращения живут списком в начале
//! или в приложении, и не всякий читатель до него доходит. Справочник
//! Минздрава («Рубрикатор КР») содержит те же расшифровки — и он общий для
//! всех рекомендаций.
//!
//! Справочник один раз скачивается и кладётся в кэш на диске; дальше он
//! читается оттуда. Сеть нужна только для первого скачивания и для
//! обновления по кнопке.
//!
//! Адрес: `https://cr.minzdrav.gov.ru/directory/terms`, данные —
//! `https://apicr.minzdrav.gov.ru/api.ashx?op=GetClinRecAbbreviationTerms`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::error::AppResult;

/// Адрес данных справочника.
const SOURCE_URL: &str =
    "https://apicr.minzdrav.gov.ru/api.ashx?op=GetClinRecAbbreviationTerms";

/// Запись справочника: сокращение и его расшифровка.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TermEntry {
    /// Сокращение: «ОКТ».
    pub term: String,
    /// Расшифровка: «оптическая когерентная томография».
    pub definition: String,
}

/// Запись в том виде, как её отдаёт сервер.
#[derive(Debug, Deserialize)]
struct RawTerm {
    #[serde(rename = "Element")]
    element: String,
    #[serde(rename = "Description")]
    description: String,
    #[serde(rename = "Type", default)]
    kind: String,
}

/// Справочник в памяти: скачивается один раз за сеанс.
fn cache() -> &'static Mutex<Option<Arc<Vec<TermEntry>>>> {
    static CACHE: OnceLock<Mutex<Option<Arc<Vec<TermEntry>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// Файл кэша справочника.
///
/// Кэш — в пользовательской папке приложения, а не во временной: справочник
/// нужен постоянно, а `%TEMP%` у нас чистится.
pub fn cache_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("XDG_CACHE_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::var("HOME")
                .map(|home| PathBuf::from(home).join(".cache"))
                .unwrap_or_else(|_| std::env::temp_dir())
        });
    base.join("marinPDF")
        .join("terms-minzdrav.json")
}

/// Справочник: из кэша, а если его нет — из сети.
///
/// Ошибка сети не ломает глоссарий: расшифровки из самого документа остаются.
pub fn reference() -> Option<Arc<Vec<TermEntry>>> {
    if let Ok(cache) = cache().lock() {
        if let Some(ready) = cache.as_ref() {
            return Some(ready.clone());
        }
    }
    let entries = match load_cached() {
        Some(entries) => entries,
        None => match download() {
            Ok(entries) => {
                let _ = store_cached(&entries);
                entries
            }
            Err(_) => return None,
        },
    };
    let value = Arc::new(entries);
    if let Ok(mut cache) = cache().lock() {
        *cache = Some(value.clone());
    }
    Some(value)
}

/// Справочник из файла кэша.
pub fn load_cached() -> Option<Vec<TermEntry>> {
    let bytes = std::fs::read(cache_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Разбор ответа сервера: только сокращения, только с расшифровкой.
fn parse(bytes: &[u8]) -> Option<Vec<TermEntry>> {
    let raw: Vec<RawTerm> = serde_json::from_slice(bytes).ok()?;
    let mut out = Vec::new();
    for item in raw {
        // «Terms» — это термины, а не сокращения: у них нет формы, по
        // которой их можно узнать в тексте.
        if !item.kind.is_empty() && !item.kind.eq_ignore_ascii_case("abbr") {
            continue;
        }
        let term = item.element.trim();
        let definition = item.description.trim();
        if term.is_empty() || definition.is_empty() {
            continue;
        }
        if !looks_like_abbreviation(term) {
            continue;
        }
        out.push(TermEntry {
            term: term.to_string(),
            definition: definition.to_string(),
        });
    }
    Some(out)
}

/// Похоже ли на сокращение?
///
/// Правило то же, что у ядра глоссария: в слове идут подряд хотя бы две
/// заглавные буквы. Служебные знаки («***», «#») под правило не подходят.
fn looks_like_abbreviation(term: &str) -> bool {
    let trimmed = term.trim();
    if trimmed.len() < 2 || trimmed.len() > 24 {
        return false;
    }
    if !trimmed.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    let mut run = 0;
    let mut best = 0;
    for ch in trimmed.chars() {
        if ch.is_uppercase() {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best >= 2
}

/// Скачать справочник.
pub fn download() -> AppResult<Vec<TermEntry>> {
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .user_agent("marinPDF")
        .build()
        .map_err(|error| crate::error::AppError::msg(format!("Сеть недоступна: {error}")))?;
    let response = client
        .get(SOURCE_URL)
        .send()
        .map_err(|error| crate::error::AppError::msg(format!("Справочник не скачан: {error}")))?;
    let bytes = response
        .bytes()
        .map_err(|error| crate::error::AppError::msg(format!("Справочник не прочитан: {error}")))?;
    parse(&bytes)
        .ok_or_else(|| crate::error::AppError::msg("Справочник Минздрава: неожиданный ответ"))
}

/// Положить справочник в кэш на диск.
pub fn store_cached(entries: &[TermEntry]) -> AppResult<()> {
    let path = cache_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(entries)
        .map_err(|error| crate::error::AppError::msg(format!("Справочник не сохранён: {error}")))?;
    std::fs::write(&path, text)?;
    Ok(())
}

/// Забыть кэш в памяти — нужно после обновления справочника.
pub fn invalidate() {
    if let Ok(mut cache) = cache().lock() {
        *cache = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn разбор_ответа_берёт_только_сокращения() {
        let json = r#"[{"Element":"ОКТ","Description":"оптическая когерентная томография","Type":"Abbr"},
            {"Element":"Рак желудка","Description":"злокачественное новообразование желудка","Type":"Terms"},
            {"Element":"***","Description":"медицинское изделие","Type":"Abbr"}]"#;
        let entries = parse(json.as_bytes()).expect("разбор");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].term, "ОКТ");
    }

    #[test]
    fn сокращение_узнаётся() {
        assert!(looks_like_abbreviation("ОКТ"));
        assert!(looks_like_abbreviation("eGFR"));
        assert!(!looks_like_abbreviation("***"));
        assert!(!looks_like_abbreviation("Рак"));
    }
}
