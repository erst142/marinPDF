//! Перевод: выделенного фрагмента и документа целиком с сохранением вёрстки.
//!
//! ## Два режима
//!
//! * **Локальный** — модели Opus-MT в ONNX ([`crate::nmt`]). Ничего не уходит в
//!   сеть, работает без интернета, но переводит грубее облачных служб.
//! * **Облачный** — DeepL, Google, Yandex или OpenAI по ключу пользователя.
//!   Лучше качество, но текст документа покидает машину, поэтому режим
//!   выключен по умолчанию и требует осознанного ввода ключа.
//!
//! ## Как перевод ложится обратно в вёрстку
//!
//! Порядок операций такой:
//!
//! 1. [`crate::ops::layout`] разбирает страницу на абзацы с координатами.
//! 2. Каждый абзац переводится целиком — не построчно. Построчный перевод даёт
//!    бессмыслицу: половина фразы без второй половины теряет смысл.
//! 3. PDFium снимает со страницы текстовые объекты, попавшие в переведённые
//!    абзацы. Именно снимает, а не закрашивает: под белой плашкой остался бы
//!    исходный текст, и он вылезал бы при копировании и поиске.
//! 4. lopdf дорисовывает перевод своим шрифтом Type0 — тем же, которым
//!    подписываются водяные знаки и текстовый слой распознавания.
//!
//! Два прохода разными библиотеками — не расточительство: PDFium умеет удалять
//! объекты, но не умеет внедрять кириллический шрифт так, как нужно нам, а
//! lopdf умеет внедрять шрифт, но разбирать чужие потоки содержимого ради
//! удаления текста пришлось бы своим интерпретатором.
//!
//! ## Вписывание в рамку
//!
//! Русский текст в среднем на 10–15 % длиннее английского, поэтому сжатие —
//! обычный режим, а не редкий случай. Сколько и чем сжимать, решает
//! [`crate::ops::typeset`]: трекинг, горизонтальный масштаб, кегль и, в
//! последнюю очередь, выход в пустые поля. Здесь от него нужны две вещи —
//! собрать для каждой страницы, что на ней занято, и выписать план в поток
//! операторами `Tf`, `Tc`, `Tz` и `Tm`.
//!
//! Абзацы вписываются по очереди, в порядке чтения, и каждый отмечает
//! занятую рамку: иначе два соседа, растущие навстречу, заняли бы один и тот
//! же промежуток между колонками. Порядок обязан быть стабильным — при обходе
//! словаря переводов он случаен, и один и тот же документ давал бы разную
//! вёрстку от запуска к запуску.
//!
//! Повёрнутый абзац — альбомный лист с `/Rotate 90` и встречным `cm`, подпись
//! на полях — вписывается в системе своей строки: ширина вдоль строки, соседи
//! и край листа повёрнуты вместе с ней. На страницу его ставит `Tm` с
//! поворотом на четверть оборота, а каскад о повороте не знает вовсе.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use lopdf::content::{Content, Operation};
use lopdf::Object;
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use crate::ai::local::{self, EvictOnDrop};
use crate::ai::registry::{CustomEndpoint, EndpointDialect};
use crate::error::{AppError, AppResult};
use crate::nmt;
use crate::ops::info::Direction;
use crate::ops::layout::{self, same_color, Align, TextBlock};
use crate::ops::regions::{self, Region};
use crate::ops::typeset::{self, FitLimits, FitPlan, FitStage, FreeSpace, Frame, PageObstacles};
use crate::ops::privacy::{detach_object, intersects, quad_to_rect};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::{self, FontFamily, TextFont, Writing};
use crate::util;

// ---------------------------------------------------------------------------
// Настройки
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Provider {
    /// Модель на этой машине — ничего не уходит в сеть.
    Local,
    DeepL,
    Google,
    Yandex,
    OpenAi,
    /// Служба, которую подключил пользователь. Какая именно — сказано в
    /// `endpoint_id`, а не в самом варианте: с полем-строкой `Provider`
    /// перестал бы быть `Copy`, и это задело бы десяток мест без всякой пользы.
    Custom,
}

impl Provider {
    /// Идентификатор службы — он же ключ в реестре и в интерфейсе.
    fn id(self) -> &'static str {
        match self {
            Provider::Local => "local",
            Provider::DeepL => "deep-l",
            Provider::Google => "google",
            Provider::Yandex => "yandex",
            Provider::OpenAi => "open-ai",
            Provider::Custom => "custom",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Provider::Local => "локальная модель",
            Provider::DeepL => "DeepL",
            Provider::Google => "Google Переводчик",
            Provider::Yandex => "Яндекс Переводчик",
            Provider::OpenAi => "OpenAI",
            Provider::Custom => "своя служба",
        }
    }

    /// На каком диалекте говорит встроенный облачный провайдер.
    fn dialect(self) -> Option<EndpointDialect> {
        Some(match self {
            Provider::DeepL => EndpointDialect::DeepL,
            Provider::Google => EndpointDialect::Google,
            Provider::Yandex => EndpointDialect::Yandex,
            Provider::OpenAi => EndpointDialect::OpenAiChat,
            Provider::Local | Provider::Custom => return None,
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationConfig {
    #[serde(default = "default_provider")]
    pub provider: Provider,
    /// Язык оригинала или `auto`.
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default = "default_target")]
    pub target: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// Модель для OpenAI-совместимых служб.
    #[serde(default)]
    pub model: Option<String>,
    /// Свой адрес службы — для корпоративных развёртываний.
    #[serde(default)]
    pub endpoint: Option<String>,
    /// Какая из подключённых служб работает, когда провайдер — `custom`.
    #[serde(default)]
    pub endpoint_id: Option<String>,
}

fn default_provider() -> Provider {
    Provider::Local
}
fn default_source() -> String {
    "auto".into()
}
fn default_target() -> String {
    "ru".into()
}

// Производный `Default` заполнил бы поля пустыми строками, не заглянув в
// `#[serde(default = "…")]`, — и перевод пошёл бы «в никуда».
impl Default for TranslationConfig {
    fn default() -> Self {
        TranslationConfig {
            provider: default_provider(),
            source: default_source(),
            target: default_target(),
            api_key: None,
            model: None,
            endpoint: None,
            endpoint_id: None,
        }
    }
}

impl TranslationConfig {
    /// Язык оригинала: либо заданный, либо определённый по алфавиту.
    fn resolved_source(&self, sample: &str) -> String {
        let requested = nmt::normalize_language(&self.source);
        if !requested.is_empty() && requested != "auto" {
            return requested;
        }
        detect_language(sample)
    }
}

/// Определяет язык по алфавиту.
///
/// Полноценный определитель языка здесь не нужен: приложение работает с
/// русскими и английскими документами, а кириллица от латиницы отличается
/// одним взглядом на кодовую таблицу. Смешанный текст относим к тому алфавиту,
/// которого больше.
pub fn detect_language(text: &str) -> String {
    let mut cyrillic = 0usize;
    let mut latin = 0usize;
    for ch in text.chars() {
        if ('а'..='я').contains(&ch) || ('А'..='Я').contains(&ch) || ch == 'ё' || ch == 'Ё' {
            cyrillic += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if cyrillic > latin {
        "ru".into()
    } else {
        "en".into()
    }
}

// ---------------------------------------------------------------------------
// Результат
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationResult {
    pub text: String,
    pub provider: String,
    pub source: String,
    pub target: String,
    pub characters: u32,
    pub elapsed_ms: u64,
}

/// Готовность переводчика — показывается на экране внешних модулей.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslatorStatus {
    pub models: Vec<nmt::ModelStatus>,
    pub models_dir: String,
    /// Службы, которым нужен ключ.
    pub cloud_providers: Vec<CloudProviderInfo>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudProviderInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub key_url: &'static str,
    pub note: &'static str,
    /// Ключ задан. Сам ключ наружу не уходит никогда.
    pub has_key: bool,
}

pub fn status() -> TranslatorStatus {
    // Реестр читается один раз на все службы: файл маленький, но лезть в него
    // четырежды за один ответ ни к чему. Ключи прежних версий к этому моменту
    // уже переехали в обычные записи.
    crate::ai::registry::migrate_provider_keys();
    let stored = crate::ai::registry::load();
    let has_key = |id: &str| {
        stored.has_provider_key(id)
            || stored
                .endpoints
                .iter()
                .any(|e| e.id == crate::ai::registry::legacy_id(id) && e.has_key())
    };
    TranslatorStatus {
        models: nmt::statuses(),
        models_dir: nmt::models_dir().to_string_lossy().to_string(),
        cloud_providers: vec![
            CloudProviderInfo {
                id: "deep-l",
                has_key: has_key("deep-l"),
                name: "DeepL",
                key_url: "https://www.deepl.com/pro-api",
                note: "Лучшее качество на европейских языках. Бесплатный ключ оканчивается на «:fx».",
            },
            CloudProviderInfo {
                id: "google",
                has_key: has_key("google"),
                name: "Google Переводчик",
                key_url: "https://console.cloud.google.com/apis/credentials",
                note: "Самый широкий список языков.",
            },
            CloudProviderInfo {
                id: "yandex",
                has_key: has_key("yandex"),
                name: "Яндекс Переводчик",
                key_url: "https://yandex.cloud/ru/docs/translate/quickstart",
                note: "Ключ вида «Api-Key» из Yandex Cloud. Хорошо знает русский.",
            },
            CloudProviderInfo {
                id: "open-ai",
                has_key: has_key("open-ai"),
                name: "OpenAI",
                key_url: "https://platform.openai.com/api-keys",
                note: "Переводит с учётом контекста; можно указать свою модель.",
            },
        ],
    }
}

// ---------------------------------------------------------------------------
// Облачные службы
// ---------------------------------------------------------------------------

/// Общий HTTP-клиент для всех облачных переводчиков.
///
/// Клиент один на процесс: он держит пул соединений и TLS-сессию, а новый
/// клиент на каждый абзац означал бы новое рукопожатие с сервером. При
/// переводе документа на сотни абзацев это половина времени — тем более
/// теперь, когда абзацы идут вперемешку, а не по одному.
pub(crate) fn http_client() -> AppResult<reqwest::blocking::Client> {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(90))
        // Держать соединения живыми: без этого каждое рукопожатие стоит
        // столько же, сколько сам запрос к быстрой службе.
        .pool_max_idle_per_host(16)
        .build()
        .map_err(|e| AppError::msg(format!("Не удалось создать HTTP-клиент: {e}")))?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

fn network(error: reqwest::Error) -> AppError {
    AppError::msg(format!("Служба перевода недоступна: {error}"))
}

/// Разбирает ответ, отличая отказ службы от сетевой ошибки.
fn read_json(response: reqwest::blocking::Response, who: &str) -> AppResult<serde_json::Value> {
    let status = response.status();
    let body = response.text().map_err(network)?;
    if !status.is_success() {
        let hint = match status.as_u16() {
            401 => " — ключ не принят",
            403 => " — у ключа нет доступа к переводу",
            404 => " — проверьте адрес службы",
            429 => " — превышена частота запросов или квота",
            _ => "",
        };
        return Err(AppError::msg(format!(
            "{who} ответил {status}{hint}: {}",
            service_message(&body)
        )));
    }
    serde_json::from_str(&body)
        .map_err(|e| AppError::msg(format!("Непонятный ответ службы «{who}»: {e}")))
}

/// Служба, которой уходит запрос: запись реестра или собранная на лету для
/// встроенного провайдера — и ключ к ней открытым текстом.
///
/// Разрешается один раз на задание, а не на абзац. Прежде каждый абзац
/// документа заново читал реестр с диска и заново расшифровывал ключ DPAPI —
/// на книге в пятьсот абзацев это пятьсот лишних обращений к диску.
pub struct Service {
    pub endpoint: CustomEndpoint,
    key: Option<String>,
    /// IAM-токен Яндекса, полученный по OAuth-токену. Живёт двенадцать часов,
    /// и обменивать его на каждый абзац незачем.
    iam: std::sync::OnceLock<String>,
    /// Материал авторизации Bing: ключ, токен и идентификаторы запроса.
    /// Действует около часа, поэтому на абзац он не запрашивается заново.
    bing: crate::ops::webtranslate::BingSession,
    /// Сеанс Яндекса: идентификатор, который служба проверяет по своему
    /// списку сеансов. Принадлежит заданию, а не процессу: два перевода,
    /// идущие одновременно, не должны ломать сеанс друг другу.
    yandex: crate::ops::webtranslate::YandexSession,
}

impl Service {
    pub fn new(endpoint: CustomEndpoint, key: Option<String>) -> Service {
        Service {
            endpoint,
            key: key
                .map(|key| key.trim().to_string())
                .filter(|key| !key.is_empty()),
            iam: std::sync::OnceLock::new(),
            bing: crate::ops::webtranslate::BingSession::default(),
            yandex: crate::ops::webtranslate::YandexSession::default(),
        }
    }

    /// Служба для настроек перевода. Локальной модели служба не нужна.
    pub fn resolve(config: &TranslationConfig) -> AppResult<Option<Service>> {
        let builtin = match config.provider {
            Provider::Local => {
                // Мастер-выключатель ИИ: локальные модели при выключенном ИИ
                // не запускаются. Службы — и облачные, и локальные серверы —
                // под него не попадают: это отдельные программы, которые
                // человек запустил и настроил сам.
                if !crate::ai::enabled() {
                    return Err(crate::ai::disabled());
                }
                return Ok(None);
            }
            Provider::Custom => {
                let endpoint = custom_endpoint(config)?;
                let key = endpoint.key();
                return Ok(Some(Service::new(endpoint, key)));
            }
            other => other,
        };

        // Прямая подстановка ключа — пакетный вызов и автоматизация. Адрес и
        // модель тогда берутся из тех же настроек.
        if let Some(key) = config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
        {
            let dialect = builtin.dialect().expect("у облачного провайдера есть диалект");
            let base_url = match (builtin, config.endpoint.as_deref()) {
                // Прежде в `endpoint` лежал полный адрес запроса — отрезаем
                // хвост, диалект допишет его сам.
                (Provider::OpenAi, Some(url)) => url.trim_end_matches("/chat/completions").to_string(),
                (Provider::OpenAi, None) => "https://api.openai.com/v1".to_string(),
                (_, Some(url)) => url.to_string(),
                (_, None) => dialect.default_url().to_string(),
            };
            let model = config.model.clone().unwrap_or_else(|| {
                if builtin == Provider::OpenAi {
                    "gpt-4o-mini".into()
                } else {
                    String::new()
                }
            });
            let endpoint = CustomEndpoint::transient(
                builtin.title(),
                crate::ai::catalog::Capability::Translate,
                &base_url,
                &model,
                dialect,
            );
            return Ok(Some(Service::new(endpoint, Some(key.to_string()))));
        }

        // Ключ из прежней версии переехал в обычную запись реестра.
        crate::ai::registry::migrate_provider_keys();
        let endpoint = crate::ai::registry::endpoint(&crate::ai::registry::legacy_id(builtin.id()))
            .filter(|endpoint| endpoint.has_key())
            .ok_or_else(|| {
                AppError::ToolMissing(format!(
                    "ключ службы «{}». Подключите её в «Модели и службы ИИ» → «Облачные API»",
                    builtin.title()
                ))
            })?;
        let key = endpoint.key();
        Ok(Some(Service::new(endpoint, key)))
    }

    fn key(&self) -> AppResult<&str> {
        self.key.as_deref().ok_or_else(|| {
            AppError::msg(format!(
                "Для службы «{}» нужен ключ доступа — задайте его в окне подключения",
                self.endpoint.title
            ))
        })
    }

    /// Переводит фрагмент. Язык оригинала уже известен или равен `auto`.
    pub fn translate(&self, text: &str, source: &str, target: &str) -> AppResult<String> {
        let endpoint = &self.endpoint;
        let translated = match endpoint.dialect {
            EndpointDialect::OpenAiChat => chat_completion(
                &format!("{}/chat/completions", endpoint.base_url),
                &endpoint.model,
                self.key.clone(),
                text,
                source,
                target,
                &endpoint.title,
            )?,
            EndpointDialect::LibreTranslate => self.libre_translate(text, source, target)?,
            EndpointDialect::DeepL => self.deepl(text, source, target)?,
            EndpointDialect::Google => self.google(text, source, target)?,
            EndpointDialect::Yandex => self.yandex(text, source, target)?,
            // Службы без ключа: ключ у них не спрашивают, поэтому и не требуют.
            EndpointDialect::GoogleWeb => crate::ops::webtranslate::google(
                text,
                source,
                target,
                &endpoint.base_url,
            )?,
            EndpointDialect::BingWeb => crate::ops::webtranslate::bing(
                text,
                source,
                target,
                &endpoint.base_url,
                &self.bing,
            )?,
            EndpointDialect::YandexWeb => crate::ops::webtranslate::yandex(
                text,
                source,
                target,
                &endpoint.base_url,
                &self.yandex,
            )?,
            EndpointDialect::MyMemory => crate::ops::webtranslate::mymemory(
                text,
                source,
                target,
                &endpoint.base_url,
            )?,
            EndpointDialect::Http => self.template(text, source, target)?,
        };
        Ok(translated)
    }

    /// Сколько абзацев переводить одновременно.
    ///
    /// Размер параллелизма задаёт диалект: у служб без ключа он измерен на
    /// живых адресах, у остальных — один, потому что у них есть квоты.
    /// Локальная модель тоже одна: движок держит модель под замком, и второй
    /// поток всё равно ждал бы её.
    pub fn workers(&self) -> usize {
        self.endpoint.dialect.concurrency()
    }

    /// Переводит несколько абзацев одним запросом — если служба так умеет.
    ///
    /// Пачка выигрывает там, где служба берёт сразу десяток строк: один
    /// запрос вместо десяти — это в десять раз меньше походов и в десять раз
    /// меньше шанс упереться в лимит частоты запросов.
    pub fn translate_batch(&self, texts: &[&str], source: &str, target: &str) -> AppResult<Vec<String>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        match self.endpoint.dialect {
            // LibreTranslate принимает массив строк в `q` и отдаёт массив в
            // `translatedText`.
            EndpointDialect::LibreTranslate => self.libre_translate_batch(texts, source, target),
            // DeepL берёт массив в `text` и отдаёт массив в `translations`.
            EndpointDialect::DeepL => self.deepl_batch(texts, source, target),
            // Остальные службы пачку не берут: там по одному запросу на
            // абзац, и это их собственный порядок.
            _ => texts
                .iter()
                .map(|text| self.translate(text, source, target))
                .collect(),
        }
    }

    /// Пачка для LibreTranslate: `POST /translate` с массивом в `q`.
    ///
    /// Пределы сервера задаются его ключами запуска (`--batch-limit`,
    /// `--char-limit`), поэтому длинная пачка режется на части — иначе сервер
    /// отвергнет запрос целиком, и страница останется на старом языке.
    fn libre_translate_batch(
        &self,
        texts: &[&str],
        source: &str,
        target: &str,
    ) -> AppResult<Vec<String>> {
        let mut out: Vec<String> = Vec::with_capacity(texts.len());
        for group in split_by_limits(texts, LT_BATCH_LIMIT, LT_CHAR_LIMIT) {
            let body = serde_json::json!({
                "q": group,
                // LibreTranslate понимает `auto` сам, и определять язык за него
                // незачем.
                "source": source,
                "target": target,
                "format": "text",
                "api_key": self.key.clone().unwrap_or_default(),
            });
            let json = read_json(
                http_client()?
                    .post(format!("{}/translate", self.endpoint.base_url))
                    .json(&body)
                    .send()
                    .map_err(network)?,
                &self.endpoint.title,
            )?;
            out.extend(parse_libre_batch(&json, group.len(), &self.endpoint.title)?);
        }
        Ok(out)
    }

    fn libre_translate(&self, text: &str, source: &str, target: &str) -> AppResult<String> {
        let body = serde_json::json!({
            "q": text,
            // LibreTranslate понимает `auto` сам, и определять язык за него
            // незачем.
            "source": source,
            "target": target,
            "format": "text",
            "api_key": self.key.clone().unwrap_or_default(),
        });
        let json = read_json(
            http_client()?
                .post(format!("{}/translate", self.endpoint.base_url))
                .json(&body)
                .send()
                .map_err(network)?,
            &self.endpoint.title,
        )?;
        json.get("translatedText")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .ok_or_else(|| missing(&self.endpoint.title, &json))
    }

    fn deepl(&self, text: &str, source: &str, target: &str) -> AppResult<String> {
        let key = self.key()?;
        let url = self.deepl_url(key);
        let mut body = serde_json::json!({
            "text": [text],
            "target_lang": deepl_target(target),
        });
        if source != "auto" {
            body["source_lang"] = serde_json::Value::String(source.to_uppercase());
        }

        let response = http_client()?
            .post(url)
            .header("Authorization", format!("DeepL-Auth-Key {key}"))
            .json(&body)
            .send()
            .map_err(network)?;
        let json = read_json(response, "DeepL")?;
        json.pointer("/translations/0/text")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| missing("DeepL", &json))
    }

    /// Адрес DeepL: бесплатные ключи обслуживает отдельный узел.
    fn deepl_url(&self, key: &str) -> String {
        if self.endpoint.base_url.is_empty() {
            if key.ends_with(":fx") {
                "https://api-free.deepl.com/v2/translate".to_string()
            } else {
                "https://api.deepl.com/v2/translate".to_string()
            }
        } else {
            self.endpoint.base_url.clone()
        }
    }

    /// Пачка для DeepL: `text` — массив строк, ответ — массив переводов.
    ///
    /// DeepL берёт до пятидесяти строк и до пятидесяти тысяч знаков за раз;
    /// и то и другое делится на группы, иначе сервер отвергнет запрос целиком.
    fn deepl_batch(
        &self,
        texts: &[&str],
        source: &str,
        target: &str,
    ) -> AppResult<Vec<String>> {
        let key = self.key()?;
        let url = self.deepl_url(key);
        let mut out: Vec<String> = Vec::with_capacity(texts.len());
        for group in split_by_limits(texts, DEEPL_BATCH_LIMIT, DEEPL_CHAR_LIMIT) {
            let mut body = serde_json::json!({
                "text": group,
                "target_lang": deepl_target(target),
            });
            if source != "auto" {
                body["source_lang"] = serde_json::Value::String(source.to_uppercase());
            }
            let response = http_client()?
                .post(&url)
                .header("Authorization", format!("DeepL-Auth-Key {key}"))
                .json(&body)
                .send()
                .map_err(network)?;
            let json = read_json(response, "DeepL")?;
            let items = json
                .get("translations")
                .and_then(|value| value.as_array())
                .ok_or_else(|| missing("DeepL", &json))?;
            if items.len() != group.len() {
                return Err(AppError::msg(format!(
                    "DeepL вернул {} переводов вместо {}",
                    items.len(),
                    group.len()
                )));
            }
            for item in items {
                out.push(
                    item.get("text")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string(),
                );
            }
        }
        Ok(out)
    }

    fn google(&self, text: &str, source: &str, target: &str) -> AppResult<String> {
        let key = self.key()?;
        let base = if self.endpoint.base_url.is_empty() {
            EndpointDialect::Google.default_url()
        } else {
            &self.endpoint.base_url
        };

        let mut body = serde_json::json!({
            "q": text,
            "target": target,
            "format": "text",
        });
        if source != "auto" {
            body["source"] = serde_json::Value::String(source.to_string());
        }

        let separator = if base.contains('?') { '&' } else { '?' };
        let response = http_client()?
            // Ключ уходит параметром запроса — так требует сама служба; другого
            // способа авторизации у этого её варианта нет.
            .post(format!("{base}{separator}key={key}"))
            .json(&body)
            .send()
            .map_err(network)?;
        let json = read_json(response, "Google")?;
        json.pointer("/data/translations/0/translatedText")
            .and_then(|v| v.as_str())
            .map(unescape_html)
            .ok_or_else(|| missing("Google", &json))
    }

    /// Яндекс: три вида ключей, и у каждого свой заголовок.
    ///
    /// Прежняя версия знала только ключ API и слала `Api-Key` при любом
    /// ключе. Токен пользователя — IAM (`t1.…`) или OAuth (`y0_…`) — служба
    /// с таким заголовком отвергает, и человек видел «ни один абзац перевести
    /// не удалось» без единого слова о причине. Токенам к тому же нужен
    /// каталог: запрос от имени пользователя служба не может отнести ни к
    /// одному облаку сама.
    fn yandex(&self, text: &str, source: &str, target: &str) -> AppResult<String> {
        let key = self.key()?;
        let url = if self.endpoint.base_url.is_empty() {
            EndpointDialect::Yandex.default_url()
        } else {
            &self.endpoint.base_url
        };
        let credential = YandexCredential::of(key);
        let folder = self
            .endpoint
            .folder_id
            .as_deref()
            .map(str::trim)
            .filter(|folder| !folder.is_empty());

        let authorization = match credential {
            YandexCredential::ApiKey => format!("Api-Key {key}"),
            YandexCredential::Iam => format!("Bearer {key}"),
            YandexCredential::OAuth => format!("Bearer {}", self.yandex_iam(key)?),
        };
        if credential != YandexCredential::ApiKey && folder.is_none() {
            return Err(AppError::msg(
                "Яндекс: с IAM- или OAuth-токеном нужен идентификатор каталога Yandex Cloud \
                 (b1g…). Укажите его в окне подключения — или возьмите ключ API сервисного \
                 аккаунта, ему каталог не нужен",
            ));
        }

        let mut body = serde_json::json!({
            "texts": [text],
            "targetLanguageCode": target,
            "format": "PLAIN_TEXT",
        });
        if source != "auto" {
            body["sourceLanguageCode"] = serde_json::Value::String(source.to_string());
        }
        // С ключом API каталог служба берёт у сервисного аккаунта, и чужой
        // каталог в запросе был бы поводом для отказа, а не подсказкой.
        if credential != YandexCredential::ApiKey {
            if let Some(folder) = folder {
                body["folderId"] = serde_json::Value::String(folder.to_string());
            }
        }

        let response = http_client()?
            .post(url)
            .header("Authorization", authorization)
            .json(&body)
            .send()
            .map_err(network)?;
        let status = response.status();
        let text_body = response.text().map_err(network)?;
        if !status.is_success() {
            return Err(AppError::msg(explain_yandex(status, &text_body, credential)));
        }
        let json: serde_json::Value = serde_json::from_str(&text_body)
            .map_err(|e| AppError::msg(format!("Непонятный ответ Яндекса: {e}")))?;
        json.pointer("/translations/0/text")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .ok_or_else(|| missing("Яндекс", &json))
    }

    /// Обменивает OAuth-токен на IAM-токен. Один раз на задание.
    fn yandex_iam(&self, oauth: &str) -> AppResult<String> {
        if let Some(token) = self.iam.get() {
            return Ok(token.clone());
        }
        let response = http_client()?
            .post("https://iam.api.cloud.yandex.net/iam/v1/tokens")
            .json(&serde_json::json!({ "yandexPassportOauthToken": oauth }))
            .send()
            .map_err(network)?;
        let status = response.status();
        let body = response.text().map_err(network)?;
        if !status.is_success() {
            return Err(AppError::msg(format!(
                "Яндекс не обменял OAuth-токен на IAM-токен ({status}): {}. Получите новый \
                 OAuth-токен или подключитесь ключом API сервисного аккаунта",
                service_message(&body)
            )));
        }
        let token = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|json| json.get("iamToken")?.as_str().map(str::to_string))
            .ok_or_else(|| AppError::msg("Яндекс не вернул IAM-токен"))?;
        Ok(self.iam.get_or_init(|| token).clone())
    }

    /// Служба по шаблону: адрес, заголовки и тело с подстановками.
    fn template(&self, text: &str, source: &str, target: &str) -> AppResult<String> {
        let template = self
            .endpoint
            .template
            .as_ref()
            .ok_or_else(|| AppError::msg("У службы не задан шаблон запроса"))?;
        let key = self.key.as_deref().unwrap_or("");
        let values = [("text", text), ("source", source), ("target", target), ("key", key)];

        let url = fill(&self.endpoint.base_url, &values, Escape::Url);
        let client = http_client()?;
        let mut request = match template.method.as_str() {
            "GET" => client.get(url),
            "PUT" => client.put(url),
            _ => client.post(url),
        };
        let mut has_type = false;
        for line in template.headers.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            has_type |= name.eq_ignore_ascii_case("content-type");
            request = request.header(name, fill(value.trim(), &values, Escape::None));
        }
        if template.method != "GET" && !template.body.trim().is_empty() {
            if !has_type {
                request = request.header("Content-Type", "application/json");
            }
            request = request.body(fill(&template.body, &values, Escape::Json));
        }

        let json = read_json(request.send().map_err(network)?, &self.endpoint.title)?;
        let found = pick(&json, &template.response).ok_or_else(|| {
            AppError::msg(format!(
                "В ответе службы «{}» нет пути «{}»: {}",
                self.endpoint.title,
                template.response.trim(),
                snippet(&json.to_string())
            ))
        })?;
        match found {
            serde_json::Value::String(text) => Ok(text.trim().to_string()),
            // Некоторые службы отдают перевод списком предложений.
            serde_json::Value::Array(items) if items.iter().all(|item| item.is_string()) => Ok(items
                .iter()
                .filter_map(|item| item.as_str())
                .collect::<Vec<_>>()
                .join(" ")),
            other => Err(AppError::msg(format!(
                "По пути «{}» в ответе не текст, а {}",
                template.response.trim(),
                snippet(&other.to_string())
            ))),
        }
    }
}

