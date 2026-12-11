//! Состояние менеджера на диске: свои службы и свои файлы моделей.
//!
//! Лежит в `%APPDATA%\marinPDF\registry.json` — в каталоге настроек, а не в
//! папке моделей: папку моделей человек может перенести на другой диск, и
//! подключённые службы не должны уезжать или теряться вместе с ней. И не в
//! профиле WebView2. До этого ключ облачной службы хранился в
//! `localStorage` интерфейса, и у такого размещения два изъяна сразу: ключ
//! лежит открытым текстом в папке профиля браузера, и он же ездит через IPC на
//! каждый вызов перевода. Теперь ключ живёт в ядре и шифруется
//! [DPAPI][crate::ai::secret].
//!
//! ## Файл читается и пишется целиком
//!
//! Записей здесь единицы — службы и импортированные файлы, — а правки редкие:
//! человек подключает службу раз и пользуется ей месяцами. Поэтому никакой
//! базы, просто JSON под общим замком. Замок нужен: команды Tauri приходят из
//! пула потоков, и два одновременных сохранения без него переписали бы друг
//! друга.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::ai::catalog::Capability;
use crate::ai::gguf::GgufSummary;
use crate::ai::secret;
use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Содержимое
// ---------------------------------------------------------------------------

/// Диалект, на котором говорит служба.
///
/// Встроенные облачные переводчики — тоже диалекты, а не отдельный мир со
/// своими ключами. Раньше у них был свой угол в реестре (`provider_keys`) и
/// своя панель в окне, и у Яндекса туда не помещалось главное — каталог
/// Yandex Cloud, без которого токен пользователя не работает вовсе. Теперь
/// любая служба подключается одним окном и живёт одной записью.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndpointDialect {
    /// `POST /chat/completions` — Ollama, LM Studio, llama-server, OpenRouter
    /// и всё, что повторяет OpenAI.
    OpenAiChat,
    /// `POST /translate` — LibreTranslate и его зеркала.
    LibreTranslate,
    /// DeepL API v2. Бесплатный ключ обслуживает свой узел — адрес выбирается
    /// по ключу, если не задан явно.
    DeepL,
    /// Google Cloud Translation v2: ключ уходит параметром адреса.
    Google,
    /// Yandex Cloud Translate v2: ключ API, IAM- или OAuth-токен.
    Yandex,
    /// Google Translate без ключа: веб-адрес, которым пользуется страница
    /// переводчика. Ключ не нужен, но и гарантий нет — адрес недокументированный.
    GoogleWeb,
    /// Bing Translate без ключа: материал авторизации берётся со страницы
    /// `bing.com/translator`, а перевод — с её внутреннего адреса.
    BingWeb,
    /// Яндекс без ключа: адрес мобильного приложения. Сессия нужна, но
    /// заводится сама.
    YandexWeb,
    /// MyMemory без ключа: адрес `api.mymemory.translated.net/get`, направление
    /// задаётся строкой `en|ru`.
    MyMemory,
    /// Любая служба по шаблону: адрес, заголовки, тело и путь к ответу.
    Http,
}

impl EndpointDialect {
    /// Отвечает ли служба на вопросы, а не только переводит.
    pub fn is_chat(self) -> bool {
        self == EndpointDialect::OpenAiChat
    }

    /// Адрес, если человек его не задал. Пусто — адрес обязателен.
    pub fn default_url(self) -> &'static str {
        match self {
            // У DeepL узел зависит от ключа, поэтому пустой адрес — это
            // «выбери сам» (см. `ops::translate`), а не отсутствие адреса.
            EndpointDialect::DeepL => "",
            EndpointDialect::Google => "https://translation.googleapis.com/language/translate/v2",
            EndpointDialect::Yandex => {
                "https://translate.api.cloud.yandex.net/translate/v2/translate"
            }
            EndpointDialect::GoogleWeb => "https://translate.googleapis.com/translate_a/single",
            // У Bing адрес не один: со страницы переводчика берётся материал
            // авторизации, а сам запрос уходит на соседний адрес того же
            // хоста. Пустой адрес — значит «bing.com сам».
            EndpointDialect::BingWeb => "",
            // У Яндекса адрес один: к нему добавляются `/getLangs` и
            // `/translate`.
            EndpointDialect::YandexWeb => "https://translate.yandex.net/api/v1/tr.json",
            EndpointDialect::MyMemory => "https://api.mymemory.translated.net",
            EndpointDialect::OpenAiChat | EndpointDialect::LibreTranslate | EndpointDialect::Http => "",
        }
    }

    /// Сколько запросов этой службы можно держать одновременно.
    ///
    /// Замерено на живых адресах без ключа: Google держит шестнадцать
    /// параллельных запросов и отдаёт около шести переводов в секунду, а Bing
    /// упирается примерно в полтора перевода в секунду — сколько ни запускай,
    /// потолок один и тот же. У остальных служб есть квоты, и лавина запросов
    /// кончилась бы отказом, а не скоростью.
    ///
    /// Но шестнадцать параллельных запросов к Google — это и шестнадцать
    /// отказов по частоте: служба считает их по адресу, и после первой
    /// лавины отвечает `429` на всё подряд. Три запроса — это и быстро, и
    /// переживаемо: с повтором и паузой отказы перестают быть отказами.
    pub fn concurrency(self) -> usize {
        match self {
            EndpointDialect::GoogleWeb => 3,
            EndpointDialect::BingWeb => 4,
            // Яндекс держит несколько запросов сразу, MyMemory — один: у него
            // общий счётчик переводов на день, и лавина запросов не даёт
            // выигрыша, а только расходует его.
            EndpointDialect::YandexWeb => 4,
            EndpointDialect::MyMemory => 1,
            _ => 1,
        }
    }
}

