//! Повторы сетевых запросов с растущей паузой.
//!
//! Службы перевода отказывают по-разному: «слишком часто», «подождите»,
//! «сервер занят», а иногда просто рвётся связь. Ни один из этих отказов не
//! означает, что перевод невозможен, — и обрывать по ним документ нельзя:
//! человек теряет работу над сотней абзацев из-за одной минуты передыха.
//!
//! Здесь общий помощник: он сам решает, стоит ли отказ повторять, сам ждёт
//! (пауза растёт вдвое, с разбросом, чтобы параллельные запросы не поднялись
//! волной) и сам берёт срок ожидания из ответа службы, если она его назвала.
//!
//! Пауза задаётся снаружи: в приложении это настоящий сон, в тестах —
//! пустая функция, чтобы прогон не тянулся на минуты.

use std::time::Duration;

use crate::error::{AppError, AppResult};

/// Сколько попыток по умолчанию: первая и три повтора.
pub const ATTEMPTS: usize = 4;

/// Пауза перед первой повторной попыткой. Дальше — вдвое больше.
pub const BASE_PAUSE: Duration = Duration::from_secs(1);

/// Потолок паузы.
///
/// Больше этой паузы не ждём: документ на сотни страниц лучше перевести
/// частично с честным отказом, чем молча минутами топтаться на одном абзаце.
pub const MAX_PAUSE: Duration = Duration::from_secs(30);

/// Отказ службы: можно ли его повторить и как долго ждать.
#[derive(Debug, Clone)]
pub struct Transient {
    /// Код ответа службы; `0` — связи не было вовсе.
    pub status: u16,
    /// Сколько ждать велела сама служба.
    pub retry_after: Option<Duration>,
    /// Почему отказ.
    pub message: String,
    /// Повторять ли отказ.
    pub retryable: bool,
}

impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl Transient {
    /// Отказ, который повторять имеет смысл.
    pub fn retryable(status: u16, message: impl Into<String>) -> Self {
        Transient {
            status,
            retry_after: None,
            message: message.into(),
            retryable: true,
        }
    }

    /// Отказ, который повторять бессмысленно: адрес закрыт, ключ не принят,
    /// направление не поддерживается.
    pub fn fatal(status: u16, message: impl Into<String>) -> Self {
        Transient {
            status,
            retry_after: None,
            message: message.into(),
            retryable: false,
        }
    }

    /// Отказ, который служба сама просит повторить позже.
    pub fn fatal_after(status: u16, wait: Duration, message: impl Into<String>) -> Self {
        Transient {
            status,
            retry_after: Some(wait),
            message: message.into(),
            retryable: false,
        }
    }

    /// Отказ по коду ответа: сам решает, стоит ли повторять.
    ///
    /// Повторяются отказы по частоте (`429`), по ожиданию (`408`, `425`),
    /// временные поломки службы (`5xx`) и обрыв связи (`0`). Остальное — нет:
    /// закрытый адрес или отвергнутый ключ повтором не чинятся.
    pub fn from_status(status: u16, message: impl Into<String>) -> Self {
        let retryable = status == 0
            || status == 408
            || status == 425
            || status == 429
            || (500..600).contains(&status);
        Transient {
            status,
            retry_after: None,
            message: message.into(),
            retryable,
        }
    }

    /// Срок ожидания, названный самой службой.
    pub fn after(mut self, wait: Duration) -> Self {
        self.retry_after = Some(wait);
        self
    }

    /// Стоит ли этот отказ повторить.
    pub fn worth_retry(&self) -> bool {
        self.retryable
    }
}