/// Какой ключ дал человек Яндексу.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum YandexCredential {
    /// Ключ API сервисного аккаунта, `AQVN…`.
    ApiKey,
    /// IAM-токен, `t1.…`: живёт двенадцать часов.
    Iam,
    /// OAuth-токен Яндекс ID, `y0_…` (у старых — `AQAAAA…`).
    OAuth,
}

impl YandexCredential {
    fn of(key: &str) -> YandexCredential {
        if key.starts_with("t1.") {
            YandexCredential::Iam
        } else if key.starts_with("y0_") || key.starts_with("AQAAAA") {
            YandexCredential::OAuth
        } else {
            YandexCredential::ApiKey
        }
    }
}

/// Объясняет отказ Яндекса словами, а не кодом gRPC.
///
/// Самые частые отказы — не в ключе, а в правах: ключ API, созданный без
/// области `yc.ai.translate.execute`, или сервисный аккаунт без роли
/// `ai.translate.user`. Служба называет это одним словом «Permission denied»,
/// и без подсказки человек меняет ключ, а не роль.
fn explain_yandex(status: reqwest::StatusCode, body: &str, credential: YandexCredential) -> String {
    let message = service_message(body);
    match status.as_u16() {
        401 => format!(
            "Яндекс не принял ключ ({message}). {}",
            match credential {
                YandexCredential::ApiKey => "Нужен ключ API сервисного аккаунта (AQVN…), IAM-токен (t1.…) или OAuth-токен (y0_…)",
                YandexCredential::Iam => "IAM-токен живёт двенадцать часов — возможно, он истёк",
                YandexCredential::OAuth => "OAuth-токен отозван или истёк",
            }
        ),
        403 => format!(
            "Яндекс отказал в доступе ({message}). Выдайте сервисному аккаунту роль \
             ai.translate.user в каталоге, а ключ API создайте с областью действия \
             yc.ai.translate.execute"
        ),
        400 => format!("Яндекс отклонил запрос: {message}"),
        429 => format!("Яндекс ограничил частоту запросов или исчерпана квота: {message}"),
        _ => format!("Яндекс ответил {status}: {message}"),
    }
}

/// Текст ошибки из ответа службы: `message`, `error.message` или сам ответ.
fn service_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| {
            json.get("message")
                .or_else(|| json.pointer("/error/message"))
                .or_else(|| json.get("error"))
                .and_then(|value| value.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| snippet(body))
}

fn snippet(text: &str) -> String {
    let mut short: String = text.chars().take(300).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

fn missing(who: &str, json: &serde_json::Value) -> AppError {
    AppError::msg(format!("{who} не вернул перевод: {}", snippet(&json.to_string())))
}

/// Сколько строк LibreTranslate берёт в один запрос.
///
/// Пределы задаются ключами запуска сервера (`--batch-limit`, `--char-limit`);
/// по умолчанию это 25 строк и 5000 знаков. Здесь берём с запасом: слишком
/// длинный запрос сервер отвергнет целиком.
const LT_BATCH_LIMIT: usize = 25;
const LT_CHAR_LIMIT: usize = 4500;

/// Пределы DeepL: пятьдесят строк и пятьдесят тысяч знаков за запрос.
const DEEPL_BATCH_LIMIT: usize = 50;
const DEEPL_CHAR_LIMIT: usize = 45000;

/// Делит абзацы на группы, которые влезают в один запрос.
///
/// Службы перевода берут сразу несколько строк, но у каждой свои пределы на
/// число строк и на суммарную длину. Превысил — и сервер отвергает запрос
/// целиком, а страница остаётся на старом языке.
fn split_by_limits<'a>(texts: &[&'a str], max_items: usize, max_chars: usize) -> Vec<Vec<&'a str>> {
    let mut groups: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut chars = 0usize;
    for text in texts {
        let len = text.chars().count();
        // Строка длиннее самого предела идёт отдельным запросом: резать её
        // на части — значит перевести кусками и склеить, а перевод строится
        // по целому предложению.
        if !current.is_empty() && (current.len() >= max_items || chars + len > max_chars) {
            groups.push(std::mem::take(&mut current));
            chars = 0;
        }
        current.push(text);
        chars += len;
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

/// Разбирает ответ LibreTranslate: `translatedText` — массив строк.
///
/// Отдельная строка вместо массива тоже допустима: так отвечает сервер,
/// когда в группе оказался один абзац.
fn parse_libre_batch(
    json: &serde_json::Value,
    expected: usize,
    who: &str,
) -> AppResult<Vec<String>> {
    let items: Vec<String> = match json.get("translatedText") {
        Some(serde_json::Value::Array(values)) => values
            .iter()
            .map(|value| value.as_str().unwrap_or_default().trim().to_string())
            .collect(),
        Some(serde_json::Value::String(text)) if expected == 1 => vec![text.trim().to_string()],
        _ => return Err(missing(who, json)),
    };
    if items.len() != expected {
        return Err(AppError::msg(format!(
            "{who} вернул {} переводов вместо {expected}",
            items.len()
        )));
    }
    Ok(items)
}

/// Язык перевода для DeepL: английский и португальский он хочет с регионом.
fn deepl_target(target: &str) -> String {
    match target {
        "en" => "EN-US".into(),
        "pt" => "PT-BR".into(),
        other => other.to_uppercase(),
    }
}

/// Как экранировать подстановку.
#[derive(Clone, Copy)]
enum Escape {
    None,
    Url,
    Json,
}

/// Подставляет `{{имя}}` в строку шаблона.
fn fill(template: &str, values: &[(&str, &str)], escape: Escape) -> String {
    let mut out = template.to_string();
    for (name, value) in values {
        let marker = format!("{{{{{name}}}}}");
        if !out.contains(&marker) {
            continue;
        }
        let escaped = match escape {
            Escape::None => value.to_string(),
            Escape::Url => url_encode(value),
            // Кавычки вокруг пишет сам человек: `"q": "{{text}}"`.
            Escape::Json => {
                let quoted = serde_json::Value::String(value.to_string()).to_string();
                quoted[1..quoted.len() - 1].to_string()
            }
        };
        out = out.replace(&marker, &escaped);
    }
    out
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Значение по пути: указатель JSON (`/a/0/b`) или точечный (`a.0.b`).
fn pick<'a>(json: &'a serde_json::Value, path: &str) -> Option<&'a serde_json::Value> {
    let path = path.trim();
    if path.starts_with('/') {
        return json.pointer(path);
    }
    let mut current = json;
    for part in path.split('.').filter(|part| !part.is_empty()) {
        current = match current {
            serde_json::Value::Array(items) => items.get(part.parse::<usize>().ok()?)?,
            other => other.get(part)?,
        };
    }
    Some(current)
}

/// Google возвращает текст с HTML-экранированием даже в режиме `format: text`.
fn unescape_html(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

/// Запрос в диалекте OpenAI — `POST /chat/completions`.
///
/// На этом же диалекте говорят Ollama, LM Studio, llama-server, OpenRouter и
/// почти всё, что подключают своей службой.
fn chat_completion(
    url: &str,
    model: &str,
    key: Option<String>,
    text: &str,
    source: &str,
    target: &str,
    who: &str,
) -> AppResult<String> {
    // Указание про плейсхолдеры обязательно: в тексте абзаца могут остаться
    // метки `{v0}` на месте формул и сносок, и если модель их «переведёт»,
    // фрагменты потеряются.
    let instruction = format!(
        "Переведи текст {}на язык «{target}». Верни только перевод, без пояснений и кавычек. \
         Сохрани разметку вида {{v0}}, {{v1}} без изменений и на тех же местах. \
         Не добавляй и не убирай смысл.",
        if source == "auto" {
            String::new()
        } else {
            format!("с языка «{source}» ")
        },
    );

    let body = serde_json::json!({
        "model": model,
        "temperature": 0,
        "messages": [
            { "role": "system", "content": instruction },
            { "role": "user", "content": text },
        ],
    });

    let mut request = http_client()?.post(url).json(&body);
    // Локальному серверу ключ обычно не нужен вовсе, и пустой заголовок
    // `Bearer ` некоторые из них принимают за попытку входа и отвечают 401.
    if let Some(key) = key.filter(|key| !key.trim().is_empty()) {
        request = request.header("Authorization", format!("Bearer {key}"));
    }
    let json = read_json(request.send().map_err(network)?, who)?;
    json.pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .ok_or_else(|| missing(who, &json))
}

/// Находит выбранную службу и убеждается, что ею можно пользоваться.
///
/// Одна функция на перевод и на предварительную проверку: условия «выбрана,
/// есть в реестре, включена» в двух местах разошлись бы на первой правке.
fn custom_endpoint(config: &TranslationConfig) -> AppResult<CustomEndpoint> {
    let id = config.endpoint_id.as_deref().ok_or_else(|| {
        AppError::ToolMissing("служба перевода. Выберите её в «Модели и службы ИИ»".into())
    })?;
    // Запись из прежнего ключа появляется при переносе — если окно ещё не
    // открывали, переносим сейчас.
    let found = crate::ai::registry::endpoint(id).or_else(|| {
        crate::ai::registry::migrate_provider_keys();
        crate::ai::registry::endpoint(id)
    });
    let endpoint = found.ok_or_else(|| {
        AppError::ToolMissing(
            "подключённая служба перевода — её больше нет в списке. Подключите её заново \
             в «Модели и службы ИИ»"
                .into(),
        )
    })?;
    if !endpoint.enabled {
        return Err(AppError::ToolMissing(format!(
            "включённая служба перевода: «{}» выключена в «Модели и службы ИИ»",
            endpoint.title
        )));
    }
    Ok(endpoint)
}

/// Проверка службы настоящим переводом — для кнопки «Проверить».
///
/// Прежняя проверка спрашивала у службы список моделей (`GET /models`), а у
/// переводчиков такого вызова нет вовсе: Яндекс, DeepL и Google отвечали на
/// него отказом при исправном ключе. Честнее перевести одну фразу — тогда
/// «работает» означает ровно то, что нужно человеку.
pub fn probe(service: &Service) -> AppResult<String> {
    let sample = "Hello, world!";
    let translated = service.translate(sample, "en", "ru")?;
    if translated.trim().is_empty() {
        return Err(AppError::msg("Служба ответила пустым переводом"));
    }
    Ok(format!("Работает: «{sample}» → «{}»", translated.trim()))
}

// ---------------------------------------------------------------------------
// Единая точка входа
// ---------------------------------------------------------------------------

/// Переводит один фрагмент текста.
pub fn translate_text(text: &str, config: &TranslationConfig) -> AppResult<TranslationResult> {
    let service = Service::resolve(config)?;
    translate_with(text, config, service.as_ref())
}

/// То же, но со службой, разрешённой заранее, — для перевода документа.
fn translate_with(
    text: &str,
    config: &TranslationConfig,
    service: Option<&Service>,
) -> AppResult<TranslationResult> {
    let timer = Timer::start();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(AppError::msg("Нечего переводить: текст пуст"));
    }
    let source = config.resolved_source(trimmed);
    let target = nmt::normalize_language(&config.target);
    if source == target {
        return Err(AppError::msg(format!(
            "Текст уже на языке «{target}» — переводить нечего"
        )));
    }

    let (translated, provider) = match service {
        None => {
            let engine = nmt::resolve(&source, &target, config.model.as_deref());
            let translated = nmt::translate(trimmed, &source, &target, config.model.as_deref())?;
            // Подпись под переводом — это и есть ответ на вопрос «кто
            // работает»: движок и конкретная модель.
            let provider = match engine {
                Ok(engine) => format!("{} — {}", engine.engine, engine.model),
                Err(_) => Provider::Local.title().to_string(),
            };
            (translated, provider)
        }
        Some(service) => (
            service.translate(trimmed, &source, &target)?,
            // «Своя служба» в подписи под переводом ничего не говорит —
            // показываем то имя, которое человек ей дал.
            service.endpoint.title.clone(),
        ),
    };

    Ok(TranslationResult {
        text: translated,
        provider,
        source,
        target,
        characters: trimmed.chars().count() as u32,
        elapsed_ms: timer.ms(),
    })
}

