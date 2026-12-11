//! Обновление своих файлов моделей: узнать, что на сервере другое, и забрать.
//!
//! Файл `.gguf`, на который указал человек, живёт своей жизнью: автор
//! выкладывает переквантованную версию, корпоративный администратор —
//! дообученную. Узнать об этом из программы неоткуда, а качать сотни мегабайт
//! «на всякий случай» незачем. Поэтому проверка лёгкая: один запрос `HEAD` и
//! сравнение заголовков.
//!
//! ## Что с чем сравнивается
//!
//! По убыванию надёжности: `ETag`, `Last-Modified`, `Content-Length`. Первый
//! сравнивается с тем, что сервер отвечал **в прошлый раз** — эта подпись
//! запоминается в реестре. Пока подписи нет (файл принесли со стороны, а не
//! скачали), остаётся единственное, что можно сверить: длина на сервере против
//! длины файла на диске.
//!
//! Подпись обновляется **только при загрузке**, а не при проверке. Иначе
//! первая же проверка запомнила бы новую подпись, и следующая сказала бы
//! «обновлений нет» — при так и не скачанном файле.
//!
//! ## Честное «не знаю»
//!
//! Сервер вправе не прислать ни одного из трёх заголовков. Тогда ответ —
//! «не знаю», а не «обновлений нет»: ложное спокойствие хуже отсутствия
//! ответа, потому что его не перепроверяют.
//!
//! ## Скачанное подменяет старое только после разбора
//!
//! Новый файл сначала ложится рядом, разбирается как GGUF и только потом
//! занимает место старого. Оборванная загрузка или страница ошибки вместо
//! модели иначе стёрли бы рабочий файл, и человек остался бы без обоих.

use std::time::Duration;

use reqwest::header::HeaderMap;

use crate::ai::registry::FileSignature;
use crate::error::{AppError, AppResult};

/// Проверка должна быть дешёвой: не ответил за десять секунд — не сегодня.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Что сервер сообщил о файле.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RemoteSignature {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub length: Option<u64>,
}

impl RemoteSignature {
    /// Собирает подпись из заголовков ответа.
    pub fn from_headers(headers: &HeaderMap) -> RemoteSignature {
        let text = |name: reqwest::header::HeaderName| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        RemoteSignature {
            // `W/"abc"` и `"abc"` — одно и то же содержимое с точки зрения
            // «изменилось или нет»: слабый признак отличается только
            // побайтовой строгостью, которая нам безразлична.
            etag: text(reqwest::header::ETAG).map(|tag| {
                tag.trim_start_matches("W/")
                    .trim_matches('"')
                    .to_string()
            }),
            last_modified: text(reqwest::header::LAST_MODIFIED),
            length: headers
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok()),
        }
    }

    /// Подпись для записи в реестр.
    pub fn stored(&self) -> FileSignature {
        FileSignature {
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
            length: self.length,
        }
    }
}

/// Итог сравнения.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// На сервере то же самое.
    Fresh,
    /// Файл изменился — и вот почему так решили.
    Available(String),
    /// Сказать нечего: сервер промолчал.
    Unknown(String),
}

/// Сравнивает то, что на сервере, с тем, что мы видели и что лежит на диске.
pub fn compare(
    seen: Option<&FileSignature>,
    local_length: u64,
    remote: &RemoteSignature,
) -> Verdict {
    if let Some(seen) = seen {
        if let (Some(was), Some(now)) = (seen.etag.as_deref(), remote.etag.as_deref()) {
            return if was == now {
                Verdict::Fresh
            } else {
                Verdict::Available("сервер отдаёт другую версию файла".into())
            };
        }
        if let (Some(was), Some(now)) = (
            seen.last_modified.as_deref(),
            remote.last_modified.as_deref(),
        ) {
            return if was == now {
                Verdict::Fresh
            } else {
                Verdict::Available(format!("файл на сервере изменён: {now}"))
            };
        }
        if let (Some(was), Some(now)) = (seen.length, remote.length) {
            return if was == now {
                Verdict::Fresh
            } else {
                Verdict::Available(format!(
                    "размер изменился: было {}, стало {}",
                    human_mb(was),
                    human_mb(now)
                ))
            };
        }
        return Verdict::Unknown(
            "сервер не сообщил ни признака версии, ни даты, ни размера".into(),
        );
    }

    // Подписи нет — файл принесли со стороны. Сверить можно только длину.
    match remote.length {
        Some(length) if length == local_length => Verdict::Fresh,
        Some(length) => Verdict::Available(format!(
            "на сервере {} против {} на диске",
            human_mb(length),
            human_mb(local_length)
        )),
        None => Verdict::Unknown("сервер не сообщил размер файла".into()),
    }
}

/// Спрашивает сервер о файле, не скачивая его.
pub fn probe(url: &str) -> AppResult<RemoteSignature> {
    let client = reqwest::blocking::Client::builder()
        .timeout(PROBE_TIMEOUT)
        .build()
        .map_err(|error| AppError::msg(format!("Не удалось создать HTTP-клиент: {error}")))?;

    let response = client
        .head(url)
        .send()
        .map_err(|error| AppError::msg(format!("Источник обновлений не ответил: {error}")))?;
    if !response.status().is_success() {
        return Err(AppError::msg(format!(
            "Источник обновлений ответил {}",
            response.status()
        )));
    }
    Ok(RemoteSignature::from_headers(response.headers()))
}