/// Сколько ждать по заголовку `Retry-After`.
///
/// Служба пишет туда целое число секунд; реже — дату, и её мы не разбираем:
/// неизвестное значение лучше пропустить, чем ждать до полуночи.
pub fn retry_after_header(value: &str) -> Option<Duration> {
    value
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

/// Выполняет запрос с повторами.
///
/// `action` получает номер попытки (с нуля) и возвращает либо готовый ответ,
/// либо отказ. Отказ, который повторять нельзя, идёт наружу сразу.
///
/// `sleep` — пауза перед очередной попыткой; в тестах подменяется на пустую.
pub fn with_retries<T, F, S>(attempts: usize, mut action: F, mut sleep: S) -> AppResult<T>
where
    F: FnMut(usize) -> Result<T, Transient>,
    S: FnMut(Duration),
{
    let total = attempts.max(1);
    let mut pause = BASE_PAUSE;
    for attempt in 0..total {
        match action(attempt) {
            Ok(value) => return Ok(value),
            Err(refusal) => {
                if attempt + 1 >= total || !refusal.worth_retry() {
                    return Err(AppError::msg(refusal.message));
                }
                // Служба сама говорит, сколько ждать, — верим ей. Иначе пауза
                // своя: вдвое больше с прошлой и с разбросом, чтобы
                // параллельные запросы не поднялись волной в одну секунду.
                let wait = refusal
                    .retry_after
                    .unwrap_or_else(|| pause + jitter())
                    .min(MAX_PAUSE);
                log::warn!(
                    "Служба перевода отказала (попытка {attempt}), ждём {} с",
                    wait.as_secs_f32()
                );
                sleep(wait);
                pause = (pause * 2).min(MAX_PAUSE);
            }
        }
    }
    Err(AppError::msg("Повтор исчерпан"))
}

/// То же, но с настоящей паузой.
pub fn with_retries_sleeping<T, F>(attempts: usize, action: F) -> AppResult<T>
where
    F: FnMut(usize) -> Result<T, Transient>,
{
    with_retries(attempts, action, |pause| std::thread::sleep(pause))
}

/// Разброс паузы: до половины секунды случайного добавления.
///
/// Без разброса параллельные запросы к одной службе снова станут залпом — и
/// служба снова ответит «слишком часто».
pub fn jitter() -> Duration {
    use rand::RngExt;
    let millis: u64 = rand::rng().random_range(0..500);
    Duration::from_millis(millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Отказ «слишком часто» — его повторять надо.
    fn too_many() -> Transient {
        Transient::from_status(429, "слишком часто")
    }

    #[test]
    fn отказ_повторяется_с_растущей_паузой() {
        let attempts = RefCell::new(Vec::new());
        let pauses = RefCell::new(Vec::new());
        let result: AppResult<u32> = with_retries(
            4,
            |attempt| {
                attempts.borrow_mut().push(attempt);
                if attempt < 2 {
                    Err(too_many())
                } else {
                    Ok(7)
                }
            },
            |pause| pauses.borrow_mut().push(pause),
        );
        assert_eq!(result.unwrap(), 7);
        assert_eq!(*attempts.borrow(), vec![0, 1, 2]);
        let pauses = pauses.borrow();
        assert_eq!(pauses.len(), 2);
        // Пауза растёт: второй раз ждём заметно дольше первого.
        assert!(
            pauses[1] > pauses[0],
            "пауза должна расти: {:?}",
            pauses
        );
        assert!(pauses[0] <= BASE_PAUSE + Duration::from_millis(500));
    }

    #[test]
    fn отказ_без_повтора_возвращается_сразу() {
        let calls = RefCell::new(0);
        let pauses = RefCell::new(0);
        let result: AppResult<u32> = with_retries(
            4,
            |_| {
                *calls.borrow_mut() += 1;
                Err(Transient::fatal(403, "доступ закрыт"))
            },
            |_| *pauses.borrow_mut() += 1,
        );
        assert!(result.is_err());
        assert_eq!(*calls.borrow(), 1, "смертный отказ повторять нельзя");
        assert_eq!(*pauses.borrow(), 0, "перед смертным отказом не ждут");
        let message = result.unwrap_err().to_string();
        assert!(message.contains("доступ закрыт"), "сообщение: {message}");
    }

    #[test]
    fn служба_может_велеть_сколько_ждать() {
        let pauses = RefCell::new(Vec::new());
        let result: AppResult<u32> = with_retries(
            3,
            |attempt| {
                if attempt == 0 {
                    Err(too_many().after(Duration::from_secs(7)))
                } else {
                    Ok(1)
                }
            },
            |pause| pauses.borrow_mut().push(pause),
        );
        assert!(result.is_ok());
        assert_eq!(*pauses.borrow(), vec![Duration::from_secs(7)]);
    }

    #[test]
    fn попытки_кончаются_последним_отказом() {
        let calls = RefCell::new(0);
        let result: AppResult<u32> = with_retries(
            3,
            |_| {
                *calls.borrow_mut() += 1;
                Err(too_many())
            },
            |_| {},
        );
        assert_eq!(*calls.borrow(), 3);
        assert!(result.is_err());
    }

    #[test]
    fn код_ответа_решает_стоит_ли_повторять() {
        assert!(Transient::from_status(429, "").worth_retry());
        assert!(Transient::from_status(503, "").worth_retry());
        assert!(Transient::from_status(0, "").worth_retry());
        assert!(!Transient::from_status(403, "").worth_retry());
        assert!(!Transient::from_status(404, "").worth_retry());
        assert!(!Transient::fatal(400, "").worth_retry());
    }

    #[test]
    fn срок_ожидания_читается_из_заголовка() {
        assert_eq!(
            retry_after_header("12"),
            Some(Duration::from_secs(12))
        );
        assert_eq!(retry_after_header("  7 "), Some(Duration::from_secs(7)));
        assert_eq!(retry_after_header("Wed, 21 Oct 2015 07:28:00 GMT"), None);
        assert_eq!(retry_after_header(""), None);
    }
}