/// Проверяет, что выбранная служба готова работать, — до того, как пользователь
/// запустит перевод сотни страниц и упрётся в отсутствующий ключ.
pub fn check_ready(config: &TranslationConfig) -> AppResult<()> {
    if config.provider != Provider::Local {
        // Связь здесь не проверяется: для этого есть своя кнопка в окне
        // подключения, а лишний запрос перед сотней страниц только затянул бы
        // старт. Важно другое — что служба выбрана, существует и с ключом.
        Service::resolve(config)?;
        return Ok(());
    }
    // Локальная модель — тоже нейросеть, и при выключенном ИИ её не будет.
    if !crate::ai::enabled() {
        return Err(crate::ai::disabled());
    }
    let source = nmt::normalize_language(&config.source);
    let target = nmt::normalize_language(&config.target);
    // Выбрана конкретная модель — проверяем именно её, а не «хоть какую-то».
    if let Some(model) = config
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty() && *model != nmt::AUTO)
    {
        let known = nmt::engines(&source, &target)
            .into_iter()
            .find(|engine| engine.id == model)
            .or_else(|| {
                // Язык оригинала ещё неизвестен: модель ищем по каталогу целиком.
                nmt::engines("en", &target)
                    .into_iter()
                    .find(|engine| engine.id == model)
            });
        let Some(engine) = known else {
            return Err(AppError::ToolMissing(format!(
                "локальной модели «{model}» нет. Выберите модель в «Модели и службы ИИ»."
            )));
        };
        if !engine.ready {
            return Err(AppError::ToolMissing(engine.hint.clone()));
        }
        return Ok(());
    }
    if source == "auto" {
        // Направление станет известно только по тексту; проверяем обе
        // подходящие пары — хоть одна должна быть загружена.
        let any = nmt::pairs()
            .iter()
            .any(|pair| pair.target == target && nmt::is_ready(&pair.source, &pair.target))
            || nmt::multilingual_ready_for(&target);
        if !any {
            return Err(AppError::ToolMissing(format!(
                "локальная модель перевода на язык «{target}». Загрузите её в «Модели и \
                 службы ИИ» или подключите облачную службу."
            )));
        }
        return Ok(());
    }
    if !nmt::is_ready(&source, &target) {
        return Err(AppError::ToolMissing(format!(
            "локальная модель перевода {source}→{target}. Загрузите её в «Модели и службы \
             ИИ» или подключите облачную службу."
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Перевод документа
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTranslationOptions {
    #[serde(default)]
    pub config: TranslationConfig,
    #[serde(default)]
    pub pages: Option<String>,
    /// Пределы вписывания: трекинг, масштаб, кегль, выход в поля.
    ///
    /// Вместо прежнего единственного `min_font_scale` с умолчанием 0,75:
    /// теперь кегль — третья уступка из трёх, и предел у него — 12 %.
    /// Интерфейс может прислать лишь часть полей, остальное доберут
    /// умолчания.
    #[serde(default)]
    pub fit: FitLimits,
    /// Не трогать абзацы мельче этого числа символов (колонтитулы, номера).
    #[serde(default = "default_min_chars")]
    pub min_characters: u32,
}

fn default_min_chars() -> u32 {
    3
}

impl Default for DocumentTranslationOptions {
    fn default() -> Self {
        DocumentTranslationOptions {
            config: TranslationConfig::default(),
            pages: None,
            fit: FitLimits::default(),
            min_characters: default_min_chars(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockReport {
    pub page: u32,
    pub original: String,
    pub translated: String,
    pub skipped: bool,
    pub reason: Option<String>,
    /// Перевод не поместился в рамку даже после сжатия и выхода в поля.
    pub overflow: bool,
    /// До какой уступки дошли. У пропущенных абзацев пусто.
    pub stage: Option<FitStage>,
    /// Кегль относительно оригинала.
    pub font_scale: f32,
    /// Горизонтальный масштаб долей.
    pub horizontal: f32,
    /// На сколько пунктов абзац вышел в поля.
    pub expanded_by: f32,
}

impl BlockReport {
    /// Абзац, до вписывания которого дело не дошло.
    fn untouched(block: &TextBlock, reason: Option<String>) -> BlockReport {
        BlockReport {
            page: block.page,
            original: block.plain(),
            translated: String::new(),
            skipped: true,
            reason,
            overflow: false,
            stage: None,
            font_scale: 1.0,
            horizontal: 1.0,
            expanded_by: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTranslationReport {
    pub outcome: OpOutcome,
    pub blocks: Vec<BlockReport>,
    pub translated_blocks: u32,
    pub skipped_blocks: u32,
    pub overflow_blocks: u32,
    /// Сколько абзацев вышло в поля — уложились, но шире оригинала.
    pub expanded_blocks: u32,
    pub source: String,
    pub target: String,
    /// Кто переводил: движок и модель. Пусто — переводила облачная служба,
    /// имя которой и так видно.
    pub engine: String,
    pub elapsed_ms: u64,
}

/// Готовый к отрисовке абзац.
struct Prepared {
    page: u32,
    /// Исходная рамка — по ней снимается оригинальный текст. План может
    /// быть шире, но снимать надо то, что было, а не то, что стало.
    rect: Rect,
    /// Ячейка таблицы или плашка, в которую вписан абзац: по её границам
    /// снимается весь текст ячейки, а не только рамка абзаца.
    cell: Option<Rect>,
    family: FontFamily,
    color: crate::ops::Rgb,
    /// Абзац идёт справа налево. Строка из его середины может начинаться
    /// латинским словом, и по ней самой направление не угадать.
    rtl: bool,
    /// Куда идут строки на странице. План — в системе строки, и на страницу
    /// его ставит матрица поворота (`layout::line_to_page`).
    direction: Direction,
    /// Выравнивание, с которым план считался: по нему строка ставится на
    /// место, когда прогоны начертания меняют её ширину.
    align: Align,
    plan: FitPlan,
    /// Прогоны перевода со своим начертанием или цветом.
    runs: Vec<StyledRun>,
}

/// Чем кусок перевода отличается от абзаца: начертание, цвет, кегль и подъём.
#[derive(Debug, Clone, Copy)]
struct RunStyle {
    family: FontFamily,
    color: crate::ops::Rgb,
    /// Кегль куска в долях кегля абзаца: у индекса — меньше единицы.
    scale: f32,
    /// Подъём базовой линии в долях кегля абзаца: у верхнего индекса — вверх,
    /// у нижнего — вниз.
    rise: f32,
}

impl RunStyle {
    /// Обычный текст абзаца: его начертание и цвет, кегль и базовая линия.
    fn of(family: FontFamily, color: crate::ops::Rgb) -> Self {
        RunStyle {
            family,
            color,
            scale: 1.0,
            rise: 0.0,
        }
    }

    /// Тот же кусок: начертание, цвет, кегль и подъём совпадают.
    fn same_as(&self, other: &RunStyle) -> bool {
        self.family == other.family
            && same_color(self.color, other.color)
            && (self.scale - other.scale).abs() < 0.01
            && (self.rise - other.rise).abs() < 0.01
    }
}

/// Прогон перевода со своим начертанием, цветом, кеглем или подъёмом.
/// Границы — в символах текста перевода.
#[derive(Debug, Clone, Copy)]
struct StyledRun {
    from: usize,
    to: usize,
    style: RunStyle,
}
/// Метка фрагмента `{vN}` в позиции `at`: её конец и номер.
fn marker_at(chars: &[char], at: usize) -> Option<(usize, usize)> {
    if chars.get(at) != Some(&'{') || chars.get(at + 1) != Some(&'v') {
        return None;
    }
    let mut index = at + 2;
    let mut number = 0usize;
    while let Some(digit) = chars.get(index).and_then(|ch| ch.to_digit(10)) {
        number = number * 10 + digit as usize;
        index += 1;
    }
    (index > at + 2 && chars.get(index) == Some(&'}')).then_some((index + 1, number))
}

/// Подтягивает границы прогона к словам: середина слова — не граница.
///
/// Пропорциональный перенос границ с оригинала на перевод ошибается на
/// знак-другой, и граница часто попадает на пробел рядом с нужным словом.
/// Начало прогона, попавшее на пробел, сдвигается вперёд — к началу
/// следующего слова: иначе начертание уехало бы в предыдущее слово. Конец
/// прогона, попавший внутрь слова или на его начало, сдвигается вперёд — к
/// концу слова. Середина слова подтягивается к его краю целиком, сколько бы
/// знаков ни осталось: ограничение в четыре знака оставляло границу внутри
/// слова.
fn snap_to_words(chars: &[char], from: usize, to: usize) -> (usize, usize) {
    let mut start = from.min(chars.len());
    // Середина слова — к его началу.
    while start > 0
        && !chars[start - 1].is_whitespace()
        && chars.get(start).is_some_and(|ch| !ch.is_whitespace())
    {
        start -= 1;
    }
    // Пробел — к началу следующего слова.
    while chars.get(start).is_some_and(|ch| ch.is_whitespace()) {
        start += 1;
    }

    let mut end = to.min(chars.len());
    // Середина слова и начало слова — к его концу.
    while chars.get(end).is_some_and(|ch| !ch.is_whitespace()) {
        end += 1;
    }
    (start, end.max(start))
}

/// Возвращает фрагменты (формулы, индексы) на их места в переводе и
/// запоминает, каким начертанием и цветом рисовать каждый кусок.
///
/// Прогоны оригинала переносятся на перевод пропорционально: переводчик
/// меняет длину строки, и точных границ у него не спросить. Фрагменты
/// возвращаются со своим начертанием — индекс не должен стать обычным
/// текстом, а формула — набраться шрифтом абзаца.
fn styled_translation(translated: &str, block: &TextBlock) -> (String, Vec<StyledRun>) {
    let source: Vec<char> = block.text.chars().collect();
    let target: Vec<char> = translated.chars().collect();

    let mut runs: Vec<StyledRun> = Vec::new();
    if !source.is_empty() {
        let scale = target.len() as f64 / source.len() as f64;
        for run in &block.styles {
            let from = (run.from as f64 * scale).round() as usize;
            let to = (run.to as f64 * scale).round() as usize;
            let (from, to) = snap_to_words(&target, from, to);
            if from < to {
                runs.push(StyledRun {
                    from,
                    to,
                    style: RunStyle::of(run.family, run.color),
                });
            }
        }
    }

    // Кегль и подъём фрагмента — в долях кегля абзаца: каскад может сжать
    // абзац, а индекс обязан остаться относительно него мельче и выше.
    let body = block.font_size.max(0.1);
    let style_of = |fragment: &layout::InlineFragment| RunStyle {
        family: fragment.family,
        color: fragment.color,
        scale: (fragment.size / body).clamp(0.3, 2.0),
        rise: (fragment.rise / body).clamp(-1.0, 1.0),
    };

    let mut out: Vec<char> = Vec::with_capacity(target.len());
    let mut marks: Vec<Option<RunStyle>> = Vec::with_capacity(target.len());
    let mut present = vec![false; block.fragments.len()];
    let mut index = 0;
    while index < target.len() {
        if let Some((end, number)) = marker_at(&target, index) {
            if let Some(fragment) = block.fragments.get(number) {
                present[number] = true;
                let style = style_of(fragment);
                for ch in fragment.text.chars() {
                    out.push(ch);
                    marks.push(Some(style));
                }
                index = end;
                continue;
            }
        }
        let style = runs
            .iter()
            .find(|run| index >= run.from && index < run.to)
            .map(|run| run.style);
        out.push(target[index]);
        marks.push(style);
        index += 1;
    }

    // Служба перевода потеряла метку — дописываем фрагмент в конец, чтобы
    // содержимое не пропало вовсе.
    for (number, fragment) in block.fragments.iter().enumerate() {
        if present[number] {
            continue;
        }
        let style = style_of(fragment);
        for ch in fragment.text.chars() {
            out.push(ch);
            marks.push(Some(style));
        }
    }

    // Одинаковые подряд метки склеиваются в прогоны.
    let mut styled: Vec<StyledRun> = Vec::new();
    let mut start = 0;
    while start < marks.len() {
        let Some(style) = marks[start] else {
            start += 1;
            continue;
        };
        let mut end = start + 1;
        while end < marks.len() && marks[end].is_some_and(|other| other.same_as(&style)) {
            end += 1;
        }
        styled.push(StyledRun {
            from: start,
            to: end,
            style,
        });
        start = end;
    }
    (out.into_iter().collect(), styled)
}
/// Что сейчас происходит с переводом документа — для полосы хода.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranslationPhase {
    /// Локальный сервер поднимает модель в память. Бывает минутами, и окно
    /// обязано сказать об этом прямо, а не показывать застывшую на нуле полосу.
    WarmingUp,
    Translating,
}

/// Ход перевода: чем занят переводчик, где он и кто переводит.
#[derive(Debug, Clone)]
pub struct Progress {
    pub phase: TranslationPhase,
    /// Сколько абзацев переведено.
    pub done: u32,
    /// Сколько абзацев всего.
    pub total: u32,
    /// Страница, на которой идёт перевод: 0 — страница неизвестна.
    pub page: u32,
    /// Кто переводит: движок и модель.
    pub engine: Option<String>,
}

/// Выгружает модель с локального сервера, если перевод шёл через него.
///
/// Для одиночного перевода фрагмента: там задание — это один запрос, и
/// выгрузка после него и есть «по окончании задания».
pub fn release_model(config: &TranslationConfig) {
    if config.provider != Provider::Custom {
        return;
    }
    if let Ok(endpoint) = custom_endpoint(config) {
        if local::is_local_model_server(&endpoint) {
            local::evict(&endpoint);
        }
    }
}

/// Сколько отказов подряд в начале документа означает «служба не работает».
const FAILURES_BEFORE_GIVING_UP: usize = 3;

/// Переводит документ, сохраняя вёрстку.
pub fn translate_document(
    source: &SourceRef,
    options: &DocumentTranslationOptions,
    output: &Path,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> AppResult<DocumentTranslationReport> {
    check_ready(&options.config)?;
    // Служба разрешается один раз на документ: реестр с диска и ключ из DPAPI
    // на каждый абзац — это сотни лишних обращений на книге.
    let service = Service::resolve(&options.config)?;
    let translator = |text: &str, config: &TranslationConfig| translate_with(text, config, service.as_ref());
    // Локальная модель умеет брать несколько абзацев за один заход: движок
    // Firefox Translations раскладывает их по потокам, и перевод абзаца от
    // соседей не зависит. Облачной службе пачка не нужна: там один запрос на
    // абзац. Кроме LibreTranslate — он массив строк берёт и отдаёт сам.
    let batch_translator: Option<
        &(dyn Fn(&[&str], &TranslationConfig) -> AppResult<Vec<String>> + Sync),
    > = match options.config.provider {
        Provider::Local => Some(&|texts: &[&str], config: &TranslationConfig| {
            let owned: Vec<String> = texts.iter().map(|text| text.to_string()).collect();
            nmt::translate_batch(&owned, &config.source, &config.target, config.model.as_deref())
        }),
        Provider::Custom => match service.as_ref() {
            Some(service)
                if matches!(
                    service.endpoint.dialect,
                    EndpointDialect::LibreTranslate | EndpointDialect::DeepL
                ) =>
            {
                Some(&|texts: &[&str], config: &TranslationConfig| {
                    service.translate_batch(texts, &config.source, &config.target)
                })
            }
            _ => None,
        },
        _ => None,
    };
    translate_document_with(
        source,
        options,
        output,
        cancel,
        progress,
        &translator,
        batch_translator,
    )
}

/// Что случилось с одним абзацем.
enum Paragraph {
    /// Перевод получен: текст и прогоны начертания.
    Translated(String, Vec<StyledRun>),
    /// Служба ответила пустотой: абзац останется как был.
    Empty,
    /// Отказ с объяснением.
    Failed(String),
}

/// Сколько абзацев переводить одновременно при такой настройке.
///
/// У своей службы диалект лежит в реестре, у встроенных — в самом
/// перечислении провайдеров. Служба без ключа определена по диалекту, иначе
/// по настройке не узнать, что она за.
fn workers_for(config: &TranslationConfig) -> usize {
    let dialect = match config.provider {
        Provider::Local => None,
        Provider::Custom => custom_endpoint(config)
            .ok()
            .map(|endpoint| endpoint.dialect),
        other => other.dialect(),
    };
    dialect
        .map(|dialect| dialect.concurrency())
        .unwrap_or(1)
}

/// То же, но с переводчиком, переданным снаружи.
///
/// Нужно тестам: вёрстку перевода иначе не проверить без службы перевода —
/// облачной с ключом или локальной модели в сотню мегабайт. Подставной
/// переводчик возвращает заведомо длинный текст, и сквозной тест смотрит,
/// как каскад уложил его на страницу.
///
/// `batch_translator` — переводчик, умеющий взять несколько абзацев сразу.
/// Локальная модель переводит пачкой за один проход, и это в разы быстрее,
/// чем по одному абзацу; у облачной службы такого нет, и тогда её работает
/// обычный `translator`.
pub fn translate_document_with(
    source: &SourceRef,
    options: &DocumentTranslationOptions,
    output: &Path,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
    translator: &(dyn Fn(&str, &TranslationConfig) -> AppResult<TranslationResult> + Sync),
    batch_translator: Option<&(dyn Fn(&[&str], &TranslationConfig) -> AppResult<Vec<String>> + Sync)>,
) -> AppResult<DocumentTranslationReport> {
    let timer = Timer::start();
    let input = source.as_path();

    // --- Шаг 1: разбор вёрстки ---
    //
    // Заодно собираем занятые места на страницах: PDFium уже открыт, а
    // вписывание, которому они нужны, идёт раньше снятия текста.
    let (blocks, page_count, mut obstacles) = {
        let document = crate::pdfium_engine::open(&input, source.password())?;
        let total = document.pages().len() as u32;
        let spec = options.pages.clone().unwrap_or_default();
        let targets = util::parse_page_ranges(&spec, total)?;

        // Регионы страниц — таблицы и плашки по заливкам потока содержимого.
        // PDFium ни клипа, ни цвета заливки не отдаёт, поэтому поток читается
        // своим разбором. Не прочитался — регионов не будет, а перевод
        // останется прежним.
        let regions: HashMap<u32, Vec<Region>> = {
            let doc = pdfdoc::load(&input, source.password()).ok();
            let ids = doc.as_ref().map(pdfdoc::page_ids).unwrap_or_default();
            targets
                .iter()
                .filter_map(|number| {
                    let id = ids.get((*number - 1) as usize).copied()?;
                    Some((*number, regions::page_regions(doc.as_ref()?, id)))
                })
                .collect()
        };

        let mut blocks: Vec<TextBlock> = Vec::new();
        let mut obstacles: HashMap<u32, PageObstacles> = HashMap::new();
        for number in &targets {
            let page = document.pages().get((*number - 1) as i32)?;
            let found = regions.get(number).map(Vec::as_slice).unwrap_or(&[]);
            let page_blocks = layout::extract_page_in(&page, *number, found)?;
            obstacles.insert(*number, page_obstacles(&page, *number, &page_blocks));
            blocks.extend(page_blocks);
        }
        (blocks, total, obstacles)
    };

    if blocks.is_empty() {
        return Err(AppError::msg(
            "На выбранных страницах нет текстового слоя. Сначала распознайте документ.",
        ));
    }

    // --- Шаг 2: перевод ---
    let sample: String = blocks
        .iter()
        .filter(|b| b.translatable)
        .map(|b| b.plain())
        .take(20)
        .collect::<Vec<_>>()
        .join(" ");
    let detected_source = options.config.resolved_source(&sample);
    let target = nmt::normalize_language(&options.config.target);

    let mut config = options.config.clone();
    // Направление фиксируем один раз по всему документу: определять язык
    // заново на каждом абзаце — значит получить страницу, где половина
    // переведена, а половина нет.
    config.source = detected_source.clone();

    // Кто переводит: движок и модель. Человек должен видеть это и в отчёте,
    // и в ходе работы, иначе «локальная модель» остаётся пустым словом.
    let engine_name = match config.provider {
        Provider::Local => nmt::resolve(&detected_source, &target, config.model.as_deref())
            .ok()
            .map(|engine| format!("{} — {}", engine.engine, engine.model)),
        _ => None,
    };

    let translatable: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| {
            b.translatable && b.plain().chars().count() >= options.min_characters as usize
        })
        .map(|(index, _)| index)
        .collect();

    let total_work = translatable.len() as u32;

    // Локальный сервер: прогрев до первого абзаца и выгрузка после
    // последнего. Страж выгрузит модель и при отмене, и при ошибке.
    let eviction = match (config.provider, custom_endpoint(&config)) {
        (Provider::Custom, Ok(endpoint)) if local::is_local_model_server(&endpoint) => {
            progress(Progress {
                phase: TranslationPhase::WarmingUp,
                done: 0,
                total: total_work,
                page: 0,
                engine: engine_name.clone(),
            });
            local::warm_up(&endpoint)?;
            EvictOnDrop::new(endpoint)
        }
        _ => EvictOnDrop::none(),
    };

    let mut translations: HashMap<usize, (String, Vec<StyledRun>)> = HashMap::new();
    let mut reports: Vec<BlockReport> = Vec::new();
    // Первая причина отказа — её человек и увидит, если не выйдет ничего.
    let mut first_failure: Option<String> = None;

    // Абзацы идут пачками: по одному служба без ключа съела бы на документ
    // минуты, пачками — секунды. Размер пачки задаёт диалект: у квотируемых
    // служб и у локальной модели он один.
    let workers = workers_for(&options.config);
    let pool = if workers > 1 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .ok()
    } else {
        None
    };

    // Пачечный переводчик заменяет и размер пачки, и её содержимое: он сам
    // решает, сколько абзацев взять за один проход модели.
    let chunk = match batch_translator {
        Some(_) => nmt::BATCH,
        None => workers.max(1),
    };

    let mut done = 0u32;
    // Отказы подряд и пустые ответы: по ним в отчёте будет видно, что
    // переведено не всё.
    let mut failed = 0usize;
    let mut failed_total = 0usize;
    let mut empty = 0usize;
    // Перевод остановлен на середине: служба перестала отвечать.
    let mut stopped_early = false;
    use rayon::prelude::*;
    'pages: for batch in translatable.chunks(chunk) {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Перевод остановлен"));
        }

        // Один и тот же абзац читают разные потоки, а пишет в карту только
        // главный поток — так карта остаётся целой без замка.
        let translate_one = |index: &usize| -> Paragraph {
            let block = &blocks[*index];
            match translator(&block.text, &config) {
                Ok(result) if !result.text.trim().is_empty() => {
                    let (text, runs) = styled_translation(&result.text, block);
                    Paragraph::Translated(text, runs)
                }
                Ok(_) => Paragraph::Empty,
                Err(error) => Paragraph::Failed(error.to_string()),
            }
        };
        let outcomes: Vec<Paragraph> = match batch_translator {
            Some(translate_batch) => {
                let texts: Vec<&str> = batch
                    .iter()
                    .map(|index| blocks[*index].text.as_str())
                    .collect();
                match translate_batch(&texts, &config) {
                    Ok(translated) => translated
                        .into_iter()
                        .zip(batch.iter())
                        .map(|(text, index)| {
                            let block = &blocks[*index];
                            if text.trim().is_empty() {
                                Paragraph::Empty
                            } else {
                                let (text, runs) = styled_translation(&text, block);
                                Paragraph::Translated(text, runs)
                            }
                        })
                        .collect(),
                    // Отказ на пачку — отказ на все абзацы пачки: модель
                    // не справилась, а не один абзац оказался особенным.
                    Err(error) => batch
                        .iter()
                        .map(|_| Paragraph::Failed(error.to_string()))
                        .collect(),
                }
            }
            None => match &pool {
                Some(pool) => pool.install(|| batch.par_iter().map(translate_one).collect()),
                None => batch.iter().map(translate_one).collect(),
            },
        };

        for (offset, outcome) in outcomes.into_iter().enumerate() {
            let index = batch[offset];
            let block = &blocks[index];
            match outcome {
                Paragraph::Translated(text, runs) => {
                    translations.insert(index, (text, runs));
                    failed = 0;
                }
                // Пустой перевод — тоже отказ: служба ответила, но перевода
                // не дала. Если считать его успехом, защита «три отказа
                // подряд» не срабатывает, и документ на сотни абзацев
                // прогоняется сотнями запросов впустую.
                Paragraph::Empty => {
                    empty += 1;
                    failed += 1;
                }
                Paragraph::Failed(reason) => {
                    // Один неудавшийся абзац не должен губить весь документ:
                    // оставляем оригинал и пишем причину в отчёт. Но отказов
                    // должно быть видно и в счётчике — иначе документ выглядит
                    // переведённым, а половина абзацев осталась на своём языке.
                    first_failure.get_or_insert_with(|| reason.clone());
                    failed += 1;
                    failed_total += 1;
                    reports.push(BlockReport::untouched(block, Some(reason)));
                }
            }
            done += 1;
            progress(Progress {
                phase: TranslationPhase::Translating,
                done,
                total: total_work,
                page: block.page,
                engine: engine_name.clone(),
            });
        }

        // Три отказа подряд с самого начала — это не абзацы, а служба:
        // неверный ключ, нет прав, нет сети. Долбить её оставшимися сотнями
        // абзацев незачем — каждый получит тот же отказ, а облачная служба ещё
        // и сочтёт это за частые запросы.
        //
        // Проверка после пачки, а не после каждого абзаца: в пачке успешные
        // и неуспешные идут вперемешку, и оборвать её на третьем отказе
        // означало бы выбросить вместе с ним и удавшиеся переводы.
        if translations.is_empty() && reports.len() >= FAILURES_BEFORE_GIVING_UP {
            break 'pages;
        }
        // Служба перестала отвечать посреди документа: две подряд пустые
        // пачки — это не «плохой абзац», а отказ. Дальше пойдут такие же
        // отказы, и облачная служба ещё и посчитает их за частые запросы.
        // Останавливаемся и говорим об этом прямо.
        if failed >= chunk * 2 {
            stopped_early = true;
            break 'pages;
        }
    }
    progress(Progress {
        phase: TranslationPhase::Translating,
        done: total_work,
        total: total_work,
        page: 0,
        engine: engine_name.clone(),
    });
    // Модель больше не нужна: вписывание и отрисовка обходятся без неё, и
    // держать гигабайты до конца задания незачем.
    drop(eviction);

    if translations.is_empty() {
        // Причина обязана дойти до человека. Прежнее «проверьте настройки»
        // оставляло гадать, что именно: ключ, права, адрес или сеть.
        return Err(AppError::msg(match first_failure {
            Some(reason) => format!("Перевести не удалось: {reason}"),
            None => "Служба вернула пустой перевод для всех абзацев — проверьте                      выбранную модель или язык"
                .to_string(),
        }));
    }

    // --- Шаг 3: подгонка под рамки ---
    // Шрифт — по языку перевода: у Arial и Times нет иероглифов, и китайский
    // перевод вышел бы рядами пустых прямоугольников. Язык не назван
    // иероглифическим — смотрим на сам перевод.
    let writing = match Writing::of_language(&options.config.target) {
        Writing::Common => Writing::of_text(&translations.values().map(|(text, _)| text.as_str()).collect::<String>()),
        writing => writing,
    };
    // Шрифты — по тем семействам, что встретились в абзацах и прогонах.
    let mut fonts: HashMap<FontFamily, TextFont> = HashMap::new();

    // Порядок чтения, а не порядок словаря: от него зависит, кто первым займёт
    // общий промежуток между колонками.
    let mut order: Vec<usize> = translations.keys().copied().collect();
    order.sort_unstable();

    let mut prepared: Vec<Prepared> = Vec::new();
    let mut overflow_count = 0u32;
    let mut expanded_count = 0u32;
    for index in order {
        let (text, runs) = &translations[&index];
        let block = &blocks[index];

        // Ячейка таблицы или плашка: перевод вписывается в её рамку и за её
        // края не выходит — ни в поля, ни в соседнюю ячейку.
        let inside = block.cell.is_some();
        let cell_limits = FitLimits {
            allow_overflow: false,
            ..options.fit.clone()
        };
        let limits = if inside { &cell_limits } else { &options.fit };

        for family in std::iter::once(block.family).chain(runs.iter().map(|run| run.style.family)) {
            fonts
                .entry(family)
                .or_insert_with(|| TextFont::load_for(family, writing));
        }
        let font = &fonts[&block.family];

        // Вписывание идёт в системе строки абзаца: у подписи, повёрнутой на
        // четверть, ширина — вдоль листа, и соседи поворачиваются вместе с ней.
        let mut frame = Frame::from(block);
        if let Some(cell) = block.cell {
            frame.rect = cell.content(block.direction);
        }
        let room = if inside {
            FreeSpace::NONE
        } else {
            obstacles
                .get(&block.page)
                .map(|page| {
                    typeset::free_space(frame.rect, block.leading, &page.in_line_space(block.direction), limits)
                })
                .unwrap_or(FreeSpace::NONE)
        };
        // Абзац справа налево начинается у правого края и растёт влево, в
        // какую бы сторону ни был выровнен оригинал.
        let rtl = textfont::is_rtl(text);
        if rtl && matches!(frame.align, Align::Left | Align::Justify) {
            frame.align = Align::Right;
        }
        let plan = typeset::plan(text, &frame, font, limits, room);
        if let Some(page) = obstacles.get_mut(&block.page) {
            // Занятое на странице — в её собственных координатах.
            page.claim(block.rect, block.direction.from_line_space(plan.rect));
        }

        match plan.stage {
            FitStage::Failed => overflow_count += 1,
            FitStage::Overflow => expanded_count += 1,
            _ => {}
        }
        reports.push(BlockReport {
            page: block.page,
            original: block.plain(),
            translated: text.clone(),
            skipped: false,
            reason: None,
            overflow: !plan.fits(),
            stage: Some(plan.stage),
            font_scale: plan.font_scale,
            horizontal: plan.horizontal,
            expanded_by: plan.expanded_by,
        });
        prepared.push(Prepared {
            page: block.page,
            rect: block.rect,
            cell: block.cell.map(|cell| cell.rect),
            family: block.family,
            color: block.color,
            rtl,
            direction: block.direction,
            align: frame.align,
            plan,
            runs: runs.clone(),
        });
    }

    for block in &blocks {
        if !block.translatable {
            reports.push(BlockReport::untouched(
                block,
                block.skip_reason.map(|r| r.to_string()),
            ));
        }
    }

    // --- Шаг 4: снимаем оригинальный текст ---
    let staging = util::scratch_dir("translate")?;
    let stripped = staging.join("stripped.pdf");
    let zones: HashMap<u32, Vec<Rect>> = prepared.iter().fold(HashMap::new(), |mut map, item| {
        map.entry(item.page).or_default().push(item.rect);
        map
    });
    // Ячейки таблиц: текстовый объект может идти через несколько ячеек, и
    // снимать его надо целиком, а не по одной рамке абзаца.
    let cells: HashMap<u32, Vec<Rect>> = prepared
        .iter()
        .filter_map(|item| item.cell.map(|cell| (item.page, cell)))
        .fold(HashMap::new(), |mut map, (page, cell)| {
            map.entry(page).or_default().push(cell);
            map
        });
    let protected_by_engine =
        strip_text(&input, source.password(), &zones, &cells, &stripped, cancel)?;

    // --- Шаг 5: рисуем перевод ---
    let result = draw_translation(
        &stripped,
        &input,
        source.password(),
        &prepared,
        &mut fonts,
        output,
        cancel,
    );
    let _ = std::fs::remove_dir_all(&staging);
    result?;

    let translated_blocks = prepared.len() as u32;
    let skipped_blocks = reports.iter().filter(|r| r.skipped).count() as u32;

    let mut outcome = OpOutcome::single(output, page_count, timer.ms())
        .note(format!("Переведено абзацев: {translated_blocks}"));
    if protected_by_engine {
        outcome = outcome.note(crate::ops::NOTE_PROTECTION_BY_ENGINE);
    }
    if failed_total > 0 {
        // Отказ должен быть виден в итоге, а не только в разборе по абзацам:
        // иначе документ выглядит переведённым, хотя часть абзацев осталась
        // на языке оригинала.
        outcome = outcome.note(format!(
            "Не переведено абзацев: {failed_total} — переводчик отказался{}",
            match &first_failure {
                Some(reason) => format!(" ({reason})"),
                None => String::new(),
            }
        ));
    }
    if empty > 0 {
        outcome = outcome.note(format!("Служба вернула пустой перевод: {empty}"));
    }
    if stopped_early {
        outcome = outcome.note(
            "Перевод остановлен: служба перестала отвечать. Абзацы после этого места \
             остались на языке оригинала."
                .to_string(),
        );
    }
    if expanded_count > 0 {
        outcome = outcome.note(format!(
            "Вышли в пустые поля, чтобы уложиться: {expanded_count}"
        ));
    }
    if overflow_count > 0 {
        outcome = outcome.note(format!(
            "Не поместилось даже со сжатием и выходом в поля: {overflow_count} — \
             текст выходит за края"
        ));
    }

    Ok(DocumentTranslationReport {
        outcome,
        blocks: reports,
        translated_blocks,
        skipped_blocks,
        overflow_blocks: overflow_count,
        expanded_blocks: expanded_count,
        source: detected_source,
        target,
        engine: engine_name.clone().unwrap_or_default(),
        elapsed_ms: timer.ms(),
    })
}

/// Всё, что занято на странице, — для выхода перевода в поля.
///
/// Текстовые объекты сюда не идут: их место уже описано абзацами разбора, и
/// рамка абзаца точнее россыпи кусков строк. Всё остальное — картинки,
/// линейки, заливки, формы — идёт габаритами. Подложки во весь лист попадут
/// сюда же, но [`typeset::free_space`] их отбрасывает: объект, охватывающий
/// абзац целиком, соседом не считается.
///
/// Граница листа — `CropBox`: всё, что за ним, на экране не видно. Если
/// движку не удалось прочитать ни его, ни `MediaBox`, расширяться разрешаем
/// только в пределах уже занятого текстом — это заведомо на листе.
fn page_obstacles(page: &PdfPage, number: u32, blocks: &[TextBlock]) -> PageObstacles {
    let boundaries = page.boundaries();
    let media = boundaries
        .crop()
        .or_else(|_| boundaries.media())
        .map(|boundary| {
            let bounds = boundary.bounds;
            Rect::new(
                bounds.left().value,
                bounds.bottom().value,
                bounds.right().value,
                bounds.top().value,
            )
        })
        .unwrap_or_else(|_| {
            blocks
                .iter()
                .map(|block| block.rect)
                .reduce(|a, b| Rect::new(a.x0.min(b.x0), a.y0.min(b.y0), a.x1.max(b.x1), a.y1.max(b.y1)))
                .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0))
        });

    let mut items: Vec<Rect> = blocks.iter().map(|block| block.rect).collect();
    for object in page.objects().iter() {
        if object.object_type() == PdfPageObjectType::Text {
            continue;
        }
        if let Ok(bounds) = object.bounds() {
            items.push(quad_to_rect(bounds));
        }
    }
    PageObstacles::new(number, media, items)
}

/// Убирает со страниц текстовые объекты, попавшие в переводимые абзацы.
///
/// Отмена проверяется на каждой странице: снятие текста на книге идёт
/// минутами, и кнопка «Стоп» должна останавливать работу сразу, а не после
/// всех страниц.
/// Пересекает ли оператор границу двух потоков страницы.
fn is_split(bytes: &[u8], bounds: &[usize]) -> bool {
    let Ok(ops) = crate::editor::tokens::parse_ops(bytes) else {
        // Склеенный поток не разбирается — значит, по отдельности потоки
        // движок тем более не разберёт.
        return true;
    };
    ops.iter()
        .any(|op| bounds.iter().any(|bound| op.span.start < *bound && *bound < op.span.end))
}

/// Склеивает потоки страниц, разрезанных посреди оператора.
///
/// PDFium разбирает потоки страницы по одному. Если файл разрезан посреди
/// оператора (массив `TJ` лежит в одном потоке, а сам оператор — в следующем),
/// такой поток движок не разбирает на объекты и оставляет в выходном файле байт
/// в байт: текст в нём снять нельзя, и он остаётся на странице под переводом.
/// Склейка возвращает потоку исходный вид, и движок разбирает страницу целиком.
///
/// Байты склеиваются без разделителя: пробел внутри строки или массива изменил
/// бы содержимое, а потоки страницы по спецификации — один поток (32000-1,
/// 7.8.2). Возвращает `None`, когда склеивать нечего — тогда страницы идут
/// движку как есть.
fn join_split_pages(input: &Path, password: Option<&str>, numbers: &[u32]) -> Option<Vec<u8>> {
    let mut doc = pdfdoc::load(input, password).ok()?;
    let pages = pdfdoc::page_ids(&doc);
    let mut joined = false;

    for &number in numbers {
        let Some(index) = number.checked_sub(1).map(|index| index as usize) else {
            continue;
        };
        let Some(page_id) = pages.get(index).copied() else {
            continue;
        };
        let ids = repair::page_stream_ids(&doc, page_id);
        if ids.len() < 2 {
            continue;
        }
        let mut parts: Vec<Vec<u8>> = Vec::with_capacity(ids.len());
        for id in &ids {
            let Ok(Object::Stream(stream)) = doc.get_object(*id) else {
                break;
            };
            let Some((bytes, _)) = repair::stream_bytes(&doc, stream) else {
                break;
            };
            parts.push(bytes);
        }
        if parts.len() != ids.len() {
            continue;
        }

        let mut bounds = Vec::with_capacity(parts.len());
        let mut bytes = Vec::new();
        for part in &parts {
            bytes.extend_from_slice(part);
            bounds.push(bytes.len());
        }
        if !is_split(&bytes, &bounds) {
            continue;
        }

        let stream = repair::compressed_stream(bytes).ok()?;
        let new_id = doc.add_object(Object::Stream(stream));
        doc.get_dictionary_mut(page_id)
            .ok()?
            .set("Contents", Object::Reference(new_id));
        joined = true;
    }

    if !joined {
        return None;
    }
    let mut out = Vec::new();
    doc.save_to(&mut out).ok()?;
    Some(out)
}

fn strip_text(
    input: &Path,
    password: Option<&str>,
    zones: &HashMap<u32, Vec<Rect>>,
    cells: &HashMap<u32, Vec<Rect>>,
    output: &Path,
    cancel: &AtomicBool,
) -> AppResult<bool> {
    // Потоки, разрезанные посреди оператора, движок не разбирает — склеиваем их
    // заранее, иначе текст в них снять нельзя. Склеенный документ собирается в
    // памяти: временный файл рядом с исходником не нужен.
    let numbers: Vec<u32> = zones.keys().copied().collect();
    let document = match join_split_pages(input, password, &numbers) {
        Some(bytes) => crate::pdfium_engine::open_bytes(bytes)
            .or_else(|_| crate::pdfium_engine::open(input, password))?,
        None => crate::pdfium_engine::open(input, password)?,
    };
    let page_count = document.pages().len() as u32;

    for (number, rects) in zones {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Перевод остановлен"));
        }
        if *number == 0 || *number > page_count {
            continue;
        }
        let cell_rects = cells.get(number).map(Vec::as_slice).unwrap_or(&[]);
        let mut page = document.pages().get((*number - 1) as i32)?;
        // Иначе движок перестраивает содержимое после каждого удаления — на
        // странице с сотней объектов это сотня лишних перестроений.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);

        let doomed: Vec<usize> = {
            let objects = page.objects();
            // Текстовая страница нужна только объектам, что задевают зону
            // краем: по знакам видно, где у них видимые чернила.
            let mut text_page: Option<PdfPageText> = None;
            objects
                .iter()
                .enumerate()
                .filter(|(_, object)| {
                    if object.object_type() != PdfPageObjectType::Text {
                        return false;
                    }
                    let Ok(bounds) = object.bounds() else {
                        return false;
                    };
                    let rect = quad_to_rect(bounds);
                    // Требуем именно попадания внутрь зоны, а не касания:
                    // текстовый объект соседнего абзаца нередко задевает рамку
                    // краем. У ячеек таблицы зоны складываются: объект, идущий
                    // через несколько ячеек, снимается целиком.
                    if rects.iter().any(|zone| covers(*zone, rect))
                        || covered_by(cell_rects, rect) >= 0.75
                    {
                        return true;
                    }
                    // Хвостовые пробелы раздувают границы объекта на всю
                    // страницу: у колонтитула «ESC Guidelines» + 250 пробелов
                    // рамка тянется до правого поля, а видимый текст лежит в
                    // зоне. По чернилам такой объект снимается целиком.
                    if !rects.iter().any(|zone| intersects(*zone, rect)) {
                        return false;
                    }
                    let Some(text_object) = object.as_text_object() else {
                        return false;
                    };
                    if text_page.is_none() {
                        text_page = page.text().ok();
                    }
                    let Some(text) = text_page.as_ref() else {
                        return false;
                    };
                    let Ok(chars) = text_object.chars(text) else {
                        return false;
                    };
                    let mut ink: Option<Rect> = None;
                    for ch in chars.iter() {
                        let Some(value) = ch.unicode_char() else {
                            continue;
                        };
                        if value.is_whitespace() {
                            continue;
                        }
                        let Ok(bounds) = ch.loose_bounds().or_else(|_| ch.tight_bounds())
                        else {
                            continue;
                        };
                        let char_rect = quad_to_rect(PdfQuadPoints::from_rect(&bounds));
                        ink = Some(match ink {
                            Some(previous) => Rect::new(
                                previous.x0.min(char_rect.x0),
                                previous.y0.min(char_rect.y0),
                                previous.x1.max(char_rect.x1),
                                previous.y1.max(char_rect.y1),
                            ),
                            None => char_rect,
                        });
                    }
                    match ink {
                        Some(ink) => rects.iter().any(|zone| mostly_inside(*zone, ink)),
                        None => false,
                    }
                })
                .map(|(index, _)| index)
                .collect()
        };

        // Удаление сдвигает индексы, поэтому идём с конца.
        for index in doomed.into_iter().rev() {
            detach_object(&mut page, index);
        }
        page.regenerate_content()?;
    }

    let protected = crate::ops::save_pdfium(&document, output)?;
    Ok(protected)
}

/// Лежит ли объект внутри зоны хотя бы на три четверти площади.
fn covers(zone: Rect, object: Rect) -> bool {
    if !intersects(zone, object) {
        return false;
    }
    let width = (zone.x1.min(object.x1) - zone.x0.max(object.x0)).max(0.0);
    let height = (zone.y1.min(object.y1) - zone.y0.max(object.y0)).max(0.0);
    let shared = width * height;
    let area = (object.width() * object.height()).max(0.01);
    shared / area >= 0.75
}

/// Лежит ли объект в зоне хотя бы наполовину — по наименьшей из площадей.
///
/// Зона абзаца собрана по тесным границам знаков, а чернила берутся по
/// свободным: те шире на весь интерлиньяж, и по высоте зона покрывает их
/// едва на две трети. Доля от площади чернил такой объект не проходит, хотя
/// его видимый текст лежит в зоне целиком; доля от меньшей из площадей —
/// проходит.
fn mostly_inside(zone: Rect, object: Rect) -> bool {
    if !intersects(zone, object) {
        return false;
    }
    let width = (zone.x1.min(object.x1) - zone.x0.max(object.x0)).max(0.0);
    let height = (zone.y1.min(object.y1) - zone.y0.max(object.y0)).max(0.0);
    let shared = width * height;
    let smallest = (zone.width() * zone.height())
        .min(object.width() * object.height())
        .max(0.01);
    shared / smallest >= 0.5
}

/// Доля площади объекта, лежащая в зонах. Зоны ячеек таблицы не
/// пересекаются, поэтому доли можно складывать.
fn covered_by(zones: &[Rect], object: Rect) -> f32 {
    let area = (object.width() * object.height()).max(0.01);
    let mut shared = 0.0;
    for zone in zones {
        let width = (zone.x1.min(object.x1) - zone.x0.max(object.x0)).max(0.0);
        let height = (zone.y1.min(object.y1) - zone.y0.max(object.y0)).max(0.0);
        shared += width * height;
    }
    shared / area
}

/// Отрезки строки: куски со своим оформлением и без него. Границы — в
/// символах строки.
fn line_segments(runs: &[StyledRun], offset: usize, length: usize) -> Vec<(usize, usize, Option<RunStyle>)> {
    let end = offset + length;
    let mut cuts: Vec<(usize, usize, RunStyle)> = runs
        .iter()
        .filter_map(|run| {
            let from = run.from.max(offset);
            let to = run.to.min(end);
            (from < to).then_some((from, to, run.style))
        })
        .collect();
    cuts.sort_by_key(|(from, _, _)| *from);

    let mut out = Vec::new();
    let mut at = offset;
    for (from, to, style) in cuts {
        let from = from.max(at);
        if from >= to {
            continue;
        }
        if from > at {
            out.push((at - offset, from - offset, None));
        }
        out.push((from - offset, to - offset, Some(style)));
        at = to;
    }
    if at < end {
        out.push((at - offset, end - offset, None));
    }
    if out.is_empty() {
        out.push((0, length, None));
    }
    out
}

/// Ширина, которую строка должна занять на странице.
///
/// У выключки по формату все строки, кроме последней, тянутся до края рамки:
/// так основной текст колонок сохраняет исходную выключку. У остальных
/// выключек строка занимает ровно столько, сколько насчитал каскад.
fn line_target(align: Align, line_width: f32, frame_width: f32, last: bool) -> f32 {
    match align {
        Align::Justify if !last => frame_width,
        _ => line_width,
    }
}

/// Насколько строку надо растянуть, чтобы она заняла отведённую ширину.
///
/// Пределы — десять процентов в обе стороны: дальше буквы либо слишком
/// широкие, либо слишком узкие. Строку, которая и так шире плана, сжимаем —
/// иначе она вылезла бы за рамку или в межколонник.
fn stretch_to(target: f32, natural: f32) -> f32 {
    if natural <= 0.0 {
        return 1.0;
    }
    (target / natural).clamp(0.9, 1.1)
}

/// Кегль куска и его базовая линия: индекс мельче абзаца и стоит выше строки.
fn piece_metrics(font_size: f32, baseline: f32, style: Option<RunStyle>) -> (f32, f32) {
    let (scale, rise) = style.map_or((1.0, 0.0), |style| (style.scale, style.rise));
    (font_size * scale, baseline + font_size * rise)
}
/// Дорисовывает перевод поверх очищенных страниц.
///
/// Отмена проверяется между страницами: вписывание перевода на книге идёт
/// минутами, и ждать её конца после нажатия «Стоп» не должен никто.
fn draw_translation(
    input: &Path,
    original: &Path,
    password: Option<&str>,
    prepared: &[Prepared],
    fonts: &mut HashMap<FontFamily, TextFont>,
    output: &Path,
    cancel: &AtomicBool,
) -> AppResult<()> {
    let mut doc = pdfdoc::load(input, None)?;
    // Движок пересобрал поток содержимого и собрал `/Resources` страницы заново:
    // часть записей потеряна, а ссылки на них в потоке остались. Чиним до того,
    // как допишем свои шрифты, — иначе починка не отличит их от чужих.
    repair::repair_pages(&mut doc, || pdfdoc::load(original, password).ok())?;
    let page_ids = pdfdoc::page_ids(&doc);

    // Шрифт должен узнать все символы до внедрения: набор глифов подшивается
    // в файл один раз. Каждое семейство абзаца и его прогонов узнаёт строки
    // абзаца: набор глифов выходит с запасом, зато ни один знак не потеряется.
    for item in prepared {
        for family in std::iter::once(item.family).chain(item.runs.iter().map(|run| run.style.family)) {
            if let Some(font) = fonts.get_mut(&family) {
                for line in &item.plan.lines {
                    font.prepare(&line.text);
                }
            }
        }
    }

    let mut installed: HashMap<FontFamily, lopdf::ObjectId> = HashMap::new();
    for (family, font) in fonts.iter() {
        installed.insert(*family, font.install(&mut doc)?);
    }

    // Группируем по страницам: содержимое дописывается одним потоком на
    // страницу, а не одним на абзац.
    let mut by_page: HashMap<u32, Vec<&Prepared>> = HashMap::new();
    for item in prepared {
        by_page.entry(item.page).or_default().push(item);
    }

    // Страницы идут по порядку: содержимое страниц пишется в файл в том же
    // порядке, в каком идёт обход, а порядок обхода `HashMap` от запуска к
    // запуску не меняется — иначе один и тот же документ даёт разные файлы.
    let mut pages: Vec<u32> = by_page.keys().copied().collect();
    pages.sort_unstable();

    for number in pages {
        if cancel.load(Ordering::Relaxed) {
            return Err(AppError::msg("Перевод остановлен"));
        }
        let items = &by_page[&number];
        let Some(page_id) = page_ids.get((number - 1) as usize).copied() else {
            continue;
        };

        // Каждому семейству — своё имя ресурса на этой странице: у абзаца и
        // его прогонов начертание может различаться.
        let mut names: HashMap<FontFamily, String> = HashMap::new();
        for item in items {
            for family in std::iter::once(item.family).chain(item.runs.iter().map(|run| run.style.family)) {
                if names.contains_key(&family) {
                    continue;
                }
                let name = pdfdoc::free_resource_name(&doc, page_id, "Font", "MPTR");
                let font_id = installed[&family];
                pdfdoc::add_page_resource(&mut doc, page_id, "Font", &name, font_id)?;
                names.insert(family, name);
            }
        }

        let mut ops: Vec<Operation> = vec![Operation::new("BT", vec![])];
        for item in items {
            let plan = &item.plan;
            // План — в системе строки. Повёрнутый абзац ставится той же
            // матрицей `Tm`, что и обычный, только с поворотом на четверть: и
            // начало строки, и направление пера, и верх букв. `Tc` и `Tz`
            // действуют в пространстве текста, то есть вдоль строки, —
            // каскад считал их там же.
            let [a, b, c, d] = layout::line_to_page(item.direction);
            // Смещение строки в символах всего текста: по нему видно, какие
            // прогоны начертания на неё попали.
            let mut offset = 0usize;
            for (line_index, line) in plan.lines.iter().enumerate() {
                let last_line = line_index + 1 == plan.lines.len();
                let length = line.text.chars().count();
                // Арабскую строку на отрезки не режем: порядок знаков в ней
                // задаёт сам текст, а не место на странице.
                let segments = if item.rtl {
                    vec![(0, length, None)]
                } else {
                    line_segments(&item.runs, offset, length)
                };
                offset += length + 1;
                if line.text.trim().is_empty() {
                    continue;
                }

                let texts: Vec<String> = segments
                    .iter()
                    .map(|(from, to, _)| line.text.chars().skip(*from).take(to - from).collect())
                    .collect();
                // Кегль каждого куска: индекс мельче абзаца и рисуется своим.
                let sizes: Vec<f32> = segments
                    .iter()
                    .map(|(_, _, style)| plan.font_size * style.map_or(1.0, |style| style.scale))
                    .collect();
                let families: Vec<FontFamily> = segments
                    .iter()
                    .map(|(_, _, style)| style.map(|style| style.family).unwrap_or(item.family))
                    .collect();
                // Ширина строки по своим шрифтам и кеглям: начертание прогона и
                // мелкий индекс меняют ширину, и выравнивание считается по ней.
                let widths: Vec<f32> = texts
                    .iter()
                    .zip(&families)
                    .zip(&sizes)
                    .map(|((text, family), size)| {
                        typeset::width_with(&fonts[family], text, *size, plan.tracking, plan.horizontal)
                    })
                    .collect();
                let natural: f32 = widths.iter().sum();
                // Выключка по формату: строка растягивается до ширины рамки —
                // так основной текст колонок сохраняет исходную выключку. Последняя
                // строка абзаца остаётся короткой. `Tw` на двухбайтовых кодах
                // `Identity-H` не действует вовсе, поэтому разгоняет `Tz`.
                let target = line_target(item.align, line.width, plan.rect.width(), last_line);
                let stretch = stretch_to(target, natural);
                let drawn = natural * stretch;
                let mut x = match item.align {
                    Align::Left | Align::Justify => line.x,
                    Align::Right => line.x + line.width - drawn,
                    Align::Center => line.x + (line.width - drawn) / 2.0,
                };

                for (index, ((text, family), size)) in
                    texts.iter().zip(&families).zip(&sizes).enumerate()
                {
                    let style = segments[index].2;
                    let color = style.map(|style| style.color).unwrap_or(item.color);
                    let (_, baseline) = piece_metrics(plan.font_size, line.baseline, style);
                    ops.push(Operation::new(
                        "rg",
                        vec![
                            Object::Real(color.r),
                            Object::Real(color.g),
                            Object::Real(color.b),
                        ],
                    ));
                    ops.push(Operation::new(
                        "Tf",
                        vec![
                            Object::Name(names[family].as_bytes().to_vec()),
                            Object::Real(*size),
                        ],
                    ));
                    // Трекинг и масштаб ставятся каждому куску, даже нулевые:
                    // это текстовое состояние, оно живёт до `ET`, и без явного
                    // сброса кусок без сжатия унаследовал бы `Tz` предыдущего.
                    ops.push(Operation::new("Tc", vec![Object::Real(plan.tracking)]));
                    ops.push(Operation::new(
                        "Tz",
                        vec![Object::Real(plan.tz_operand() * stretch)],
                    ));
                    ops.push(Operation::new(
                        "Tm",
                        vec![
                            Object::Real(a),
                            Object::Real(b),
                            Object::Real(c),
                            Object::Real(d),
                            Object::Real(a * x + c * baseline),
                            Object::Real(b * x + d * baseline),
                        ],
                    ));
                    ops.extend(fonts[family].show_in(text, *size, Some(item.rtl)));
                    x += widths[index] * stretch;
                }
            }
        }
        ops.push(Operation::new("ET", vec![]));

        let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
        pdfdoc::overlay(&mut doc, page_id, bytes)?;
    }

    pdfdoc::save(&mut doc, output)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Починка страницы после пересборки потока движком PDFium
// ---------------------------------------------------------------------------

/// Приводит страницу в порядок после `strip_text`.
///
/// PDFium пересобирает поток содержимого страницы и собирает её `/Resources`
/// заново — только из того, что осталось в потоке самой страницы. Отсюда три
/// беды, которые ловит poppler:
///
/// * **Висячий `Tf`.** Снятый текст уносит свой шрифт, а форма
///   (`/Subtype /Form`), которая на этот шрифт ссылается, остаётся
///   нетронутой — и её `Tf` указывает на имя, которого в `/Resources`
///   страницы больше нет.
/// * **Висячий `gs`.** Движок сам придумывает имена графических состояний
///   (`FXE1`…) и иногда не записывает их в словарь страницы.
/// * **Показ без аргументов.** В пересобранном потоке встречается `TJ` вообще
///   без массива: показывать нечего, а разборщик на таком операторе ругается.
///
/// Здесь страница чинится средствами `lopdf`: недостающие записи возвращаются
/// из исходного документа (а если их там нет — из других страниц того же
/// файла, и уж затем — нейтральным `/ExtGState`), пустые показы убираются.
/// Содержимое страницы при этом не пересобирается: правка идёт байтами.
mod repair {
    use std::collections::{HashMap, HashSet};
    use std::ops::Range;

    use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

    use crate::editor::content;
    use crate::editor::tokens::{self, Operand};
    use crate::error::AppResult;
    use crate::pdfdoc;

    /// Категории ресурсов, которые читает поток содержимого.
    const CATEGORIES: [&str; 7] = [
        "Font",
        "ExtGState",
        "XObject",
        "ColorSpace",
        "Pattern",
        "Shading",
        "Properties",
    ];

    /// Итог починки — сколько чего сделано.
    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    pub(super) struct Report {
        /// Возвращено записей в `/Resources`.
        pub restored: usize,
        /// Подставлено нейтральных `/ExtGState` вместо висячих.
        pub neutral: usize,
        /// Убрано операторов показа без аргументов.
        pub dropped: usize,
        /// Убрано висячих `ET` и `EMC`.
        pub balanced: usize,
        /// Возвращено `Tf` показам без шрифта в области видимости.
        pub fonts: usize,
        /// Показов без шрифта, которым помочь нечем.
        pub fontless: usize,
        /// Осталось висячих ссылок, закрыть которые нечем.
        pub unresolved: usize,
    }

    /// Чей словарь ресурсов сейчас действует.
    ///
    /// Форма без своего `/Resources` читает ресурсы объемлющего потока, поэтому
    /// владелец не меняется, пока по дороге не встретится форма со своим
    /// словарём.
    #[derive(Debug, Clone, Copy)]
    struct Scope {
        owner: ObjectId,
        /// Владелец — поток (форма), а не словарь страницы.
        stream: bool,
    }

    /// Висячая ссылка потока: откуда и на что.
    #[derive(Debug, Clone)]
    struct Missing {
        scope: Scope,
        /// Номер страницы в документе — по нему ищем то же самое в оригинале.
        position: usize,
        category: &'static str,
        name: Vec<u8>,
    }

    /// Имена ресурсов, которые поток читает, с категорией каждого.
    fn used_resources(ops: &[tokens::Op]) -> Vec<(&'static str, Vec<u8>)> {
        let mut out = Vec::new();
        for op in ops {
            let picked = match op.operator.as_str() {
                "Tf" => Some(("Font", op.operands.first())),
                "gs" => Some(("ExtGState", op.operands.first())),
                "Do" => Some(("XObject", op.operands.first())),
                "sh" => Some(("Shading", op.operands.first())),
                "cs" | "CS" => Some(("ColorSpace", op.operands.first())),
                // У `scn` имя узора — последний операнд, а не первый.
                "scn" | "SCN" => Some(("Pattern", op.operands.last())),
                // У `BDC`/`DP` первый операнд — имя метки, а не ресурса.
                "BDC" | "DP" => Some(("Properties", op.operands.get(1))),
                _ => None,
            };
            if let Some((category, Some(Operand::Name(name)))) = picked {
                out.push((category, name.clone()));
            }
        }
        out
    }

    /// Операторы показа текста.
    fn is_show(op: &tokens::Op) -> bool {
        matches!(op.operator.as_str(), "Tj" | "TJ" | "'" | "\"")
    }

    /// Показ, которому нечего показывать: оператор без операндов или с пустым
    /// массивом. Именно такие оставляет пересборка потока.
    fn is_dead_show(op: &tokens::Op) -> bool {
        if !is_show(op) {
            return false;
        }
        match op.operator.as_str() {
            "TJ" => match op.operands.first() {
                None => true,
                Some(Operand::Array(items)) => items.is_empty(),
                Some(_) => false,
            },
            _ => op.operands.is_empty(),
        }
    }

    /// Шрифт в области видимости: имя ресурса и кегль.
    #[derive(Debug, Clone, PartialEq)]
    struct Font {
        name: Vec<u8>,
        size: f32,
    }

    /// Правка потока: вырезать диапазон или вставить байты в точку.
    #[derive(Debug, Clone, PartialEq)]
    enum Edit {
        Drop(Range<usize>),
        Insert(usize, Vec<u8>),
    }

    /// Применяет правки к потоку. Правки идут по возрастанию и не пересекаются.
    fn apply_edits(bytes: &[u8], edits: &[Edit]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        let mut at = 0usize;
        for edit in edits {
            match edit {
                Edit::Drop(span) => {
                    out.extend_from_slice(&bytes[at..span.start]);
                    at = span.end;
                }
                Edit::Insert(position, text) => {
                    out.extend_from_slice(&bytes[at..*position]);
                    out.extend_from_slice(text);
                    at = *position;
                }
            }
        }
        out.extend_from_slice(&bytes[at..]);
        out
    }

    /// Число в запись потока — без лишних нулей.
    fn number_text(value: f32) -> String {
        let text = format!("{value:.4}");
        let trimmed = text.trim_end_matches('0').trim_end_matches('.');
        if trimmed.is_empty() || trimmed == "-" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// Имя ресурса в запись потока: разделители и непечатные — через `#XX`.
    fn name_text(name: &[u8]) -> Vec<u8> {
        let mut out = vec![b'/'];
        for &byte in name {
            let regular = byte > 0x20
                && byte < 0x7F
                && !matches!(
                    byte,
                    b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' | b'#'
                );
            if regular {
                out.push(byte);
            } else {
                out.extend_from_slice(format!("#{byte:02X}").as_bytes());
            }
        }
        out
    }

    /// Шрифт и кегль из оператора `Tf`.
    fn tf_font(op: &tokens::Op) -> Option<Font> {
        let Some(Operand::Name(name)) = op.operands.first() else {
            return None;
        };
        Some(Font {
            name: name.clone(),
            size: op.operands.get(1).and_then(Operand::number)?,
        })
    }

    /// Номер `/MCID` у оператора `BDC`: свойства могут лежать словарём прямо
    /// в потоке или именем из `/Properties`.
    fn mcid_of(doc: &Document, resources: &Dictionary, op: &tokens::Op) -> Option<i64> {
        let number = match op.operands.get(1)? {
            Operand::Dict(pairs) => {
                let value = pairs.iter().find(|(key, _)| key.as_slice() == b"MCID")?.1.clone();
                match value {
                    Operand::Number(number) => number,
                    _ => return None,
                }
            }
            Operand::Name(name) => {
                let bucket = bucket_of(doc, resources, "Properties");
                let dict = deref_dict(doc, bucket.get(name).ok()?)?;
                dict.get(b"MCID").ok()?.as_i64().ok()? as f32
            }
            _ => return None,
        };
        Some(number as i64)
    }

    /// Состояние текста при обходе операторов страницы.
    ///
    /// Шрифт — часть состояния графики: `Q` возвращает тот, что был на `q`.
    /// Разметка (`BDC`…`EMC`) в состояние графики не входит, поэтому её
    /// стек свой.
    #[derive(Default)]
    struct TextState {
        font: Option<Font>,
        saved: Vec<Option<Font>>,
        /// Открытые текстовые объекты.
        bt: usize,
        /// Открытые блоки разметки.
        bdc: usize,
        /// `/MCID` открытых блоков.
        mcids: Vec<Option<i64>>,
    }

    impl TextState {
        /// Применяет оператор к состоянию.
        fn apply(&mut self, doc: &Document, resources: &Dictionary, op: &tokens::Op) {
            match op.operator.as_str() {
                "q" => self.saved.push(self.font.clone()),
                "Q" => {
                    if let Some(font) = self.saved.pop() {
                        self.font = font;
                    }
                }
                "BT" => self.bt += 1,
                "ET" => self.bt = self.bt.saturating_sub(1),
                "BDC" | "BMC" => {
                    self.bdc += 1;
                    self.mcids.push(mcid_of(doc, resources, op));
                }
                "EMC" => {
                    self.bdc = self.bdc.saturating_sub(1);
                    self.mcids.pop();
                }
                "Tf" => self.font = tf_font(op),
                _ => {}
            }
        }

        /// `/MCID` ближайшего открытого блока.
        fn mcid(&self) -> Option<i64> {
            self.mcids.iter().rev().flatten().next().copied()
        }
    }

    fn deref_dict(doc: &Document, object: &Object) -> Option<Dictionary> {
        match object {
            Object::Dictionary(dict) => Some(dict.clone()),
            Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
            _ => None,
        }
    }

    /// Словарь категории внутри ресурсов; пустой, если категории нет.
    fn bucket_of(doc: &Document, resources: &Dictionary, category: &str) -> Dictionary {
        resources
            .get(category.as_bytes())
            .ok()
            .and_then(|object| deref_dict(doc, object))
            .unwrap_or_default()
    }

    fn has_entry(doc: &Document, resources: &Dictionary, category: &str, name: &[u8]) -> bool {
        bucket_of(doc, resources, category).has(name)
    }

    /// Собственный словарь ресурсов объекта — формы или страницы.
    fn own_resources(doc: &Document, id: ObjectId) -> Option<Dictionary> {
        let entry = match doc.get_object(id).ok()? {
            Object::Stream(stream) => stream.dict.get(b"Resources").ok()?,
            Object::Dictionary(dict) => dict.get(b"Resources").ok()?,
            _ => return None,
        };
        deref_dict(doc, entry)
    }

    /// Сокращённые имена фильтров (32000-1, 7.4.2). Их не знают ни `lopdf`,
    /// ни строгий транспорт потока, а PDFium и poppler читают — форма из
    /// `pdfbox-source` сжата именно так, `/Filter [/A85 /Fl]`.
    fn full_filter_name(name: &[u8]) -> Vec<u8> {
        match name {
            b"Fl" => b"FlateDecode".to_vec(),
            b"AHx" => b"ASCIIHexDecode".to_vec(),
            b"A85" => b"ASCII85Decode".to_vec(),
            b"LZW" => b"LZWDecode".to_vec(),
            b"RL" => b"RunLengthDecode".to_vec(),
            other => other.to_vec(),
        }
    }

    /// Распаковка потока, когда строгий транспорт отказал: сокращённые имена
    /// фильтров приводятся к полным, дальше работает `lopdf`.
    ///
    /// Только для чтения: такой поток обратно не пишется, поэтому неполная
    /// распаковка здесь не страшна — в худшем случае мы не увидим часть
    /// ссылок и оставим их как есть.
    fn decode_lenient(stream: &Stream) -> Option<Vec<u8>> {
        let mut dict = stream.dict.clone();
        if let Ok(filter) = dict.get(b"Filter") {
            let full = match filter {
                Object::Name(name) => Object::Name(full_filter_name(name)),
                Object::Array(items) => Object::Array(
                    items
                        .iter()
                        .map(|item| match item {
                            Object::Name(name) => Object::Name(full_filter_name(name)),
                            other => other.clone(),
                        })
                        .collect(),
                ),
                other => other.clone(),
            };
            dict.set("Filter", full);
        }
        Stream::new(dict, stream.content.clone())
            .decompressed_content_with_limit(content::MAX_CONTENT_BYTES)
            .ok()
    }

    /// Байты потока и признак строгой распаковки.
    ///
    /// Правку потока обратно в файл делаем только по строгому чтению: если
    /// поток пришлось распаковывать терпимо, переписывать его нельзя — можно
    /// потерять то, что не дочитали.
    pub(super) fn stream_bytes(doc: &Document, stream: &Stream) -> Option<(Vec<u8>, bool)> {
        match content::read_stream(doc, stream, "поток содержимого") {
            Ok((bytes, _)) => Some((bytes, true)),
            Err(_) => decode_lenient(stream).map(|bytes| (bytes, false)),
        }
    }

    /// Новый поток содержимого — отдельным объектом: старый может быть общим
    /// у нескольких страниц, и правка на месте протекла бы на все.
    pub(super) fn compressed_stream(bytes: Vec<u8>) -> AppResult<Stream> {
        let mut stream = Stream::new(dictionary! {}, bytes);
        stream
            .compress()
            .map_err(|e| crate::error::AppError::msg(format!("Не удалось сжать поток: {e}")))?;
        Ok(stream)
    }

    /// Ставит странице список потоков содержимого.
    ///
    /// Именно список, а не один поток: склейка потоков в один меняет поведение
    /// разборщиков — на исходной склейке poppler молчит, а на слитой видит
    /// лишний `EMC` и показы без шрифта, которые оставила пересборка PDFium.
    fn set_page_contents(doc: &mut Document, page_id: ObjectId, ids: &[ObjectId]) -> AppResult<()> {
        let items: Vec<Object> = ids.iter().copied().map(Object::Reference).collect();
        doc.get_dictionary_mut(page_id)?
            .set("Contents", Object::Array(items));
        Ok(())
    }

    /// Идентификаторы потоков содержимого страницы.
    pub(super) fn page_stream_ids(doc: &Document, page_id: ObjectId) -> Vec<ObjectId> {
        let Ok(contents) = doc.get_dictionary(page_id).and_then(|dict| dict.get(b"Contents").cloned()) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        let mut current = contents;
        for _ in 0..8 {
            match current {
                Object::Reference(id) => match doc.get_object(id) {
                    Ok(Object::Array(items)) => {
                        for item in items.iter() {
                            if let Ok(id) = item.as_reference() {
                                ids.push(id);
                            }
                        }
                        break;
                    }
                    Ok(Object::Stream(_)) => {
                        ids.push(id);
                        break;
                    }
                    Ok(next) => current = next.clone(),
                    Err(_) => break,
                },
                Object::Array(items) => {
                    for item in items.iter() {
                        if let Ok(id) = item.as_reference() {
                            ids.push(id);
                        }
                    }
                    break;
                }
                _ => break,
            }
        }
        ids
    }

    fn is_form(stream: &Stream) -> bool {
        stream
            .dict
            .get(b"Subtype")
            .ok()
            .and_then(|object| object.as_name().ok())
            .is_some_and(|name| name == b"Form")
    }

    /// Обходит потоки страницы и её форм, собирая висячие ссылки.
    struct Scanner<'a> {
        doc: &'a Document,
        position: usize,
        visited: HashSet<ObjectId>,
        missing: &'a mut Vec<Missing>,
    }

    impl Scanner<'_> {
        fn scan(&mut self, scope: Scope, resources: &Dictionary, ops: &[tokens::Op]) {
            let mut seen: HashSet<(&'static str, Vec<u8>)> = HashSet::new();
            for (category, name) in used_resources(ops) {
                if !seen.insert((category, name.clone())) {
                    continue;
                }
                if has_entry(self.doc, resources, category, &name) {
                    continue;
                }
                self.missing.push(Missing {
                    scope,
                    position: self.position,
                    category,
                    name,
                });
            }
        }

        /// Формы, нарисованные этим потоком: у каждой свой словарь ресурсов
        /// или объемлющий.
        fn forms(&mut self, scope: Scope, resources: &Dictionary, ops: &[tokens::Op]) {
            let bucket = bucket_of(self.doc, resources, "XObject");
            for (category, name) in used_resources(ops) {
                if category != "XObject" {
                    continue;
                }
                let Ok(Object::Reference(id)) = bucket.get(&name) else {
                    continue;
                };
                let id = *id;
                if !self.visited.insert(id) {
                    continue;
                }
                let Ok(Object::Stream(stream)) = self.doc.get_object(id) else {
                    continue;
                };
                if !is_form(stream) {
                    continue;
                }
                let Some((bytes, _)) = stream_bytes(self.doc, stream) else {
                    continue;
                };
                let Ok(ops) = tokens::parse_ops(&bytes) else {
                    continue;
                };
                match own_resources(self.doc, id) {
                    Some(own) => {
                        let inner = Scope { owner: id, stream: true };
                        self.scan(inner, &own, &ops);
                        self.forms(inner, &own, &ops);
                    }
                    None => {
                        self.scan(scope, resources, &ops);
                        self.forms(scope, resources, &ops);
                    }
                }
            }
        }
    }

    /// Все записи ресурсов страниц — по ним висячее имя ищется в том же файле.
    fn index_pages(
        doc: &Document,
        pages: &[ObjectId],
    ) -> HashMap<(&'static str, Vec<u8>), Object> {
        let mut index = HashMap::new();
        for page_id in pages {
            let resources = pdfdoc::effective_resources(doc, *page_id);
            for category in CATEGORIES {
                for (name, value) in bucket_of(doc, &resources, category).iter() {
                    index
                        .entry((category, name.clone()))
                        .or_insert_with(|| value.clone());
                }
            }
        }
        index
    }

    fn collect_refs(object: &Object, out: &mut Vec<ObjectId>) {
        match object {
            Object::Reference(id) => out.push(*id),
            Object::Array(items) => items.iter().for_each(|item| collect_refs(item, out)),
            Object::Dictionary(dict) => dict.iter().for_each(|(_, value)| collect_refs(value, out)),
            Object::Stream(stream) => stream
                .dict
                .iter()
                .for_each(|(_, value)| collect_refs(value, out)),
            _ => {}
        }
    }

    fn rewrite_dict(dict: &Dictionary, map: &HashMap<ObjectId, ObjectId>) -> Dictionary {
        let mut out = Dictionary::new();
        for (key, value) in dict.iter() {
            out.set(key.clone(), rewrite(value.clone(), map));
        }
        out
    }

    /// Переписывает ссылки объекта на перенесённые копии.
    fn rewrite(object: Object, map: &HashMap<ObjectId, ObjectId>) -> Object {
        match object {
            Object::Reference(id) => map
                .get(&id)
                .map(|new| Object::Reference(*new))
                .unwrap_or(Object::Null),
            Object::Array(items) => Object::Array(
                items
                    .into_iter()
                    .map(|item| rewrite(item, map))
                    .collect(),
            ),
            Object::Dictionary(dict) => Object::Dictionary(rewrite_dict(&dict, map)),
            Object::Stream(mut stream) => {
                let dict = std::mem::take(&mut stream.dict);
                stream.dict = rewrite_dict(&dict, map);
                Object::Stream(stream)
            }
            other => other,
        }
    }

    /// Переносит объект (и всё, на что он ссылается) из одного документа в
    /// другой. Два прохода: сначала резервируются идентификаторы, потом
    /// переписываются ссылки — так циклы в графе объектов не страшны.
    fn copy_tree(
        src: &Document,
        dst: &mut Document,
        map: &mut HashMap<ObjectId, ObjectId>,
        root: &Object,
    ) -> Option<ObjectId> {
        let mut objects: Vec<(ObjectId, Object)> = Vec::new();
        let mut seen: HashSet<ObjectId> = HashSet::new();
        let mut pending: Vec<ObjectId> = Vec::new();
        collect_refs(root, &mut pending);
        while let Some(id) = pending.pop() {
            if map.contains_key(&id) || !seen.insert(id) {
                continue;
            }
            let object = src.get_object(id).ok()?.clone();
            collect_refs(&object, &mut pending);
            objects.push((id, object));
        }
        for (id, _) in &objects {
            let new_id = dst.add_object(Object::Null);
            map.insert(*id, new_id);
        }
        for (id, object) in objects {
            let new_id = *map.get(&id)?;
            let rewritten = rewrite(object, map);
            *dst.get_object_mut(new_id).ok()? = rewritten;
        }
        match root {
            Object::Reference(id) => map.get(id).copied(),
            other => Some(dst.add_object(rewrite(other.clone(), map))),
        }
    }

    /// Нейтральное графическое состояние: ни прозрачности, ни особого
    /// смешивания. Именно такое движок обычно и записывает под своим именем.
    fn neutral_state() -> Dictionary {
        let mut dict = Dictionary::new();
        dict.set("Type", Object::Name(b"ExtGState".to_vec()));
        dict.set("BM", Object::Name(b"Normal".to_vec()));
        dict.set("CA", Object::Real(1.0));
        dict.set("ca", Object::Real(1.0));
        dict.set("AIS", Object::Boolean(false));
        dict
    }

    /// Чем закрыть висячую ссылку.
    fn resolve(
        item: &Missing,
        index: &HashMap<(&'static str, Vec<u8>), Object>,
        original: Option<&Document>,
        original_pages: &[ObjectId],
        doc: &mut Document,
        map: &mut HashMap<ObjectId, ObjectId>,
    ) -> Option<ObjectId> {
        // Сначала исходный документ: там запись лежит под тем же именем и на
        // той же странице — значит, это именно то, что потеряла пересборка.
        if let Some(source) = original {
            if let Some(page_id) = original_pages.get(item.position).copied() {
                let resources = pdfdoc::effective_resources(source, page_id);
                let bucket = bucket_of(source, &resources, item.category);
                if let Ok(value) = bucket.get(&item.name) {
                    if let Some(id) = copy_tree(source, doc, map, value) {
                        return Some(id);
                    }
                }
            }
        }
        // Затем — тот же файл: движок мог записать это имя на другой странице
        // или в общем словаре.
        match index.get(&(item.category, item.name.clone())) {
            Some(Object::Reference(id)) => Some(*id),
            Some(value) => Some(doc.add_object(value.clone())),
            None => None,
        }
    }

    /// Дописывает запись в словарь ресурсов владельца.
    fn register(doc: &mut Document, scope: Scope, category: &str, name: &[u8], target: ObjectId) -> AppResult<()> {
        let mut resources = if scope.stream {
            own_resources(doc, scope.owner).unwrap_or_default()
        } else {
            pdfdoc::effective_resources(doc, scope.owner)
        };
        let mut bucket = bucket_of(doc, &resources, category);
        bucket.set(name, Object::Reference(target));
        resources.set(category, Object::Dictionary(bucket));
        let object = Object::Dictionary(resources);
        if scope.stream {
            match doc.get_object_mut(scope.owner)? {
                Object::Stream(stream) => stream.dict.set("Resources", object),
                Object::Dictionary(dict) => dict.set("Resources", object),
                _ => {}
            }
        } else {
            doc.get_dictionary_mut(scope.owner)?.set("Resources", object);
        }
        Ok(())
    }

    /// Признак того, что два шрифта — один и тот же: имя, подтип и кодировка.
    fn font_signature(doc: &Document, object: &Object) -> Option<(Vec<u8>, Vec<u8>, Option<Vec<u8>>)> {
        let dict = deref_dict(doc, object)?;
        let base = dict.get(b"BaseFont").ok()?.as_name().ok()?.to_vec();
        let subtype = dict
            .get(b"Subtype")
            .ok()
            .and_then(|object| object.as_name().ok())
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let encoding = dict
            .get(b"Encoding")
            .ok()
            .and_then(|object| object.as_name().ok())
            .map(<[u8]>::to_vec);
        Some((base, subtype, encoding))
    }

    fn same_font(left_doc: &Document, left: &Object, right_doc: &Document, right: &Object) -> bool {
        match (font_signature(left_doc, left), font_signature(right_doc, right)) {
            (Some(left), Some(right)) => left == right,
            _ => false,
        }
    }

    /// Каким именем показать текст на починенной странице.
    ///
    /// Движок мог записать тот же шрифт под своим именем, поэтому сначала
    /// берём исходное имя, потом любое, за которым стоит тот же шрифт. Если
    /// такого нет — вернём исходное имя: запись восстановится из оригинала.
    fn font_for(
        doc: &Document,
        resources: &Dictionary,
        original: Option<(&Document, &Dictionary)>,
        wanted: &Font,
    ) -> Font {
        let bucket = bucket_of(doc, resources, "Font");
        let Some((source, source_resources)) = original else {
            return wanted.clone();
        };
        let Ok(target) = bucket_of(source, source_resources, "Font").get(&wanted.name).cloned() else {
            return wanted.clone();
        };
        if let Ok(value) = bucket.get(&wanted.name) {
            if same_font(source, &target, doc, value) {
                return wanted.clone();
            }
        }
        for (name, value) in bucket.iter() {
            if same_font(source, &target, doc, value) {
                return Font { name: name.clone(), size: wanted.size };
            }
        }
        wanted.clone()
    }

    /// Шрифты показов исходной страницы по `/MCID`.
    ///
    /// Потоки страницы склеиваются: исходный файл бывает разрезан посреди
    /// оператора, и по отдельности его потоки не разбираются.
    fn original_page_fonts(source: &Document, page_id: ObjectId) -> HashMap<i64, Font> {
        let mut bytes = Vec::new();
        for id in page_stream_ids(source, page_id) {
            let Ok(Object::Stream(stream)) = source.get_object(id) else {
                continue;
            };
            let Some((data, _)) = stream_bytes(source, stream) else {
                continue;
            };
            bytes.extend_from_slice(&data);
            bytes.push(b'\n');
        }
        let Ok(ops) = tokens::parse_ops(&bytes) else {
            return HashMap::new();
        };
        let resources = pdfdoc::effective_resources(source, page_id);
        let mut state = TextState::default();
        let mut out = HashMap::new();
        for op in &ops {
            state.apply(source, &resources, op);
            if is_show(op) && !is_dead_show(op) {
                if let (Some(mcid), Some(font)) = (state.mcid(), state.font.clone()) {
                    out.entry(mcid).or_insert(font);
                }
            }
        }
        out
    }

    /// Правки одного потока страницы.
    ///
    /// Убираются показы без аргументов и висячие `ET`/`EMC`, а показам без
    /// шрифта в области видимости возвращается `Tf` — тот, что был у них в
    /// исходном файле. `state` несётся между потоками страницы: потоки
    /// страницы — это один поток, разрезанный на части.
    #[allow(clippy::too_many_arguments)]
    fn plan_edits(
        doc: &Document,
        resources: &Dictionary,
        scope: Scope,
        position: usize,
        ops: &[tokens::Op],
        state: &mut TextState,
        fonts: &HashMap<i64, Font>,
        original: Option<(&Document, &Dictionary)>,
        missing: &mut Vec<Missing>,
    ) -> (Vec<Edit>, Report) {
        let mut edits = Vec::new();
        let mut report = Report::default();
        for op in ops {
            if is_dead_show(op) {
                edits.push(Edit::Drop(op.span.clone()));
                report.dropped += 1;
                continue;
            }
            let dangling = match op.operator.as_str() {
                "ET" => state.bt == 0,
                "EMC" => state.bdc == 0,
                _ => false,
            };
            if dangling {
                edits.push(Edit::Drop(op.span.clone()));
                report.balanced += 1;
                continue;
            }
            if is_show(op) && state.font.is_none() {
                match state.mcid().and_then(|mcid| fonts.get(&mcid)).cloned() {
                    Some(wanted) => {
                        let chosen = font_for(doc, resources, original, &wanted);
                        let known = bucket_of(doc, resources, "Font").has(&chosen.name)
                            || missing.iter().any(|item| {
                                item.scope.owner == scope.owner
                                    && item.category == "Font"
                                    && item.name == chosen.name
                            });
                        if !known {
                            missing.push(Missing {
                                scope,
                                position,
                                category: "Font",
                                name: chosen.name.clone(),
                            });
                        }
                        let mut text = name_text(&chosen.name);
                        text.push(b' ');
                        text.extend_from_slice(number_text(chosen.size).as_bytes());
                        text.extend_from_slice(b" Tf ");
                        edits.push(Edit::Insert(op.span.start, text));
                        state.font = Some(chosen);
                        report.fonts += 1;
                    }
                    None => report.fontless += 1,
                }
            }
            state.apply(doc, resources, op);
        }
        (edits, report)
    }

    /// Ленивый доступ к исходному документу: разбираем его только тогда, когда
    /// без него не обойтись.
    struct Source<F: FnOnce() -> Option<Document>> {
        load: Option<F>,
        doc: Option<Document>,
        pages: Vec<ObjectId>,
    }

    impl<F: FnOnce() -> Option<Document>> Source<F> {
        fn new(load: F) -> Self {
            Self { load: Some(load), doc: None, pages: Vec::new() }
        }

        fn get(&mut self) -> Option<&Document> {
            if self.doc.is_none() {
                if let Some(load) = self.load.take() {
                    self.doc = load();
                    self.pages = self.doc.as_ref().map(pdfdoc::page_ids).unwrap_or_default();
                }
            }
            self.doc.as_ref()
        }

        /// Страница исходного документа с тем же номером.
        fn page(&mut self, position: usize) -> Option<ObjectId> {
            self.get()?;
            self.pages.get(position).copied()
        }
    }

    /// Поток страницы: идентификатор, байты, строгая распаковка и разбор.
    type StreamData = (ObjectId, Vec<u8>, bool, Vec<tokens::Op>);

    /// Нужно ли править состояние текста на странице.
    fn needs_state(doc: &Document, resources: &Dictionary, streams: &[StreamData]) -> bool {
        let mut state = TextState::default();
        for (_, _, _, ops) in streams {
            for op in ops {
                match op.operator.as_str() {
                    "ET" if state.bt == 0 => return true,
                    "EMC" if state.bdc == 0 => return true,
                    _ => {}
                }
                if is_show(op) && !is_dead_show(op) && state.font.is_none() {
                    return true;
                }
                state.apply(doc, resources, op);
            }
        }
        false
    }

    /// Чинит страницы документа, пересобранного движком PDFium.
    ///
    /// `original` вызывается один раз и только если без исходного файла не
    /// обойтись: разбор чужого документа — лишняя работа, когда чинить нечего.
    pub(super) fn repair_pages<F: FnOnce() -> Option<Document>>(
        doc: &mut Document,
        original: F,
    ) -> AppResult<Report> {
        let pages = pdfdoc::page_ids(doc);
        let index = index_pages(doc, &pages);
        let mut report = Report::default();
        let mut missing: Vec<Missing> = Vec::new();
        let mut source = Source::new(original);
        // Страница, её потоки и правки каждого потока.
        let mut plans: Vec<(ObjectId, Vec<ObjectId>, Vec<(ObjectId, Vec<u8>, Vec<Edit>, Report)>)> =
            Vec::new();

        for (position, page_id) in pages.iter().copied().enumerate() {
            let ids = page_stream_ids(doc, page_id);
            if ids.is_empty() {
                continue;
            }
            let page_resources = pdfdoc::effective_resources(doc, page_id);
            let scope = Scope { owner: page_id, stream: false };
            let mut streams: Vec<StreamData> = Vec::new();
            let mut readable = true;
            {
                let mut scanner = Scanner {
                    doc,
                    position,
                    visited: HashSet::new(),
                    missing: &mut missing,
                };
                for id in &ids {
                    let Ok(Object::Stream(stream)) = doc.get_object(*id) else {
                        readable = false;
                        continue;
                    };
                    let Some((bytes, strict)) = stream_bytes(doc, stream) else {
                        readable = false;
                        continue;
                    };
                    let Ok(ops) = tokens::parse_ops(&bytes) else {
                        readable = false;
                        continue;
                    };
                    scanner.scan(scope, &page_resources, &ops);
                    scanner.forms(scope, &page_resources, &ops);
                    streams.push((*id, bytes, strict, ops));
                }
            }

            // Потоки страницы — один поток, разрезанный на части, поэтому
            // состояние текста считается по всем сразу. Если хоть один поток не
            // прочитан, состояние неизвестно — правим только показы без
            // аргументов, они от состояния не зависят.
            let stateful = readable && needs_state(doc, &page_resources, &streams);
            let original_page = stateful.then(|| source.page(position)).flatten();
            let original_resources = match (source.doc.as_ref(), original_page) {
                (Some(source_doc), Some(id)) => Some(pdfdoc::effective_resources(source_doc, id)),
                _ => None,
            };
            let fonts = match (source.doc.as_ref(), original_page) {
                (Some(source_doc), Some(id)) => original_page_fonts(source_doc, id),
                _ => HashMap::new(),
            };
            let original_ref = match (source.doc.as_ref(), original_resources.as_ref()) {
                (Some(source_doc), Some(resources)) => Some((source_doc, resources)),
                _ => None,
            };

            let mut fixes: Vec<(ObjectId, Vec<u8>, Vec<Edit>, Report)> = Vec::new();
            let mut state = TextState::default();
            for (id, bytes, strict, ops) in streams {
                let (edits, counts) = if stateful {
                    plan_edits(
                        doc,
                        &page_resources,
                        scope,
                        position,
                        &ops,
                        &mut state,
                        &fonts,
                        original_ref,
                        &mut missing,
                    )
                } else {
                    let edits: Vec<Edit> = ops
                        .iter()
                        .filter(|op| is_dead_show(op))
                        .map(|op| Edit::Drop(op.span.clone()))
                        .collect();
                    let mut counts = Report::default();
                    counts.dropped = edits.len();
                    (edits, counts)
                };
                if strict && !edits.is_empty() {
                    fixes.push((id, bytes, edits, counts));
                } else {
                    report.fontless += counts.fontless;
                }
            }
            if !fixes.is_empty() {
                plans.push((page_id, ids, fixes));
            }
        }

        // Правки применяются к каждому потоку по отдельности. Склеивать потоки
        // страницы в один нельзя: на исходной склейке poppler молчит, а на
        // слитой видит лишний `EMC` и показы без шрифта, которые оставила
        // пересборка PDFium. Своя запись обязана разбираться тем же разбором,
        // что и чужая.
        for (page_id, ids, fixes) in plans {
            let mut ids = ids;
            let mut changed = false;
            for (old_id, bytes, edits, counts) in fixes {
                report.fontless += counts.fontless;
                let updated = apply_edits(&bytes, &edits);
                if updated == bytes || tokens::parse_ops(&updated).is_err() {
                    continue;
                }
                let new_id = doc.add_object(compressed_stream(updated)?);
                for slot in ids.iter_mut() {
                    if *slot == old_id {
                        *slot = new_id;
                    }
                }
                report.dropped += counts.dropped;
                report.balanced += counts.balanced;
                report.fonts += counts.fonts;
                changed = true;
            }
            if changed {
                set_page_contents(doc, page_id, &ids)?;
            }
        }

        if missing.is_empty() {
            return Ok(report);
        }

        // Имена, которые движок придумал сам (`FXE*`), в исходном файле не
        // встречаются — ради них разбирать оригинал незачем.
        if missing.iter().any(|item| item.category != "ExtGState") {
            source.get();
        }
        let mut map: HashMap<ObjectId, ObjectId> = HashMap::new();

        for item in &missing {
            let mut target = resolve(item, &index, source.doc.as_ref(), &source.pages, doc, &mut map);
            let mut neutral = false;
            if target.is_none() && item.category == "ExtGState" {
                target = Some(doc.add_object(Object::Dictionary(neutral_state())));
                neutral = true;
            }
            match target {
                Some(id) => {
                    register(doc, item.scope, item.category, &item.name, id)?;
                    if neutral {
                        report.neutral += 1;
                    } else {
                        report.restored += 1;
                    }
                }
                None => report.unresolved += 1,
            }
        }
        Ok(report)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use lopdf::dictionary;

        /// Страница с формой: форма ссылается на шрифт страницы, а `/Resources`
        /// у неё нет — как в `pdfbox-source`.
        fn document(with_font: bool) -> (Document, ObjectId) {
            let mut doc = Document::with_version("1.7");
            let font = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Times-Roman",
            });
            let form = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
                },
                b"BT /F16 12 Tf 10 10 Td (Testing object) Tj ET".to_vec(),
            ));
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b"q 1 0 0 1 0 0 cm /FXX1 Do Q".to_vec(),
            ));
            let mut resources = dictionary! { "XObject" => dictionary! { "FXX1" => Object::Reference(form) } };
            if with_font {
                resources.set("Font", dictionary! { "F16" => Object::Reference(font) });
            }
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
                "Resources" => resources,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
            doc.trailer.set("Root", Object::Reference(catalog));
            (doc, page_id)
        }

        #[test]
        fn a_form_font_lost_by_the_engine_comes_back_from_the_original() {
            let (original, _) = document(true);
            let (mut stripped, page_id) = document(false);

            let report = repair_pages(&mut stripped, || Some(original)).expect("починка");

            assert_eq!(report.restored, 1, "висячий Tf должен быть закрыт");
            assert_eq!(report.unresolved, 0);
            let resources = pdfdoc::effective_resources(&stripped, page_id);
            let bucket = bucket_of(&stripped, &resources, "Font");
            let font_id = bucket.get(b"F16").expect("шрифт F16").as_reference().expect("ссылка");
            let font = stripped.get_dictionary(font_id).expect("словарь шрифта");
            assert_eq!(
                font.get(b"BaseFont").unwrap().as_name().unwrap(),
                b"Times-Roman",
                "вернуться должен именно исходный шрифт"
            );
        }

        #[test]
        fn a_show_without_arguments_is_removed_from_the_stream() {
            let mut doc = Document::with_version("1.7");
            let font = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Helvetica",
            });
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b" TJ\nET\nEMC\nBT /F1 12 Tf (x) Tj ET".to_vec(),
            ));
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font) } },
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
            doc.trailer.set("Root", Object::Reference(catalog));

            let report = repair_pages(&mut doc, || None).expect("починка");

            assert_eq!(report.dropped, 1);
            let raw = content::read_raw(&doc, page_id).expect("поток");
            let ops = tokens::parse_ops(&raw.bytes).expect("разбор");
            assert!(
                ops.iter().all(|op| op.operator != "TJ"),
                "оператор TJ без аргументов должен исчезнуть"
            );
            assert!(
                ops.iter().any(|op| op.operator == "Tj"),
                "настоящий показ должен остаться"
            );
        }

        #[test]
        fn a_dangling_graphics_state_gets_a_neutral_entry() {
            let mut doc = Document::with_version("1.7");
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b"q /FXE1 gs 1 0 0 1 0 0 cm Q".to_vec(),
            ));
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
                "Resources" => dictionary! {},
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
            doc.trailer.set("Root", Object::Reference(catalog));

            let report = repair_pages(&mut doc, || None).expect("починка");

            assert_eq!(report.neutral, 1);
            let resources = pdfdoc::effective_resources(&doc, page_id);
            let bucket = bucket_of(&doc, &resources, "ExtGState");
            let id = bucket.get(b"FXE1").expect("FXE1").as_reference().expect("ссылка");
            let state = doc.get_dictionary(id).expect("словарь состояния");
            assert_eq!(state.get(b"ca").unwrap().as_f32().unwrap(), 1.0);
        }

        /// Страница с одним блоком разметки: у показа может быть шрифт, а
        /// может и не быть — так получается страница после пересборки.
        fn marked_page(with_font: bool) -> (Document, ObjectId) {
            let mut doc = Document::with_version("1.7");
            let font = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Times-Roman",
            });
            let mut content = b"/Span <</MCID 5>>BDC\nBT\n".to_vec();
            if with_font {
                content.extend_from_slice(b"/F9 8 Tf\n");
            }
            content.extend_from_slice(b"(x) Tj\nET\nEMC");
            let content = doc.add_object(Stream::new(dictionary! {}, content));
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
                "Resources" => dictionary! { "Font" => dictionary! { "F9" => Object::Reference(font) } },
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
            doc.trailer.set("Root", Object::Reference(catalog));
            (doc, page_id)
        }

        #[test]
        fn a_show_without_a_font_gets_the_one_it_had_in_the_original() {
            let (original, _) = marked_page(true);
            let (mut stripped, page_id) = marked_page(false);

            let report = repair_pages(&mut stripped, || Some(original)).expect("починка");

            assert_eq!(report.fonts, 1, "шрифт должен вернуться");
            assert_eq!(report.fontless, 0);
            let raw = content::read_raw(&stripped, page_id).expect("поток");
            let text = String::from_utf8_lossy(&raw.bytes);
            assert!(
                text.contains("/F9 8 Tf"),
                "перед показом должен стоять шрифт исходного файла: {text}"
            );
        }

        #[test]
        fn a_dangling_end_of_a_text_object_is_removed() {
            // Поток начинается с `ET` и `EMC` от объекта, который движок снял
            // вместе с началом блока: разметка закрыта, а открыта не была.
            let mut doc = Document::with_version("1.7");
            let font = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Helvetica",
            });
            let content = doc.add_object(Stream::new(
                dictionary! {},
                b"ET\nEMC\n/Span <</MCID 1>>BDC\nBT\n/F1 12 Tf\n(x) Tj\nET\nEMC".to_vec(),
            ));
            let pages_id = doc.new_object_id();
            let page_id = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "Contents" => Object::Reference(content),
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font) } },
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            });
            doc.objects.insert(
                pages_id,
                Object::Dictionary(dictionary! {
                    "Type" => "Pages",
                    "Kids" => vec![Object::Reference(page_id)],
                    "Count" => 1,
                }),
            );
            let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
            doc.trailer.set("Root", Object::Reference(catalog));

            let report = repair_pages(&mut doc, || None).expect("починка");

            assert_eq!(report.balanced, 2, "висячие ET и EMC должны исчезнуть");
            let raw = content::read_raw(&doc, page_id).expect("поток");
            let ops = tokens::parse_ops(&raw.bytes).expect("разбор");
            assert_eq!(
                ops.first().map(|op| op.operator.as_str()),
                Some("BDC"),
                "поток должен начинаться с открытия блока"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::layout::Align;

    fn sample_block(text: &str, width: f32, lines: u32, size: f32) -> TextBlock {
        let leading = size * 1.2;
        let height = (lines - 1) as f32 * leading + size * 0.7;
        TextBlock {
            page: 1,
            rect: Rect::new(50.0, 700.0 - height, 50.0 + width, 700.0),
            direction: Direction::Right,
            text: text.into(),
            fragments: Vec::new(),
            font_size: size,
            leading,
            first_baseline: 700.0 - size * 0.7,
            line_count: lines,
            family: FontFamily::Sans,
            color: crate::ops::Rgb::default(),
            align: Align::Left,
            cell: None,
            column: None,
            styles: Vec::new(),
            translatable: true,
            skip_reason: None,
        }
    }

    #[test]
    fn a_missing_key_points_at_the_manager_window() {
        // Ключа нет ни в параметрах, ни в реестре: сообщение обязано
        // называть место, где его теперь задают.
        let config = TranslationConfig {
            provider: Provider::DeepL,
            api_key: None,
            ..Default::default()
        };
        if let Err(error) = Service::resolve(&config) {
            assert!(error.to_string().contains("Модели и службы ИИ"), "{error}");
        }
    }

    #[test]
    fn an_explicit_key_wins_over_the_registry() {
        // Прямая подстановка остаётся для пакетного вызова и автоматизации.
        let config = TranslationConfig {
            provider: Provider::DeepL,
            api_key: Some("  sk-прямой  ".into()),
            ..Default::default()
        };
        let service = Service::resolve(&config).unwrap().expect("облачная служба");
        assert_eq!(service.key().unwrap(), "sk-прямой");
        assert_eq!(service.endpoint.dialect, EndpointDialect::DeepL);
    }

    #[test]
    fn provider_identifiers_match_the_cloud_list() {
        // По этим строкам ключ ищется в реестре, а окно рисует карточки.
        // Разойдутся — ключ будет сохранён под одним именем, а прочитан под
        // другим, и служба молча скажет «нужен ключ».
        for info in status().cloud_providers {
            let provider: Provider =
                serde_json::from_value(serde_json::Value::String(info.id.into())).unwrap();
            assert_eq!(provider.id(), info.id);
        }
    }

    #[test]
    fn language_detection() {
        assert_eq!(detect_language("Привет, мир"), "ru");
        assert_eq!(detect_language("Hello, world"), "en");
        // Смешанный текст относим к преобладающему алфавиту.
        assert_eq!(detect_language("Отчёт по проекту PDF Viewer"), "ru");
    }

    #[test]
    fn config_defaults_match_serde() {
        let from_serde: TranslationConfig = serde_json::from_str("{}").unwrap();
        let from_code = TranslationConfig::default();
        assert_eq!(from_serde.provider, from_code.provider);
        assert_eq!(from_serde.source, from_code.source);
        assert_eq!(from_serde.target, from_code.target);
    }

    #[test]
    fn document_options_defaults_match_serde() {
        let from_serde: DocumentTranslationOptions = serde_json::from_str("{}").unwrap();
        let from_code = DocumentTranslationOptions::default();
        assert_eq!(from_serde.fit, from_code.fit);
        assert_eq!(from_serde.min_characters, from_code.min_characters);
    }

    #[test]
    fn a_partial_fit_from_the_window_keeps_the_other_limits() {
        // Окно присылает только то, что показывает человеку. Остальные пределы
        // обязаны остаться умолчаниями, а не нулями.
        let options: DocumentTranslationOptions =
            serde_json::from_str(r#"{ "fit": { "minFontScale": 0.9, "allowOverflow": false } }"#)
                .unwrap();
        assert_eq!(options.fit.min_font_scale, 0.9);
        assert!(!options.fit.allow_overflow);
        assert_eq!(options.fit.min_horizontal, FitLimits::default().min_horizontal);
    }

    #[test]
    fn a_long_translation_is_fitted_with_the_real_font() {
        // Каскад проверен на моноширинных метриках; здесь — что системный
        // шрифт встаёт в него так же: сжатие в пределах и строки в рамке.
        let font = TextFont::load(FontFamily::Sans);
        let block = sample_block("Short original text", 200.0, 2, 12.0);
        let long = "Значительно более длинный перевод этого же самого фрагмента";
        let limits = FitLimits::default();
        let plan = typeset::plan(long, &Frame::from(&block), &font, &limits, FreeSpace::NONE);

        assert!(plan.font_scale >= limits.min_font_scale - 1e-4);
        assert!(plan.lines.len() <= 2 || !plan.fits());
        if plan.fits() {
            for line in &plan.lines {
                let drawn = typeset::width_with(&font, &line.text, plan.font_size, plan.tracking, plan.horizontal);
                assert!(drawn <= block.rect.width() + 0.05, "строка «{}» шире рамки", line.text);
            }
        }
    }

    #[test]
    fn a_short_translation_is_not_enlarged() {
        let font = TextFont::load(FontFamily::Sans);
        let block = sample_block("Some fairly long original sentence here", 300.0, 2, 12.0);
        let plan = typeset::plan(
            "Коротко",
            &Frame::from(&block),
            &font,
            &FitLimits::default(),
            FreeSpace::NONE,
        );
        // Увеличивать кегль сверх исходного нельзя ни при каких условиях.
        assert_eq!(plan.stage, FitStage::Natural);
        assert!(plan.font_size <= block.font_size + 0.01);
    }

    #[test]
    fn fragments_return_to_their_places() {
        let mut block = sample_block("текст {v0} дальше", 200.0, 1, 10.0);
        block.fragments.push(layout::InlineFragment {
            text: "12".into(),
            size: 6.0,
            rise: 3.0,
            superscript: true,
            subscript: false,
            formula: false,
            family: FontFamily::Serif,
            color: crate::ops::Rgb::default(),
        });
        assert_eq!(styled_translation("text {v0} more", &block).0, "text 12 more");
        // Потерянная службой метка не должна означать потерю содержимого.
        assert_eq!(styled_translation("text more", &block).0, "text more12");
        // Фрагмент возвращается со своим начертанием, кеглем и подъёмом.
        let (_, runs) = styled_translation("text {v0} more", &block);
        assert_eq!(runs.len(), 1);
        assert_eq!((runs[0].from, runs[0].to), (5, 7));
        assert_eq!(runs[0].style.family, FontFamily::Serif);
        // Индекс мельче абзаца в 0.6 раза и поднят на 0.3 кегля.
        assert!((runs[0].style.scale - 0.6).abs() < 0.001);
        assert!((runs[0].style.rise - 0.3).abs() < 0.001);
    }

    #[test]
    fn a_justified_line_is_stretched_to_the_frame() {
        // Строка абзаца с выключкой по формату занимает всю ширину рамки...
        assert_eq!(line_target(Align::Justify, 180.0, 200.0, false), 200.0);
        // ...а последняя строка остаётся короткой.
        assert_eq!(line_target(Align::Justify, 90.0, 200.0, true), 90.0);
        // Остальные выключки ширину строки не меняют.
        assert_eq!(line_target(Align::Left, 180.0, 200.0, false), 180.0);
        assert_eq!(line_target(Align::Right, 180.0, 200.0, false), 180.0);
        assert_eq!(line_target(Align::Center, 180.0, 200.0, false), 180.0);
        // Растяжение ограничено: короткую строку до края не тянем.
        assert_eq!(stretch_to(200.0, 100.0), 1.1);
        assert_eq!(stretch_to(200.0, 190.0), 200.0 / 190.0);
        // Строка шире плана сжимается не больше чем на десять процентов.
        assert_eq!(stretch_to(100.0, 200.0), 0.9);
        // Пустая строка не растягивается вовсе.
        assert_eq!(stretch_to(200.0, 0.0), 1.0);
    }

    #[test]
    fn an_index_is_drawn_smaller_and_higher() {
        let mut block = sample_block("текст {v0} дальше", 200.0, 1, 10.0);
        block.fragments.push(layout::InlineFragment {
            text: "12".into(),
            size: 6.0,
            rise: 3.0,
            superscript: true,
            subscript: false,
            formula: false,
            family: FontFamily::Serif,
            color: crate::ops::Rgb::default(),
        });
        let (_, runs) = styled_translation("текст {v0} дальше", &block);
        assert_eq!(runs.len(), 1);
        let (size, baseline) = piece_metrics(10.0, 100.0, Some(runs[0].style));
        assert!((size - 6.0).abs() < 0.001, "кегль индекса: {size}");
        assert!((baseline - 103.0).abs() < 0.001, "базовая линия: {baseline}");
        // Обычный текст абзаца остаётся на своей строке и своим кеглем.
        assert_eq!(piece_metrics(10.0, 100.0, None), (10.0, 100.0));
    }
    #[test]
    fn a_batch_is_split_to_fit_the_server_limits() {
        // Сервер отвергает слишком длинный запрос целиком, поэтому длинная
        // пачка режется на части — и ни один абзац не теряется.
        let texts: Vec<String> = (0..30).map(|i| format!("абзац {i}")).collect();
        let borrowed: Vec<&str> = texts.iter().map(String::as_str).collect();
        let groups = split_by_limits(&borrowed, LT_BATCH_LIMIT, LT_CHAR_LIMIT);
        assert!(groups.len() > 1, "пачка не разрезана");
        for group in &groups {
            assert!(group.len() <= LT_BATCH_LIMIT);
            let chars: usize = group.iter().map(|text| text.chars().count()).sum();
            assert!(chars <= LT_CHAR_LIMIT || group.len() == 1);
        }
        // Порядок и состав сохранились: переводы разъезжаются по страницам.
        let flat: Vec<&str> = groups.iter().flatten().copied().collect();
        assert_eq!(flat, borrowed);
    }

    #[test]
    fn a_long_paragraph_goes_alone() {
        // Резать предложение на части нельзя: перевод строится по целой
        // фразе. Длинная строка уходит отдельным запросом.
        let long = "я".repeat(LT_CHAR_LIMIT + 100);
        let texts = ["короткий".to_string(), long.clone(), "ещё".to_string()];
        let borrowed: Vec<&str> = texts.iter().map(String::as_str).collect();
        let groups = split_by_limits(&borrowed, LT_BATCH_LIMIT, LT_CHAR_LIMIT);
        assert_eq!(groups.len(), 3, "длинная строка должна идти отдельной группой");
        assert_eq!(groups[1], vec![long.as_str()]);
    }

    #[test]
    fn the_batch_limits_are_the_services_own() {
        // У DeepL пределы другие, и перенос чужих пределов сломал бы
        // запрос: сервер отвергнет его целиком.
        assert!(DEEPL_BATCH_LIMIT > LT_BATCH_LIMIT);
        assert!(DEEPL_CHAR_LIMIT > LT_CHAR_LIMIT);
    }

    #[test]
    fn a_batch_answer_is_read_in_order() {
        let json = serde_json::json!({
            "translatedText": ["первый", "второй", "третий"],
        });
        let parsed = parse_libre_batch(&json, 3, "LibreTranslate").unwrap();
        assert_eq!(parsed, vec!["первый", "второй", "третий"]);
    }

    #[test]
    fn a_batch_answer_of_the_wrong_length_is_an_error() {
        // Молчаливый перевод не из того порядка хуже отказа: страница встала
        // бы не туда. Ответ неполный — это отказ.
        let json = serde_json::json!({ "translatedText": ["первый"] });
        let error = parse_libre_batch(&json, 3, "LibreTranslate").unwrap_err();
        assert!(error.to_string().contains("вместо 3"), "{error}");
    }

    #[test]
    fn a_single_answer_is_read_as_a_batch_of_one() {
        let json = serde_json::json!({ "translatedText": "один" });
        let parsed = parse_libre_batch(&json, 1, "LibreTranslate").unwrap();
        assert_eq!(parsed, vec!["один"]);
    }

    #[test]
    fn a_run_boundary_never_cuts_a_word() {
        // Граница, попавшая на пробел перед словом, — это граница чуть раньше
        // нужной: начертание должно лечь на слово, а не уехать в предыдущее.
        let target: Vec<char> = "[This table is intended to replace Table 4 of the 2019"
            .chars()
            .collect();
        assert_eq!(snap_to_words(&target, 34, 39), (35, 40));

        // Середина слова подтягивается к его краю целиком, а не на четыре
        // знака: иначе граница оставалась внутри слова.
        let long: Vec<char> = "слово двенадцать".chars().collect();
        assert_eq!(snap_to_words(&long, 11, 13), (6, 16));
    }

    #[test]
    fn a_styled_word_stays_a_whole_word() {
        // Перевод длиннее оригинала на два знака, и границы прогона приходят
        // на знак раньше — на пробел перед словом. Без подтягивания вперёд
        // начертание легло бы на половину предыдущего слова.
        let text = "This table is intended to replace Table 4 of the 2019 ESC/EAS Guidelines. As a general concept, it is estimated that the risk of total CVD events is 2-3 times higher than the risk of fatal CVD events, although this may";
        let from = text.find("Table 4").expect("Table 4");
        let to = from + "Table 4".len();
        let mut block = sample_block(text, 300.0, 3, 9.0);
        block.styles.push(layout::StyleRun {
            from,
            to,
            family: FontFamily::SansItalic,
            color: crate::ops::Rgb::default(),
        });

        let (translated, runs) = styled_translation(&format!("[{text}]"), &block);
        assert_eq!(runs.len(), 1, "{runs:?}");
        let styled: String = translated
            .chars()
            .skip(runs[0].from)
            .take(runs[0].to - runs[0].from)
            .collect();
        assert_eq!(styled, "Table 4");
    }

    /// Хвостовые пробелы раздувают рамку объекта: колонтитул «ESC Guidelines»
    /// + 250 пробелов по рамке в зону не попадает, а по видимым чернилам —
    /// попадает, и объект снимается целиком.
    #[test]
    fn a_header_object_is_covered_by_its_ink() {
        let zone = Rect::new(42.5, 758.0, 100.6, 769.0);
        let object = Rect::new(58.9, 760.0, 533.4, 767.0);
        assert!(!covers(zone, object), "раздутая рамка в зону не попадает");
        let ink = Rect::new(58.9, 760.0, 100.4, 767.0);
        assert!(covers(zone, ink), "видимые чернила лежат в зоне");
    }

    /// Зона абзаца собрана по тесным границам знаков, а чернила — по
    /// свободным: те шире на весь интерлиньяж. По площади чернил колонтитул
    /// в зону не попадает, по меньшей из площадей — попадает.
    #[test]
    fn a_header_object_is_covered_by_its_ink_though_the_ink_is_taller() {
        let zone = Rect::new(42.5, 758.0, 100.6, 764.5);
        let ink = Rect::new(58.9, 756.5, 100.4, 766.5);
        assert!(!covers(zone, ink), "по площади чернил не проходит");
        assert!(mostly_inside(zone, ink), "по меньшей из площадей проходит");
        // Номер страницы с хвостовыми пробелами: чернила в зону не попадают.
        let page_number = Rect::new(36.9, 756.5, 52.0, 766.5);
        assert!(!mostly_inside(zone, page_number), "номер страницы не трогаем");
    }

    /// Документ с двумя потоками содержимого страницы: разрезан оператор или нет.
    fn two_stream_document(split: bool) -> lopdf::Document {
        use lopdf::dictionary;

        let mut doc = lopdf::Document::with_version("1.7");
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let parts: [&[u8]; 2] = if split {
            [b"BT /F1 12 Tf [(a)", b"] TJ ET"]
        } else {
            [b"BT /F1 12 Tf (a) Tj", b"(b) Tj ET"]
        };
        let mut contents = Vec::new();
        for part in parts {
            let id = doc.add_object(lopdf::Stream::new(dictionary! {}, part.to_vec()));
            contents.push(lopdf::Object::Reference(id));
        }
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => lopdf::Object::Reference(pages_id),
            "Contents" => lopdf::Object::Array(contents),
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => lopdf::Object::Reference(font) },
            },
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        });
        doc.objects.insert(
            pages_id,
            lopdf::Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![lopdf::Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => lopdf::Object::Reference(pages_id),
        });
        doc.trailer.set("Root", lopdf::Object::Reference(catalog));
        doc
    }

    #[test]
    fn an_operator_split_between_two_streams_is_detected() {
        // Массив `TJ` лежит в одном потоке, сам оператор — в следующем.
        let first = b"BT /F1 12 Tf [(a)".to_vec();
        let second = b"] TJ ET".to_vec();
        let mut bytes = first.clone();
        bytes.extend_from_slice(&second);
        assert!(is_split(&bytes, &[first.len(), bytes.len()]), "оператор через границу");

        // Обычный файл: потоки разрезаны между операторами.
        let first = b"BT /F1 12 Tf (a) Tj".to_vec();
        let second = b"(b) Tj ET".to_vec();
        let mut bytes = first.clone();
        bytes.extend_from_slice(&second);
        assert!(!is_split(&bytes, &[first.len(), bytes.len()]), "обычный разрез");
    }

    #[test]
    fn a_page_cut_inside_an_operator_is_joined_for_the_engine() {
        let mut doc = two_stream_document(true);
        let path = std::env::temp_dir().join("marinpdf-join-split-test.pdf");
        doc.save(&path).expect("запись исходного файла");

        let bytes = join_split_pages(&path, None, &[1]).expect("склейка");
        std::fs::write(&path, &bytes).expect("запись склеенного файла");

        let joined = pdfdoc::load(&path, None).expect("чтение");
        let page_id = pdfdoc::page_ids(&joined)[0];
        let ids = repair::page_stream_ids(&joined, page_id);
        assert_eq!(ids.len(), 1, "потоки страницы должны стать одним");

        let lopdf::Object::Stream(stream) = joined.get_object(ids[0]).expect("поток") else {
            panic!("поток содержимого");
        };
        let (content, _) = repair::stream_bytes(&joined, stream).expect("байты");
        assert_eq!(
            content, b"BT /F1 12 Tf [(a)] TJ ET",
            "байты склеиваются без разделителя"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_ordinary_page_is_left_alone() {
        let mut doc = two_stream_document(false);
        let path = std::env::temp_dir().join("marinpdf-join-plain-test.pdf");
        doc.save(&path).expect("запись");

        assert!(
            join_split_pages(&path, None, &[1]).is_none(),
            "склеивать нечего — страница идёт движку как есть"
        );

        let _ = std::fs::remove_file(&path);
    }
}
