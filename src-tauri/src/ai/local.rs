//! Локальные серверы моделей: прогрев перед работой и выгрузка после.
//!
//! ## Прогрев — отдельным запросом
//!
//! Спящий рантайм поднимает модель в память на первом запросе: секунды на
//! мелкой, минуты на крупной с медленного диска. Если прятать это в первый
//! абзац перевода, человек видит полосу хода, застрявшую на нуле, и решает, что
//! всё зависло. Поэтому перед заданием уходит запрос в один токен, и окно всё
//! это время честно пишет «Прогрев ИИ-модели…».
//!
//! Запрос в диалекте OpenAI, а не родной вызов Ollama: так прогревается любой
//! совместимый сервер — LM Studio и llama-server грузят модель на первом же
//! запросе точно так же.
//!
//! ## Выгрузка — по окончании задания, а не каждого запроса
//!
//! Модель, оставленная в памяти, держит гигабайты, пока сервер не выгрузит её
//! сам через пять минут. На слабой машине это пять минут подкачки для всего
//! остального. Поэтому задание кончается выгрузкой.
//!
//! Но именно задания, а не запроса. Документ переводится абзац за абзацем, и
//! выгрузка после каждого заставила бы сервер поднимать модель заново на
//! каждом абзаце — перевод сотни страниц растянулся бы на часы.
//!
//! Способ — родной вызов Ollama `POST /api/generate` с `keep_alive: 0`. На
//! входе в диалекте OpenAI (`/v1/chat/completions`) Ollama этот параметр
//! молча игнорирует — это известная её особенность, и передавать его в каждом
//! запросе бесполезно. У других серверов родного вызова нет, они ответят 404, и
//! это не ошибка: выгрузка у них настраивается в самом сервере.

use std::time::Duration;

use crate::ai::registry::{CustomEndpoint, EndpointDialect};
use crate::error::{AppError, AppResult};

/// Крупная модель с медленного диска поднимается минутами — ждать дольше
/// обычного таймаута запроса здесь правильно.
const WARM_UP_TIMEOUT: Duration = Duration::from_secs(600);

/// Выгрузка — дело мгновенное; если сервер молчит дольше, его просто нет.
const EVICT_TIMEOUT: Duration = Duration::from_secs(10);

/// Адрес на этой машине — петлевой.
pub fn is_loopback(url: &str) -> bool {
    url.contains("://127.0.0.1")
        || url.contains("://localhost")
        || url.contains("://[::1]")
        || url.contains("://0.0.0.0")
}

/// Служба — локальный сервер моделей, а не облако.
///
/// Прогревать и выгружать имеет смысл только его: облачная служба держит
/// модели в своей памяти, а не в нашей.
pub fn is_local_model_server(endpoint: &CustomEndpoint) -> bool {
    endpoint.dialect == EndpointDialect::OpenAiChat && is_loopback(&endpoint.base_url)
}

/// Будит модель на сервере: запрос в один токен.
pub fn warm_up(endpoint: &CustomEndpoint) -> AppResult<()> {
    let client = reqwest::blocking::Client::builder()
        .timeout(WARM_UP_TIMEOUT)
        .build()
        .map_err(|error| AppError::msg(format!("Не удалось создать HTTP-клиент: {error}")))?;

    let mut request = client
        .post(format!("{}/chat/completions", endpoint.base_url))
        .json(&serde_json::json!({
            "model": endpoint.model,
            "max_tokens": 1,
            "temperature": 0,
            "messages": [{ "role": "user", "content": "ok" }],
        }));
    if let Some(key) = endpoint.key().filter(|key| !key.trim().is_empty()) {
        request = request.bearer_auth(key);
    }

    let fail = |detail: String| {
        AppError::msg(format!(
            "Локальный сервер не поднял модель «{}»: {detail}. Проверьте, что сервер \
             запущен и модель в нём скачана.",
            endpoint.model
        ))
    };
    match request.send() {
        Ok(response) if response.status().is_success() => Ok(()),
        Ok(response) => Err(fail(format!("ответ {}", response.status()))),
        Err(error) => Err(fail(error.to_string())),
    }
}

/// Выгружает модель из памяти сервера. Ошибки не важны — см. заголовок.
pub fn evict(endpoint: &CustomEndpoint) {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(EVICT_TIMEOUT)
        .build()
    else {
        return;
    };
    let _ = client
        .post(format!("{}/api/generate", server_origin(&endpoint.base_url)))
        .json(&serde_json::json!({ "model": endpoint.model, "keep_alive": 0 }))
        .send();
}

/// Корень сервера: базовый адрес без `/v1` на конце.
///
/// Родные вызовы Ollama живут в `/api/…` от корня, а в службе хранится адрес
/// входа, совместимого с OpenAI, — `http://127.0.0.1:11434/v1`.
pub(crate) fn server_origin(base_url: &str) -> &str {
    let trimmed = base_url.trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed)
}

/// Выгрузит модель, когда задание кончится — как угодно: успехом, отменой,
/// ошибкой или паникой. Поэтому в `Drop`, а не в благополучной ветви.
pub struct EvictOnDrop(Option<CustomEndpoint>);

impl EvictOnDrop {
    pub fn new(endpoint: CustomEndpoint) -> EvictOnDrop {
        EvictOnDrop(Some(endpoint))
    }

    /// Ничего выгружать не надо — облачная служба или своя модель.
    pub fn none() -> EvictOnDrop {
        EvictOnDrop(None)
    }
}

impl Drop for EvictOnDrop {
    fn drop(&mut self) {
        if let Some(endpoint) = self.0.take() {
            evict(&endpoint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_origin_drops_the_openai_suffix() {
        assert_eq!(server_origin("http://127.0.0.1:11434/v1"), "http://127.0.0.1:11434");
        assert_eq!(server_origin("http://127.0.0.1:11434/v1/"), "http://127.0.0.1:11434");
        assert_eq!(server_origin("http://localhost:8080"), "http://localhost:8080");
    }

    #[test]
    fn a_loopback_address_is_not_the_cloud() {
        assert!(is_loopback("http://127.0.0.1:11434/v1"));
        assert!(is_loopback("http://localhost:1234/v1"));
        assert!(!is_loopback("https://api.openai.com/v1"));
    }

    #[test]
    fn eviction_to_a_missing_server_does_not_hang_or_fail() {
        // Порт, на котором заведомо никто не слушает: выгрузка обязана тихо
        // вернуться, а не уронить задание, которое уже закончилось успехом.
        let endpoint: CustomEndpoint = serde_json::from_value(serde_json::json!({
            "id": "endpoint/test",
            "title": "Никого",
            "capability": "translate",
            "baseUrl": "http://127.0.0.1:9/v1",
            "model": "nothing",
            "dialect": "open-ai-chat",
        }))
        .unwrap();
        let started = std::time::Instant::now();
        drop(EvictOnDrop::new(endpoint));
        assert!(started.elapsed() < EVICT_TIMEOUT + Duration::from_secs(1));
    }
}