/// Запрос к произвольной службе.
///
/// В строках допустимы подстановки `{{text}}`, `{{source}}`, `{{target}}` и
/// `{{key}}`. В тело они уходят экранированными для JSON (кавычки вокруг
/// пишет сам человек), в адрес — закодированными для URL, в заголовки — как
/// есть.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpTemplate {
    #[serde(default = "default_method")]
    pub method: String,
    /// Заголовки строками «Имя: значение».
    #[serde(default)]
    pub headers: String,
    #[serde(default)]
    pub body: String,
    /// Где в ответе JSON лежит перевод: `translations.0.text` или указатель
    /// `/translations/0/text`.
    #[serde(default)]
    pub response: String,
}

fn default_method() -> String {
    "POST".into()
}

// Вручную: производный `Default` оставил бы метод пустой строкой, не
// заглянув в `#[serde(default = "…")]`.
impl Default for HttpTemplate {
    fn default() -> Self {
        HttpTemplate {
            method: default_method(),
            headers: String::new(),
            body: String::new(),
            response: String::new(),
        }
    }
}

/// Служба, которую подключил пользователь.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEndpoint {
    pub id: String,
    pub title: String,
    pub capability: Capability,
    /// Базовый адрес вида `http://127.0.0.1:11434/v1`. Путь дописываем сами.
    pub base_url: String,
    /// Имя модели, которое служба ждёт в теле запроса.
    pub model: String,
    pub dialect: EndpointDialect,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Ключ, зашифрованный DPAPI.
    ///
    /// В интерфейс не уходит никогда: там показывается только признак «ключ
    /// задан». Отдавать ключ обратно в окно значило бы снова разложить его
    /// открытым текстом — теперь уже в памяти WebView2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sealed_key: Option<String>,
    /// Каталог Yandex Cloud. С ключом API не нужен, с IAM- и OAuth-токеном
    /// обязателен: без него служба не знает, чей это запрос.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    /// Шаблон запроса для диалекта `http`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<HttpTemplate>,
}

fn yes() -> bool {
    true
}

impl CustomEndpoint {
    pub fn has_key(&self) -> bool {
        self.sealed_key.is_some()
    }

    /// Расшифрованный ключ — только в момент запроса к службе.
    pub fn key(&self) -> Option<String> {
        self.sealed_key.as_deref().and_then(secret::unprotect)
    }

    /// Запись, которой нет в реестре: встроенный провайдер со старыми
    /// настройками или служба, которую проверяют до сохранения. Ключ к ней
    /// передаётся рядом, открытым текстом, и на диск не попадает.
    pub fn transient(
        title: &str,
        capability: Capability,
        base_url: &str,
        model: &str,
        dialect: EndpointDialect,
    ) -> CustomEndpoint {
        CustomEndpoint {
            id: String::new(),
            title: title.to_string(),
            capability,
            base_url: base_url.to_string(),
            model: model.to_string(),
            dialect,
            enabled: true,
            sealed_key: None,
            folder_id: None,
            template: None,
        }
    }

    /// То, что окно может показать и поправить, — всё, кроме ключа.
    pub fn public(&self) -> EndpointPublic {
        EndpointPublic {
            id: self.id.clone(),
            title: self.title.clone(),
            capability: self.capability,
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            dialect: self.dialect,
            enabled: self.enabled,
            has_key: self.has_key(),
            folder_id: self.folder_id.clone(),
            template: self.template.clone(),
        }
    }
}

/// Служба в том виде, в каком её видит окно: для правки в окне подключения.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointPublic {
    pub id: String,
    pub title: String,
    pub capability: Capability,
    pub base_url: String,
    pub model: String,
    pub dialect: EndpointDialect,
    pub enabled: bool,
    pub has_key: bool,
    pub folder_id: Option<String>,
    pub template: Option<HttpTemplate>,
}