fn human_mb(bytes: u64) -> String {
    format!("{} МБ", bytes.div_ceil(1024 * 1024))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, CONTENT_LENGTH, ETAG, LAST_MODIFIED};

    /// Ответ сервера — без сети: заголовки собираются руками.
    fn headers(pairs: &[(reqwest::header::HeaderName, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(name.clone(), HeaderValue::from_str(value).unwrap());
        }
        map
    }

    #[test]
    fn a_weak_etag_is_the_same_as_a_strong_one() {
        // `W/"abc"` и `"abc"` отличаются строгостью сравнения, а не
        // содержимым. Без обрезки кавычек каждая проверка кричала бы об
        // обновлении.
        let weak = RemoteSignature::from_headers(&headers(&[(ETAG, "W/\"abc\"")]));
        let strong = RemoteSignature::from_headers(&headers(&[(ETAG, "\"abc\"")]));
        assert_eq!(weak.etag, strong.etag);
        assert_eq!(weak.etag.as_deref(), Some("abc"));
    }

    #[test]
    fn headers_are_read_whole() {
        let signature = RemoteSignature::from_headers(&headers(&[
            (ETAG, "\"v2\""),
            (LAST_MODIFIED, "Wed, 10 Sep 2026 10:00:00 GMT"),
            (CONTENT_LENGTH, "4194304"),
        ]));
        assert_eq!(signature.etag.as_deref(), Some("v2"));
        assert_eq!(
            signature.last_modified.as_deref(),
            Some("Wed, 10 Sep 2026 10:00:00 GMT")
        );
        assert_eq!(signature.length, Some(4 * 1024 * 1024));
    }

    #[test]
    fn a_missing_length_is_not_zero() {
        let signature = RemoteSignature::from_headers(&HeaderMap::new());
        assert_eq!(signature.length, None);
        assert_eq!(signature.etag, None);
    }

    fn seen(etag: Option<&str>, modified: Option<&str>, length: Option<u64>) -> FileSignature {
        FileSignature {
            etag: etag.map(str::to_string),
            last_modified: modified.map(str::to_string),
            length,
        }
    }

    #[test]
    fn an_unchanged_etag_means_nothing_to_do() {
        let remote = RemoteSignature::from_headers(&headers(&[
            (ETAG, "\"v1\""),
            (CONTENT_LENGTH, "999"),
        ]));
        // Длина другая, но признак версии тот же — верим ему: некоторые
        // серверы отдают `Content-Length` сжатого потока.
        let verdict = compare(Some(&seen(Some("v1"), None, Some(100))), 100, &remote);
        assert_eq!(verdict, Verdict::Fresh);
    }

    #[test]
    fn a_changed_etag_wins_over_everything() {
        let remote = RemoteSignature::from_headers(&headers(&[
            (ETAG, "\"v2\""),
            (LAST_MODIFIED, "Wed, 10 Sep 2026 10:00:00 GMT"),
            (CONTENT_LENGTH, "100"),
        ]));
        let verdict = compare(
            Some(&seen(
                Some("v1"),
                Some("Wed, 10 Sep 2026 10:00:00 GMT"),
                Some(100),
            )),
            100,
            &remote,
        );
        assert!(matches!(verdict, Verdict::Available(_)), "{verdict:?}");
    }

    #[test]
    fn the_date_is_used_when_there_is_no_etag() {
        let remote =
            RemoteSignature::from_headers(&headers(&[(LAST_MODIFIED, "Thu, 11 Sep 2026 10:00:00 GMT")]));
        let verdict = compare(
            Some(&seen(None, Some("Wed, 10 Sep 2026 10:00:00 GMT"), None)),
            100,
            &remote,
        );
        match verdict {
            Verdict::Available(reason) => assert!(reason.contains("11 Sep"), "{reason}"),
            other => panic!("ожидалось обновление, получено {other:?}"),
        }
    }

    #[test]
    fn the_length_is_the_last_resort() {
        let remote = RemoteSignature::from_headers(&headers(&[(CONTENT_LENGTH, "2097152")]));
        let verdict = compare(Some(&seen(None, None, Some(1048576))), 1048576, &remote);
        match verdict {
            Verdict::Available(reason) => assert!(reason.contains("МБ"), "{reason}"),
            other => panic!("ожидалось обновление, получено {other:?}"),
        }
    }

    #[test]
    fn a_silent_server_says_nothing_rather_than_all_is_well() {
        // Ложное «обновлений нет» хуже отсутствия ответа: его не
        // перепроверяют.
        let verdict = compare(Some(&seen(Some("v1"), None, None)), 100, &RemoteSignature::default());
        assert!(matches!(verdict, Verdict::Unknown(_)), "{verdict:?}");
        let verdict = compare(None, 100, &RemoteSignature::default());
        assert!(matches!(verdict, Verdict::Unknown(_)), "{verdict:?}");
    }

    #[test]
    fn without_a_stored_signature_the_disk_is_the_reference() {
        // Файл принесли со стороны: сверять не с чем, кроме длины на диске.
        let remote = RemoteSignature::from_headers(&headers(&[(CONTENT_LENGTH, "100")]));
        assert_eq!(compare(None, 100, &remote), Verdict::Fresh);
        assert!(matches!(
            compare(None, 200, &remote),
            Verdict::Available(_)
        ));
    }
}