/// Подпись файла на сервере в тот раз, когда мы его забирали.
///
/// По ней проверка обновлений отличает «сервер отдаёт то же самое» от
/// «выложили новые веса». Заполняется при загрузке, а не при проверке:
/// иначе первая же проверка запомнила бы новое и больше ни о чём не сказала.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSignature {
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub length: Option<u64>,
}

/// Файл модели, на который указал пользователь.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserModel {
    pub id: String,
    pub title: String,
    pub capability: Capability,
    pub path: String,
    pub summary: GgufSummary,
    /// Откуда брать новые веса. Пусто — обновления не проверяем.
    #[serde(default)]
    pub update_url: Option<String>,
    /// Что сервер отвечал при последней загрузке.
    #[serde(default)]
    pub seen: Option<FileSignature>,
    /// На сервере лежит другое.
    #[serde(default)]
    pub update_available: bool,
    /// Чем кончилась последняя проверка — текстом для окна.
    #[serde(default)]
    pub update_note: Option<String>,
    /// Когда проверяли, секунды эпохи.
    #[serde(default)]
    pub checked_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Registry {
    #[serde(default, deserialize_with = "readable")]
    pub endpoints: Vec<CustomEndpoint>,
    #[serde(default, deserialize_with = "readable")]
    pub files: Vec<UserModel>,
    /// Ключи встроенных облачных переводчиков: `deep-l`, `google` и прочие.
    ///
    /// Зашифрованы тем же DPAPI, что и ключи своих служб. Поле закрытое: из
    /// `Registry` наружу уходит только признак «ключ задан», и случайно
    /// отдать шифртекст в интерфейс не выйдет.
    ///
    /// Своя служба хранит ключ в своей же записи, а встроенному провайдеру
    /// хранить больше нечего: адрес и диалект у него заданы в коде. Запись
    /// целиком завела бы в реестре копию этих данных, которая устарела бы
    /// при первой же смене адреса службы.
    #[serde(default)]
    provider_keys: HashMap<String, String>,
}

/// Записи списка, которые разобрались, — без тех, что не разобрались.
///
/// Одна непонятная запись иначе роняла бы разбор всего файла: [`read_in`]
/// вернул бы пустой реестр, и первое же сохранение записало бы его поверх —
/// вместе со всеми службами и их ключами. Так и было бы у тех, кто подключал
/// «ИИ для модулей»: модули убраны вместе со способностью `dom-analysis`, и
/// такая служба в старом реестре больше не разбирается. Теперь она просто
/// пропадает при следующей записи, а переводчики рядом с ней остаются.
fn readable<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|item| match serde_json::from_value(item) {
            Ok(entry) => Some(entry),
            Err(error) => {
                log::warn!("запись реестра моделей пропущена: {error}");
                None
            }
        })
        .collect())
}

impl Registry {
    /// Задан ли ключ встроенного переводчика.
    pub fn has_provider_key(&self, provider: &str) -> bool {
        self.provider_keys.contains_key(provider)
    }
}

// ---------------------------------------------------------------------------
// Чтение и запись
// ---------------------------------------------------------------------------
//
// Каждая функция здесь существует в двух видах: публичная работает с
// каталогом моделей пользователя, а `*_in` — с любым каталогом. Второй вид
// нужен тестам: иначе проверить реестр можно только правкой настоящего
// `registry.json` в профиле того, кто запустил `cargo test`.

fn file_in(dir: &Path) -> PathBuf {
    dir.join("registry.json")
}

fn guard() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Разбирает файл реестра. Испорченный — это пустой реестр, а не отказ.
///
/// Ронять менеджер из-за сломанного JSON нельзя: человек тогда не доберётся ни
/// до одной модели, включая те, что лежат на диске и прекрасно работают.
fn read_in(dir: &Path) -> Registry {
    std::fs::read_to_string(file_in(dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_in(dir: &Path, registry: &Registry) -> AppResult<()> {
    std::fs::create_dir_all(dir)?;
    let file = file_in(dir);
    let text = serde_json::to_string_pretty(registry)
        .map_err(|error| AppError::msg(format!("Не удалось собрать реестр моделей: {error}")))?;

    // Через временный файл: оборванная на середине запись иначе оставила бы
    // обрубок JSON, то есть потерю всех подключённых служб разом.
    let temporary = file.with_extension("part");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, &file)?;
    Ok(())
}

/// Правка реестра целиком под одним замком: прочитать, изменить, записать.
///
/// Замок на чтение и отдельный замок на запись здесь не годятся. Два
/// одновременных сохранения прочитали бы один и тот же реестр, каждое
/// добавило бы своё, и второе молча затёрло бы службу первого. Порча файла
/// при этом исключена, а потеря данных — нет.
fn update_in<T>(dir: &Path, change: impl FnOnce(&mut Registry) -> AppResult<T>) -> AppResult<T> {
    // Отравленный замок означает, что правка упала на полпути, — но файл
    // пишется атомарно, так что на диске лежит либо прежний реестр, либо новый.
    let _lock = guard().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut registry = read_in(dir);
    let result = change(&mut registry)?;
    write_in(dir, &registry)?;
    Ok(result)
}

pub fn load() -> Registry {
    load_in(&super::storage::registry_dir())
}

fn load_in(dir: &Path) -> Registry {
    let _lock = guard().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    read_in(dir)
}

// ---------------------------------------------------------------------------
// Правки
// ---------------------------------------------------------------------------

/// Что приходит из окна при сохранении службы.
///
/// Отдельная структура от [`CustomEndpoint`] не ради красоты: здесь ключ
/// открытым текстом, там — зашифрованный, и смешивать их в одном типе значило
/// бы однажды отдать в интерфейс не то поле.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointInput {
    /// Пусто — значит новая служба.
    #[serde(default)]
    pub id: Option<String>,
    pub title: String,
    pub capability: Capability,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    pub dialect: EndpointDialect,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Пусто означает «не менять», а не «стереть»: окно ключа не знает и
    /// присылает пустое поле при любой правке названия.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub template: Option<HttpTemplate>,
}

/// Поля службы, проверенные и приведённые к виду, — общие для сохранения и
/// для проверки до сохранения. Два разбора одного окна разошлись бы на первой
/// правке, и проверенная служба сохранялась бы не той, что проверяли.
struct Checked {
    base_url: String,
    model: String,
    folder_id: Option<String>,
    template: Option<HttpTemplate>,
}

fn check_input(input: &EndpointInput) -> AppResult<Checked> {
    let raw_url = input.base_url.trim();
    let base_url = if raw_url.is_empty() && !input.dialect.default_url().is_empty() {
        input.dialect.default_url().to_string()
    } else if raw_url.is_empty()
        && matches!(input.dialect, EndpointDialect::DeepL | EndpointDialect::BingWeb)
    {
        // У DeepL и у Bing пустой адрес — это «выбери сам», а не отсутствие
        // адреса: первый сам выбирает узел по ключу, второй берёт страницу
        // переводчика с bing.com.
        String::new()
    } else {
        normalize_url(raw_url)?
    };

    let model = input.model.trim().to_string();
    if input.dialect.is_chat() && model.is_empty() {
        return Err(AppError::msg(
            "Укажите имя модели — службы ждут его в каждом запросе",
        ));
    }

    let template = if input.dialect == EndpointDialect::Http {
        let template = input.template.clone().unwrap_or_default();
        if template.response.trim().is_empty() {
            return Err(AppError::msg(
                "Укажите, где в ответе лежит перевод — например, translations.0.text",
            ));
        }
        let method = template.method.trim().to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "POST" | "PUT") {
            return Err(AppError::msg("Метод запроса — GET, POST или PUT"));
        }
        Some(HttpTemplate {
            method,
            ..template
        })
    } else {
        None
    };

    let folder_id = input
        .folder_id
        .as_deref()
        .map(str::trim)
        .filter(|folder| !folder.is_empty() && input.dialect == EndpointDialect::Yandex)
        .map(str::to_string);

    Ok(Checked {
        base_url,
        model,
        folder_id,
        template,
    })
}

/// Служба из окна — без сохранения, вместе с ключом открытым текстом.
///
/// Для кнопки «Проверить»: человек проверяет то, что видит в окне, а не то,
/// что лежит в реестре. Пустой ключ при правке сохранённой службы означает
/// «тот же, что был», поэтому и проверяется с ним.
pub fn preview(input: &EndpointInput) -> AppResult<(CustomEndpoint, Option<String>)> {
    let checked = check_input(input)?;
    let typed = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string);
    let key = typed.or_else(|| {
        input
            .id
            .as_deref()
            .and_then(endpoint)
            .and_then(|stored| stored.key())
    });
    let mut endpoint = CustomEndpoint::transient(
        input.title.trim(),
        input.capability,
        &checked.base_url,
        &checked.model,
        input.dialect,
    );
    if endpoint.title.is_empty() {
        endpoint.title = "Служба".into();
    }
    endpoint.folder_id = checked.folder_id;
    endpoint.template = checked.template;
    Ok((endpoint, key))
}

pub fn save_endpoint(input: EndpointInput) -> AppResult<Registry> {
    save_endpoint_in(&super::storage::registry_dir(), input)
}

fn save_endpoint_in(dir: &Path, input: EndpointInput) -> AppResult<Registry> {
    let Checked {
        base_url,
        model,
        folder_id,
        template,
    } = check_input(&input)?;

    // Шифруем до того, как взять замок: DPAPI не мгновенный, а держать всех
    // остальных, пока он думает, незачем.
    let fresh_key = match input.api_key.as_deref().map(str::trim) {
        Some(key) if !key.is_empty() => Some(secret::protect(key).ok_or_else(|| {
            // Не зашифровалось — отказываем. Записать ключ открытым текстом
            // нельзя, а молча сохранить службу без него хуже отказа: человек
            // увидит «сохранено» и будет разбираться, почему служба
            // отвечает 401.
            AppError::msg("Не удалось зашифровать ключ средствами Windows — служба не сохранена")
        })?),
        _ => None,
    };

    update_in(dir, |registry| {
        let existing = input
            .id
            .as_deref()
            .and_then(|id| registry.endpoints.iter().position(|e| e.id == id));

        // Идентификатор выдаём мы, а не окно: по его приставке `forget`
        // понимает, что удалять, и чужое имя увело бы удаление не туда.
        let id = existing
            .map(|index| registry.endpoints[index].id.clone())
            .unwrap_or_else(|| format!("endpoint/{}", uuid::Uuid::new_v4()));

        // Правка без ключа не стирает уже сохранённый.
        let sealed_key =
            fresh_key.or_else(|| existing.and_then(|i| registry.endpoints[i].sealed_key.clone()));

        let title = match input.title.trim() {
            "" if !model.is_empty() => model.clone(),
            "" => "Служба перевода".to_string(),
            title => title.to_string(),
        };

        let endpoint = CustomEndpoint {
            id,
            title,
            capability: input.capability,
            base_url,
            model,
            dialect: input.dialect,
            enabled: input.enabled,
            sealed_key,
            folder_id,
            template,
        };

        match existing {
            Some(index) => registry.endpoints[index] = endpoint,
            None => registry.endpoints.push(endpoint),
        }
        Ok(registry.clone())
    })
}

pub fn remove_endpoint(id: &str) -> AppResult<Registry> {
    update_in(&super::storage::registry_dir(), |registry| {
        registry.endpoints.retain(|endpoint| endpoint.id != id);
        Ok(registry.clone())
    })
}

/// Ключ встроенного переводчика — только в момент запроса к службе.
pub fn provider_key(provider: &str) -> Option<String> {
    load()
        .provider_keys
        .get(provider)
        .map(String::as_str)
        .and_then(secret::unprotect)
}

/// Сохраняет ключ встроенного переводчика. Пустой ключ — забыть его.
pub fn set_provider_key(provider: &str, key: Option<&str>) -> AppResult<Registry> {
    // Шифруем до замка: DPAPI не мгновенный, и держать остальных, пока он
    // думает, незачем.
    let sealed = match key.map(str::trim).filter(|key| !key.is_empty()) {
        Some(key) => Some(secret::protect(key).ok_or_else(|| {
            AppError::msg("Не удалось зашифровать ключ средствами Windows — он не сохранён")
        })?),
        None => None,
    };
    let provider = provider.to_string();
    update_in(&super::storage::registry_dir(), |registry| {
        match sealed {
            Some(sealed) => registry.provider_keys.insert(provider, sealed),
            None => registry.provider_keys.remove(&provider),
        };
        Ok(registry.clone())
    })
}

pub fn endpoint(id: &str) -> Option<CustomEndpoint> {
    load().endpoints.into_iter().find(|e| e.id == id)
}

/// Приставка записей, в которые переехали ключи встроенных переводчиков.
const LEGACY_PREFIX: &str = "endpoint/legacy-";

/// Запись, в которую переезжает ключ встроенного переводчика.
///
/// Имя постоянное, а не случайное: по нему интерфейс переводит свои
/// настройки со старого «провайдера yandex» на новую запись, ничего не
/// спрашивая у ядра.
pub fn legacy_id(provider: &str) -> String {
    format!("{LEGACY_PREFIX}{provider}")
}

/// Во что превращается встроенный провайдер: название, диалект, модель.
fn legacy_shape(provider: &str) -> Option<(&'static str, EndpointDialect, &'static str)> {
    Some(match provider {
        "deep-l" => ("DeepL", EndpointDialect::DeepL, ""),
        "google" => ("Google Переводчик", EndpointDialect::Google, ""),
        "yandex" => ("Яндекс Переводчик", EndpointDialect::Yandex, ""),
        "open-ai" => ("OpenAI", EndpointDialect::OpenAiChat, "gpt-4o-mini"),
        _ => return None,
    })
}

/// Переносит ключи встроенных переводчиков в обычные записи служб.
///
/// Шифртекст переезжает как есть — расшифровывать ради переноса незачем.
/// Вызывается там, где реестр читают ради окна или перевода; когда
/// переносить нечего, это одно чтение файла.
pub fn migrate_provider_keys() {
    let _ = migrate_provider_keys_in(&super::storage::registry_dir());
}

fn migrate_provider_keys_in(dir: &Path) -> AppResult<()> {
    if load_in(dir).provider_keys.is_empty() {
        return Ok(());
    }
    update_in(dir, |registry| {
        let keys = std::mem::take(&mut registry.provider_keys);
        for (provider, sealed) in keys {
            let Some((title, dialect, model)) = legacy_shape(&provider) else {
                // Незнакомое имя не выбрасываем: ключ человека дороже
                // аккуратности файла.
                registry.provider_keys.insert(provider, sealed);
                continue;
            };
            let id = legacy_id(&provider);
            match registry.endpoints.iter_mut().find(|e| e.id == id) {
                Some(existing) => existing.sealed_key = Some(sealed),
                None => registry.endpoints.push(CustomEndpoint {
                    id,
                    title: title.to_string(),
                    capability: Capability::Translate,
                    base_url: match dialect {
                        EndpointDialect::OpenAiChat => "https://api.openai.com/v1".to_string(),
                        other => other.default_url().to_string(),
                    },
                    model: model.to_string(),
                    dialect,
                    enabled: true,
                    sealed_key: Some(sealed),
                    folder_id: None,
                    template: None,
                }),
            }
        }
        Ok(())
    })
}

/// Регистрирует файл модели, разобрав его заголовок.
pub fn import_file(path: &Path, update_url: Option<&str>) -> AppResult<Registry> {
    let update_url = match update_url.map(str::trim).filter(|url| !url.is_empty()) {
        Some(url) if !url.starts_with("http://") && !url.starts_with("https://") => {
            return Err(AppError::msg(
                "Адрес источника обновлений должен начинаться с http:// или https://",
            ));
        }
        other => other.map(str::to_string),
    };
    import_file_in(&super::storage::registry_dir(), path, update_url)
}

fn import_file_in(dir: &Path, path: &Path, update_url: Option<String>) -> AppResult<Registry> {
    // Заголовок читаем до замка: на медленном диске это заметное время.
    let summary = crate::ai::gguf::read(path)?;
    let title = summary
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "Модель без названия".to_string());
    let stored = path.to_string_lossy().to_string();

    update_in(dir, |registry| {
        // Повторный импорт того же файла обновляет запись, а не плодит
        // двойников: человек нередко добавляет файл второй раз, не найдя его
        // в списке. Идентификатор при этом сохраняется — выбранная модель не
        // должна слетать из-за того, что файл перечитали.
        let id = registry
            .files
            .iter()
            .find(|model| model.path == stored)
            .map(|model| model.id.clone())
            .unwrap_or_else(|| format!("translate/file/{}", uuid::Uuid::new_v4()));
        registry.files.retain(|model| model.path != stored);
        registry.files.push(UserModel {
            id,
            title,
            // Распознавание по GGUF у нас не делается вовсе: для него нужна
            // зрительная модель и свой конвейер, которого нет.
            capability: Capability::Translate,
            path: stored,
            summary,
            update_url: update_url.clone(),
            // Файл принесли со стороны: что о нём отвечает сервер, мы ещё не
            // видели. Первая проверка сверит длину с той, что на диске.
            seen: None,
            update_available: false,
            update_note: None,
            checked_at: None,
        });
        Ok(registry.clone())
    })
}

/// Запоминает итог проверки обновлений.
pub fn set_update_state(
    id: &str,
    available: bool,
    note: Option<String>,
) -> AppResult<Registry> {
    update_in(&super::storage::registry_dir(), |registry| {
        if let Some(model) = registry.files.iter_mut().find(|model| model.id == id) {
            model.update_available = available;
            model.update_note = note;
            model.checked_at = Some(chrono::Utc::now().timestamp());
        }
        Ok(registry.clone())
    })
}

/// Отмечает, что новые веса легли на место: подпись сервера запомнена,
/// заголовок перечитан, обновление больше не ждёт.
pub fn set_downloaded(
    id: &str,
    signature: FileSignature,
    summary: GgufSummary,
) -> AppResult<Registry> {
    update_in(&super::storage::registry_dir(), |registry| {
        if let Some(model) = registry.files.iter_mut().find(|model| model.id == id) {
            model.seen = Some(signature.clone());
            model.summary = summary.clone();
            model.update_available = false;
            model.update_note = None;
            model.checked_at = Some(chrono::Utc::now().timestamp());
        }
        Ok(registry.clone())
    })
}

/// Файл модели по идентификатору.
pub fn file(id: &str) -> Option<UserModel> {
    load().files.into_iter().find(|model| model.id == id)
}

pub fn remove_file(id: &str) -> AppResult<Registry> {
    update_in(&super::storage::registry_dir(), |registry| {
        // Удаляется только запись. Сам файл принадлежит пользователю и лежит
        // там, куда он его положил, — стирать чужое по нажатию «убрать из
        // списка» нельзя.
        registry.files.retain(|model| model.id != id);
        Ok(registry.clone())
    })
}

/// Приводит адрес службы к виду, от которого можно дописывать путь.
fn normalize_url(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(AppError::msg("Укажите адрес службы"));
    }
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err(AppError::msg(
            "Адрес должен начинаться с http:// или https://",
        ));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_provider_key_lives_in_the_registry_and_not_in_plain_text() {
        let dir = scratch("provider");
        let sealed = secret::protect("sk-облачный").unwrap();
        let mut registry = Registry::default();
        registry.provider_keys.insert("deep-l".into(), sealed);
        write_in(&dir, &registry).unwrap();

        let text = std::fs::read_to_string(file_in(&dir)).unwrap();
        assert!(!text.contains("sk-облачный"), "ключ лежит открытым текстом");

        let back = read_in(&dir);
        assert!(back.has_provider_key("deep-l"));
        assert!(!back.has_provider_key("google"));
        assert_eq!(
            back.provider_keys
                .get("deep-l")
                .map(String::as_str)
                .and_then(secret::unprotect)
                .as_deref(),
            Some("sk-облачный")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_source_for_updates_must_be_an_http_address() {
        let file = std::env::temp_dir().join("marinpdf-not-a-model.gguf");
        std::fs::write(&file, "не модель".as_bytes()).unwrap();
        let error = import_file(&file, Some(r"D:\веса.gguf"))
            .unwrap_err()
            .to_string();
        std::fs::remove_file(&file).ok();
        // Разбор заголовка до этого даже не доходит: адрес проверяется первым.
        assert!(error.contains("http://"), "{error}");
    }

    #[test]
    fn an_address_loses_its_trailing_slash() {
        assert_eq!(
            normalize_url(" http://127.0.0.1:11434/v1/ ").unwrap(),
            "http://127.0.0.1:11434/v1"
        );
    }

    #[test]
    fn an_address_without_a_scheme_is_refused() {
        // Без схемы `reqwest` не соберёт запрос, а сообщение об этом пришло бы
        // на первом переводе, а не при сохранении службы.
        let error = normalize_url("127.0.0.1:11434").unwrap_err().to_string();
        assert!(error.contains("http://"), "{error}");
    }

    #[test]
    fn a_registry_survives_a_broken_file() {
        // Разбор ломается — менеджер обязан открыться пустым, а не отказать:
        // на диске могут лежать рабочие модели, до которых иначе не дойти.
        let broken: Result<Registry, _> = serde_json::from_str("{ это не json");
        assert!(broken.is_err());
        let recovered: Registry = broken.unwrap_or_default();
        assert!(recovered.endpoints.is_empty());
        assert!(recovered.files.is_empty());
    }

    #[test]
    fn an_endpoint_never_serialises_a_plaintext_key() {
        let endpoint = CustomEndpoint {
            id: "endpoint/1".into(),
            title: "Своя служба".into(),
            capability: Capability::Translate,
            base_url: "http://127.0.0.1:1234/v1".into(),
            model: "qwen".into(),
            dialect: EndpointDialect::OpenAiChat,
            enabled: true,
            sealed_key: Some("зашифрованное".into()),
            folder_id: None,
            template: None,
        };
        let text = serde_json::to_string(&endpoint).unwrap();
        // Поле называется `sealedKey`, и его содержимое — уже шифртекст.
        // Проверка держит на месте главное: открытого поля `apiKey` в
        // сериализации нет вовсе.
        assert!(!text.contains("apiKey"), "{text}");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marinpdf-registry-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn input(key: Option<&str>) -> EndpointInput {
        EndpointInput {
            id: None,
            title: "Своя служба".into(),
            capability: Capability::Translate,
            base_url: "http://127.0.0.1:11434/v1/".into(),
            model: "qwen2.5".into(),
            dialect: EndpointDialect::OpenAiChat,
            enabled: true,
            api_key: key.map(str::to_string),
            folder_id: None,
            template: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_old_provider_key_moves_into_an_ordinary_service() {
        // Ключ Яндекса из прежней версии обязан пережить переход на окно
        // подключения: терять его молча нельзя, а спрашивать заново — незачем.
        let dir = scratch("legacy");
        let mut registry = Registry::default();
        registry
            .provider_keys
            .insert("yandex".into(), secret::protect("AQVN-ключ").unwrap());
        write_in(&dir, &registry).unwrap();

        migrate_provider_keys_in(&dir).unwrap();
        let moved = load_in(&dir);
        assert!(moved.provider_keys.is_empty(), "ключ остался на старом месте");
        let service = moved
            .endpoints
            .iter()
            .find(|e| e.id == legacy_id("yandex"))
            .expect("служба Яндекса обязана появиться");
        assert_eq!(service.dialect, EndpointDialect::Yandex);
        assert_eq!(service.key().as_deref(), Some("AQVN-ключ"));
        assert!(service.base_url.starts_with("https://translate.api.cloud.yandex.net"));

        // Повторный перенос ничего не ломает и не плодит двойников.
        migrate_provider_keys_in(&dir).unwrap();
        assert_eq!(load_in(&dir).endpoints.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_service_for_the_removed_modules_does_not_take_the_translators_with_it() {
        // Реестр того, кто подключал «ИИ для модулей» до их удаления: такая
        // служба больше не разбирается, а переводчик рядом обязан уцелеть — и
        // пережить следующую запись.
        let dir = scratch("dom-analysis");
        std::fs::create_dir_all(&dir).unwrap();
        let text = r#"{
            "endpoints": [
                { "id": "endpoint/1", "title": "Переводчик", "capability": "translate",
                  "baseUrl": "https://api.openai.com/v1", "model": "gpt-4o-mini",
                  "dialect": "open-ai-chat" },
                { "id": "endpoint/2", "title": "Для модулей", "capability": "dom-analysis",
                  "baseUrl": "http://127.0.0.1:11434/v1", "model": "qwen2.5",
                  "dialect": "open-ai-chat" }
            ]
        }"#;
        std::fs::write(file_in(&dir), text).unwrap();

        let titles = |registry: &Registry| -> Vec<String> {
            registry.endpoints.iter().map(|e| e.title.clone()).collect()
        };
        assert_eq!(titles(&load_in(&dir)), ["Переводчик"]);

        update_in(&dir, |_| Ok(())).unwrap();
        assert_eq!(titles(&load_in(&dir)), ["Переводчик"]);
        let written = std::fs::read_to_string(file_in(&dir)).unwrap();
        assert!(!written.contains("dom-analysis"), "{written}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cloud_translator_needs_no_model_and_gets_its_address() {
        let mut item = input(None);
        item.dialect = EndpointDialect::Yandex;
        item.base_url = "  ".into();
        item.model = String::new();
        item.folder_id = Some(" b1g-каталог ".into());
        let checked = check_input(&item).expect("Яндекс без модели и адреса допустим");
        assert!(checked.base_url.contains("translate.api.cloud.yandex.net"));
        assert_eq!(checked.folder_id.as_deref(), Some("b1g-каталог"));
    }

    #[test]
    fn a_template_service_must_say_where_the_answer_is() {
        let mut item = input(None);
        item.dialect = EndpointDialect::Http;
        item.base_url = "https://api.example.com/translate".into();
        item.model = String::new();
        item.template = Some(HttpTemplate {
            body: r#"{"q":"{{text}}"}"#.into(),
            ..HttpTemplate::default()
        });
        let error = check_input(&item).err().expect("отказ").to_string();
        assert!(error.contains("где в ответе"), "{error}");
    }

    #[cfg(windows)]
    #[test]
    fn the_key_never_reaches_the_disk_in_plain_text() {
        let dir = scratch("plain");
        let saved = save_endpoint_in(&dir, input(Some("sk-очень-секретный"))).unwrap();

        let text = std::fs::read_to_string(file_in(&dir)).unwrap();
        assert!(!text.contains("sk-очень-секретный"), "ключ лежит открытым текстом");
        assert_eq!(
            saved.endpoints[0].key().as_deref(),
            Some("sk-очень-секретный"),
            "ключ не расшифровывается обратно"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(windows)]
    #[test]
    fn an_edit_without_a_key_keeps_the_stored_one() {
        // Окно ключа не знает и при правке названия присылает пустое поле.
        // Трактовать это как «стереть» — значит ломать службу правкой подписи.
        let dir = scratch("keep");
        let first = save_endpoint_in(&dir, input(Some("sk-1"))).unwrap();

        let mut edit = input(None);
        edit.id = Some(first.endpoints[0].id.clone());
        edit.title = "Переименованная".into();
        let second = save_endpoint_in(&dir, edit).unwrap();

        assert_eq!(second.endpoints.len(), 1, "правка создала вторую службу");
        assert_eq!(second.endpoints[0].title, "Переименованная");
        assert_eq!(second.endpoints[0].key().as_deref(), Some("sk-1"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn concurrent_saves_do_not_lose_each_other() {
        // Замок на чтение и отдельный замок на запись пропустили бы это:
        // оба потока прочли бы пустой реестр, и выжила бы одна служба.
        let dir = scratch("race");
        let handles: Vec<_> = (0..8)
            .map(|index| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let mut item = input(None);
                    item.title = format!("Служба {index}");
                    save_endpoint_in(&dir, item).unwrap();
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(load_in(&dir).endpoints.len(), 8);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_identifier_from_the_window_is_not_trusted() {
        // Приставка идентификатора решает, что удалит `forget`. Чужое имя,
        // пришедшее из окна, должно быть заменено нашим.
        let dir = scratch("id");
        let mut item = input(None);
        item.id = Some("translate/opus-mt-en-ru".into());
        let saved = save_endpoint_in(&dir, item).unwrap();
        assert!(saved.endpoints[0].id.starts_with("endpoint/"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_nameless_service_is_called_by_its_model() {
        let dir = scratch("title");
        let mut item = input(None);
        item.title = "   ".into();
        let saved = save_endpoint_in(&dir, item).unwrap();
        assert_eq!(saved.endpoints[0].title, "qwen2.5");
        std::fs::remove_dir_all(&dir).ok();
    }
}
