//! Переводчики без ключа: адреса, которыми пользуются веб-страницы
//! переводчиков.
//!
//! Официальные адреса требуют ключа, а ключ — это учётная запись, почта и
//! согласие с условиями службы. Здесь собраны адреса, по которым работают
//! сами страницы переводчиков: ключ не нужен, но и гарантий нет — адреса
//! недокументированные, и владелец может закрыть их в любой момент.
//!
//! ## Google
//!
//! Адрес `translate_a/single` с параметром `client=gtx` отвечает без ключа.
//! Ответ — массив: первым идёт список кусков перевода, третьим — язык,
//! определённый службой, когда источник был задан как «любой».
//!
//! ## Bing
//!
//! Здесь сложнее: сам адрес перевода требует материала авторизации, а лежит
//! тот материал в странице переводчика. Материал — это ключ, токен и два
//! идентификатора запроса; живёт он около часа, поэтому страница запрашивается
//! один раз на документ, а не на каждый абзац.
//!
//! ## Чего здесь нет
//!
//! Ни одна из этих служб не обещает качества и не отвечает за сохранность
//! текста. Для документа, который нельзя отослать наружу, они не годятся —
//! локальная модель из `nmt` остаётся единственным таким выбором.
//!
//! ## Яндекс
//!
//! Адрес мобильного приложения: `translate.yandex.net/api/v1/tr.json`. Ключ не
//! нужен, но сессия нужна: служба узнаёт запрос по идентификатору, который
//! выдаёт сама же — и только если он записан слитно, без дефисов. С дефисами
//! ответ приходит `405 Session is invalid`.
//!
//! Направление «любой» служба не принимает (`501`): язык оригинала приходится
//! определять самому.
//!
//! ## MyMemory
//!
//! Служба отвечает по адресу `api.mymemory.translated.net/get` и тоже без
//! ключа. Направление задаётся строкой `en|ru`, и «любой» она не понимает
//! (`403`): язык оригинала опять же определяем сами. Ответ приходит с
//! HTML-сущностями — их надо развернуть, иначе в тексте останутся `&quot;`.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::retry::{self, Transient};
use crate::error::{AppError, AppResult};

/// Строка, которой ходит веб-страница переводчика.
///
/// Служба отличает настоящий клиент от скрипта по этой строке: без неё ответ
/// либо не приходит вовсе, либо приходит другой.
const WEB_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                              (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0";

/// Предел длины одного запроса к Bing — ровно тысяча знаков UTF-16.
///
/// Замерено на живом адресе: тысяча проходит, тысяча и один — отказ.
const BING_CHUNK_LIMIT: usize = 1000;

/// Страница переводчика Bing: оттуда берётся материал авторизации.
const BING_PAGE: &str = "https://www.bing.com/translator";

// ---------------------------------------------------------------------------
// Google
// ---------------------------------------------------------------------------

/// Предел длины одного запроса к Google — полторы тысячи знаков.
///
/// Замерено: Google отдаёт перевод и длиннее, но чем длиннее запрос, тем
/// ближе он к отказу по частоте. Короткие куски проходят там, где длинные
/// получают отказ, — а заодно один отказ не уносит с собой целый абзац.
const GOOGLE_CHUNK_LIMIT: usize = 1500;

/// Сколько раз повторяем запрос, на который служба ответила «слишком часто».
const GOOGLE_ATTEMPTS: usize = 4;

/// Переводит текст через веб-адрес Google, без ключа.
pub fn google(text: &str, source: &str, target: &str, base_url: &str) -> AppResult<String> {
    let base = if base_url.trim().is_empty() {
        crate::ai::registry::EndpointDialect::GoogleWeb.default_url()
    } else {
        base_url.trim()
    };
    let separator = if base.contains('?') { '&' } else { '?' };
    let url = format!(
        "{base}{separator}client=gtx&sl={}&tl={}&dt=t",
        google_language(source),
        google_language(target)
    );
    let mut out = String::new();
    for chunk in split(text, GOOGLE_CHUNK_LIMIT) {
        let translated = google_chunk(&url, chunk)?;
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(translated.trim());
    }
    if out.trim().is_empty() {
        return Err(AppError::msg("Google ответил пустым переводом"));
    }
    Ok(out)
}

/// Перевод одного куска — с повторами, когда служба отказывает.
///
/// Отказ по частоте — не поломка, а «слишком быстро»: через паузу он
/// проходит. Поэтому такой отказ повторяется с растущей паузой, а всё
/// остальное — нет.
fn google_chunk(url: &str, text: &str) -> AppResult<String> {
    retry::with_retries_sleeping(GOOGLE_ATTEMPTS, |_| google_request(url, text))
}

/// Один запрос к Google.
fn google_request(url: &str, text: &str) -> Result<String, Transient> {
    // Текст уходит телом, а не адресом: абзац в две тысячи знаков в адрес
    // не помещается, а обрезанный перевод хуже отказа.
    let response = super::translate::http_client()
        .map_err(|e| Transient::retryable(0, e.to_string()))?
        .post(url)
        .header("User-Agent", WEB_USER_AGENT)
        .form(&[("q", text)])
        .send()
        .map_err(|e| {
            Transient::retryable(0, format!("Служба перевода недоступна: {e}"))
        })?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(retry::retry_after_header);
    let body = response.text().map_err(|e| {
        Transient::retryable(status.as_u16(), format!("Служба перевода недоступна: {e}"))
    })?;
    if !status.is_success() {
        let mut refusal = Transient::from_status(
            status.as_u16(),
            format!(
                "Google отказал: {status}{}",
                match status.as_u16() {
                    429 => " — превышена частота запросов",
                    403 => " — доступ закрыт для этого адреса",
                    _ => "",
                }
            ),
        );
        // Служба сама сказала, сколько ждать, — верим ей.
        if let Some(wait) = retry_after {
            refusal = refusal.after(wait);
        }
        return Err(refusal);
    }
    parse_google(&body).map_err(|error| Transient::fatal(status.as_u16(), error.to_string()))
}

/// Перевод из ответа Google.
///
/// Ответ — массив, в котором первым идёт список кусков: кусок на
/// предложение. Склеивать их надо без разделителя: каждый кусок уже несёт
/// в себе знак препинания по правилам языка оригинала.
fn parse_google(body: &str) -> AppResult<String> {
    let json: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| AppError::msg(format!("Непонятный ответ Google: {e}")))?;
    let segments = json
        .get(0)
        .and_then(|value| value.as_array())
        .ok_or_else(|| AppError::msg("Google ответил без перевода"))?;
    let mut out = String::new();
    for segment in segments {
        if let Some(part) = segment.get(0).and_then(|value| value.as_str()) {
            out.push_str(part);
        }
    }
    if out.trim().is_empty() {
        return Err(AppError::msg("Google ответил пустым переводом"));
    }
    Ok(out)
}

/// Код языка для адресов Google.
///
/// Служба знает китайский как `zh-CN`, а не `zh`; остальные коды совпадают с
/// нашими. Язык оригинала «любой» оставляем как есть: служба определит его
/// сама и скажет какой в третьем поле ответа.
fn google_language(code: &str) -> String {
    match code {
        "zh" => "zh-CN".to_string(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Bing
// ---------------------------------------------------------------------------

/// Материал авторизации Bing.
#[derive(Debug, Clone)]
pub struct BingAuth {
    key: String,
    token: String,
    ig: String,
    iid: String,
    /// Когда материал протухнет.
    expires_at: Instant,
}

/// Хранилище материала авторизации на одну задачу.
///
/// Материал общий на все абзацы документа: страница переводчика — тяжёлая,
/// а запрашивать её на каждый абзац значит платить трафиком за пустоту.
/// Обновляется он сам, когда протухает или когда служба отвечает «токен
/// устарел».
#[derive(Debug, Default)]
pub struct BingSession {
    auth: Mutex<Option<BingAuth>>,
}

impl BingSession {
    /// Материал авторизации, годный к употреблению.
    ///
    /// `refresh` заставляет взять свежий: этим пользуется повтор после
    /// отказа «токен устарел».
    fn auth(&self, page_url: &str, refresh: bool) -> Result<BingAuth, Transient> {
        let mut slot = self.auth.lock().map_err(|_| {
            Transient::fatal(0, "Служба перевода: внутреннее состояние сбилось")
        })?;
        if !refresh {
            if let Some(auth) = slot.as_ref() {
                if auth.expires_at > Instant::now() {
                    return Ok(auth.clone());
                }
            }
        }
        let auth = fetch_auth(page_url)?;
        *slot = Some(auth.clone());
        Ok(auth)
    }
}

/// Переводит текст через веб-адрес Bing, без ключа.
pub fn bing(
    text: &str,
    source: &str,
    target: &str,
    page_url: &str,
    session: &BingSession,
) -> AppResult<String> {
    let page = if page_url.trim().is_empty() {
        BING_PAGE
    } else {
        page_url.trim()
    };
    let mut out = String::new();
    for chunk in split(text, BING_CHUNK_LIMIT) {
        out.push_str(&chunk_text(chunk, source, target, page, session)?);
    }
    if out.trim().is_empty() {
        return Err(AppError::msg("Bing ответил пустым переводом"));
    }
    Ok(out)
}

/// Перевод одного куска текста.
///
/// Протухший материал авторизации — единственный отказ, который стоит
/// повторить: служба отдаёт его кодом `205` внутри ответа `200`, и новый
/// материал берётся со страницы за половину секунды. Он повторяется сразу,
/// без паузы; всё прочее — уже по общему правилу повторов.
fn chunk_text(
    text: &str,
    source: &str,
    target: &str,
    page_url: &str,
    session: &BingSession,
) -> AppResult<String> {
    retry::with_retries_sleeping(retry::ATTEMPTS, |_| {
        let mut refreshed = false;
        loop {
            let auth = session.auth(page_url, refreshed)?;
            match request(text, source, target, page_url, &auth) {
                Ok(text) => return Ok(text),
                Err(BingReply::Expired) if !refreshed => {
                    refreshed = true;
                    continue;
                }
                Err(BingReply::Expired) => {
                    return Err(Transient::fatal(
                        0,
                        "Bing: материал авторизации устарел и не обновился",
                    ))
                }
                Err(BingReply::Failed(refusal)) => return Err(refusal),
            }
        }
    })
}

/// Один запрос к Bing.
fn request(
    text: &str,
    source: &str,
    target: &str,
    page_url: &str,
    auth: &BingAuth,
) -> Result<String, BingReply> {
    let url = format!(
        "{}?isVertical=1&IG={}&IID={}",
        post_url(page_url),
        auth.ig,
        auth.iid
    );
    let client = super::translate::http_client()
        .map_err(|error| BingReply::Failed(Transient::retryable(0, error.to_string())))?;
    let response = client
        .post(url)
        .header("User-Agent", WEB_USER_AGENT)
        .header("Referer", page_url)
        .form(&[
            ("fromLang", bing_language(source)),
            ("text", text.to_string()),
            ("to", bing_language(target)),
            ("token", auth.token.clone()),
            ("key", auth.key.clone()),
        ])
        .send()
        .map_err(|e| {
            BingReply::Failed(Transient::retryable(0, format!("Служба перевода недоступна: {e}")))
        })?;
    let status = response.status();
    let body = response.text().map_err(|e| {
        BingReply::Failed(Transient::retryable(
            status.as_u16(),
            format!("Служба перевода недоступна: {e}"),
        ))
    })?;
    if !status.is_success() {
        return Err(BingReply::Failed(Transient::from_status(
            status.as_u16(),
            format!("Bing отказал: HTTP {status}"),
        )));
    }
    parse_reply(&body)
}

/// Что ответил Bing.
enum BingReply {
    /// Материал авторизации протух.
    Expired,
    /// Отказ: код ответа и объяснение.
    Failed(Transient),
}

/// Перевод из ответа Bing.
///
/// Ответ — массив, в первом элементе которого лежит сам перевод. Поле
/// `statusCode` важнее кода ответа: протухший материал авторизации служба
/// отдаёт кодом `200`, а внутри пишет `205`.
fn parse_reply(body: &str) -> Result<String, BingReply> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|_| {
        BingReply::Failed(Transient::fatal(0, "Bing ответил непонятным ответом"))
    })?;
    let code = json
        .get("statusCode")
        .and_then(|value| value.as_i64())
        .or_else(|| {
            json.get(0)
                .and_then(|value| value.get("statusCode"))
                .and_then(|value| value.as_i64())
        });
    if let Some(code) = code {
        if code != 200 {
            return if code == 205 {
                Err(BingReply::Expired)
            } else {
                Err(BingReply::Failed(Transient::fatal(
                    code as u16,
                    format!("Bing отказал: код {code}"),
                )))
            };
        }
    }
    let text = json
        .get(0)
        .and_then(|value| value.get("translations"))
        .and_then(|value| value.get(0))
        .and_then(|value| value.get("text"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| {
            BingReply::Failed(Transient::fatal(0, "Bing: в ответе нет перевода"))
        })?;
    Ok(text.to_string())
}

/// Забирает материал авторизации со страницы переводчика.
fn fetch_auth(page_url: &str) -> Result<BingAuth, Transient> {
    let body = super::translate::http_client()
        .map_err(|e| Transient::retryable(0, e.to_string()))?
        .get(page_url)
        .header("User-Agent", WEB_USER_AGENT)
        .send()
        .map_err(|e| {
            Transient::retryable(0, format!("Служба перевода недоступна: {e}"))
        })?
        .text()
        .map_err(|e| {
            Transient::retryable(0, format!("Служба перевода недоступна: {e}"))
        })?;
    parse_auth(&body)
}

/// Материал авторизации из страницы переводчика.
///
/// Нужные значения лежат в конфиге страницы: `params_AbusePreventionHelper`
/// хранит ключ, токен и срок их жизни, а рядом — идентификаторы запроса `IG`
/// и `data-iid`. Их требует сам адрес перевода: без них он отвечает отказом.
fn parse_auth(body: &str) -> Result<BingAuth, Transient> {
    let abuse = regex_cell(
        &AUTH_RE,
        r#"params_AbusePreventionHelper\s*=\s*\[\s*(\d+)\s*,\s*"([^"]+)"\s*,\s*(\d+)\s*\]"#,
    )
    .map_err(|error| Transient::fatal(0, error.to_string()))?
    .captures(body)
    .ok_or_else(|| {
        Transient::fatal(
            0,
            "Bing: страница переводчика изменилась — материал авторизации не найден",
        )
    })?;
    let ig = regex_cell(&IG_RE, r#"IG\s*:\s*"([A-Fa-f0-9]+)"#)
        .map_err(|error| Transient::fatal(0, error.to_string()))?
        .captures(body)
        .ok_or_else(|| {
            Transient::fatal(
                0,
                "Bing: страница переводчика изменилась — нет идентификатора запроса",
            )
        })?;
    let iid = regex_cell(&IID_RE, r#"data-iid\s*=\s*"([^"]+)""#)
        .map_err(|error| Transient::fatal(0, error.to_string()))?
        .captures(body)
        .ok_or_else(|| {
            Transient::fatal(
                0,
                "Bing: страница переводчика изменилась — нет идентификатора страницы",
            )
        })?;

    // Срок жизни служба обещает час. Отнимаем минуту: запрос, ушедший за
    // секунду до истечения, может вернуться уже после.
    let ttl: u64 = abuse
        .get(3)
        .map(|value| value.as_str())
        .and_then(|text| text.parse().ok())
        .unwrap_or(3_600_000);
    Ok(BingAuth {
        key: capture(&abuse, 1),
        token: capture(&abuse, 2),
        ig: capture(&ig, 1),
        iid: capture(&iid, 1),
        expires_at: Instant::now() + Duration::from_millis(ttl.saturating_sub(60_000)),
    })
}

/// Адрес самого перевода: тот же хост, что и у страницы, и путь страницы
/// переводчика.
///
/// Отдельный адрес нужен потому, что страница и перевод отвечают по-разному:
/// один отдаёт вёрстку, второй — JSON.
fn post_url(page_url: &str) -> String {
    let trimmed = page_url.trim().trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(index) => format!("{}/ttranslatev3", &trimmed[..index]),
        None => format!("{trimmed}/ttranslatev3"),
    }
}

/// Код языка для адресов Bing.
///
/// Bing ждёт свои коды: `auto-detect` вместо «любого» и вариант с указанием
/// письменности для китайского. Коды вида `en-US` он не принимает вовсе —
///
/// отвечает отказом, — поэтому длинные коды обрезаются до языка.
fn bing_language(code: &str) -> String {
    match code {
        "auto" => "auto-detect".to_string(),
        "zh" => "zh-Hans".to_string(),
        "zh-TW" => "zh-Hant".to_string(),
        other => other
            .split('-')
            .next()
            .filter(|part| !part.is_empty())
            .unwrap_or(other)
            .to_string(),
    }
}

/// Делит текст на части, каждая не длиннее предела.
///
/// Режем по пробелам: разрезанное посреди слова Bing переведёт как две
/// половины, и склейка станет мусором. Метки фрагментов (`{v0}`) короткие и
/// без пробелов — при таком резе они не разрываются.
///
/// Предел меряется в UTF-16-единицах: так его считают веб-службы, у которых
/// лимит задан в знаках.
fn split(text: &str, limit: usize) -> Vec<&str> {
    split_measured(text, limit, |ch| ch.len_utf16())
}

/// То же, но предел меряется в байтах UTF-8.
///
/// Нужен службам, у которых лимит задан в байтах: у MyMemory это «Max 500
/// bytes», а русский текст в 480 знаков — это уже 960 байт, и такой запрос
/// служба не берёт.
fn split_bytes(text: &str, limit: usize) -> Vec<&str> {
    split_measured(text, limit, |ch| ch.len_utf8())
}

fn split_measured(text: &str, limit: usize, width: fn(char) -> usize) -> Vec<&str> {
    let mut parts: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut length = 0usize;
    for (index, ch) in text.char_indices() {
        let w = width(ch);
        if length + w > limit {
            // Не помещается: ищем последний пробел внутри текущей части.
            let mut cut = None;
            for (offset, c) in text[start..index].char_indices().rev() {
                if c.is_whitespace() {
                    cut = Some(start + offset + c.len_utf8());
                    break;
                }
            }
            let cut = cut.unwrap_or(index);
            parts.push(&text[start..cut]);
            // Новая часть начинается с перенесённого слова: его длину считаем
            // заново, иначе часть окажется длиннее предела.
            length = text[cut..index].chars().map(width).sum();
            start = cut;
        }
        length += w;
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    parts
}

// ---------------------------------------------------------------------------
// Яндекс
// ---------------------------------------------------------------------------

/// Предел длины одного запроса к Яндексу — четыре тысячи знаков.
///
/// Замерено на живом адресе: пять тысяч триста пятьсот знаков проходят, но
/// запас берём: длиннее ответ отдаётся медленнее, и одна долгая проверка
/// дороже, чем два коротких.
const YANDEX_CHUNK_LIMIT: usize = 4000;

/// Адрес Яндекса по умолчанию — начало пути мобильного приложения.
const YANDEX_BASE: &str = "https://translate.yandex.net/api/v1/tr.json";

/// Идентификатор сеанса Яндекса.
///
/// Служба узнаёт запрос по этому идентификатору и проверяет его по списку
/// сеансов, который сама же и ведёт. Идентификатор выдаётся при первом
/// обращении к списку языков и живёт, пока живёт сеанс.
///
/// Новый идентификатор сеанса: 32 знака без дефисов.
///
/// Именно без дефисов: с дефисами служба отвечает «сеанс недействителен»,
/// хотя по виду адрес тот же самый.
fn new_session_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Хранилище сеанса Яндекса на одну задачу.
///
/// Идентификатор сеанса раньше жил в общем для всего процесса месте, и два
/// перевода, идущие одновременно, ломали сеанс друг другу: один заводил новый
/// идентификатор, а второй продолжал работать со старым и получал отказ.
/// Сессия принадлежит службе, а служба принадлежит заданию.
#[derive(Debug, Default)]
pub struct YandexSession {
    sid: Mutex<Option<String>>,
}

impl YandexSession {
    /// Идентификатор сеанса — готовый или только что заведённый.
    ///
    /// `refresh` заставляет завести новый: этим пользуется повтор после
    /// отказа «сеанс недействителен».
    fn sid(&self, base: &str, refresh: bool) -> Result<String, Transient> {
        let mut slot = self
            .sid
            .lock()
            .map_err(|_| Transient::fatal(0, "Служба перевода: внутреннее состояние сбилось"))?;
        if !refresh {
            if let Some(sid) = slot.as_ref() {
                return Ok(sid.clone());
            }
        }
        let sid = new_session_id();
        register_session(base, &sid)?;
        *slot = Some(sid.clone());
        Ok(sid)
    }
}

/// Переводит текст через адрес Яндекса, без ключа.
pub fn yandex(
    text: &str,
    source: &str,
    target: &str,
    base_url: &str,
    session: &YandexSession,
) -> AppResult<String> {
    let base = if base_url.trim().is_empty() {
        YANDEX_BASE
    } else {
        base_url.trim().trim_end_matches('/')
    };
    // Направление «любой» служба не принимает — язык оригинала определяем сами.
    let from = if source.eq_ignore_ascii_case("auto") {
        super::translate::detect_language(text)
    } else {
        crate::nmt::normalize_language(source)
    };
    let mut out = String::new();
    for chunk in split(text, YANDEX_CHUNK_LIMIT) {
        out.push_str(&yandex_chunk(base, chunk, &from, target, session)?);
    }
    if out.trim().is_empty() {
        return Err(AppError::msg("Яндекс ответил пустым переводом"));
    }
    Ok(out)
}

/// Перевод одного куска текста.
///
/// Отказ «сеанс недействителен» — не поломка: служба заводит сеанс сама и
/// вправе забыть его раньше времени. Тогда заводим новый и повторяем сразу,
/// без паузы; всё прочее — по общему правилу повторов.
fn yandex_chunk(
    base: &str,
    text: &str,
    from: &str,
    target: &str,
    session: &YandexSession,
) -> AppResult<String> {
    retry::with_retries_sleeping(retry::ATTEMPTS, |_| {
        let mut refreshed = false;
        loop {
            let sid = session.sid(base, refreshed)?;
            match yandex_request(base, &sid, text, from, target) {
                Ok(text) => return Ok(text),
                Err(YandexReply::Expired) if !refreshed => {
                    refreshed = true;
                    continue;
                }
                Err(YandexReply::Expired) => {
                    return Err(Transient::fatal(0, "Яндекс: сеанс устарел и не обновился"))
                }
                Err(YandexReply::Failed(refusal)) => return Err(refusal),
            }
        }
    })
}

/// Заводит сеанс: служба запоминает идентификатор и отдаёт список языков.
fn register_session(base: &str, sid: &str) -> Result<(), Transient> {
    let url = format!("{base}/getLangs?sid={sid}&ui=ru&srv=android");
    let response = super::translate::http_client()
        .map_err(|e| Transient::retryable(0, e.to_string()))?
        .get(url)
        .header("User-Agent", WEB_USER_AGENT)
        .send()
        .map_err(|e| {
            Transient::retryable(0, format!("Служба перевода недоступна: {e}"))
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(Transient::from_status(
            status.as_u16(),
            format!("Яндекс не завёл сеанс: {status}"),
        ));
    }
    // Код ответа лежит в теле, а не в статусе: «сеанс недействителен» приходит
    // кодом `405` при статусе `200`. Смотреть только на статус — значило
    // считать сломанный сеанс рабочим, и весь перевод документа уходил
    // в никуда: ошибка вылезала на середине, а человек терял работу.
    let body = response.text().map_err(|e| {
        Transient::retryable(status.as_u16(), format!("Ответ Яндекса не прочитан: {e}"))
    })?;
    if !session_accepted(&body) {
        let reason = serde_json::from_str::<serde_json::Value>(&body)
            .ok()
            .and_then(|json| {
                json.get("message")
                    .and_then(|value| value.as_str())
                    .map(|text| text.to_string())
            })
            .unwrap_or_else(|| "без объяснения".to_string());
        return Err(Transient::fatal(
            0,
            format!("Яндекс не завёл сеанс: {reason}"),
        ));
    }
    Ok(())
}

/// Принял ли Яндекс сеанс.
///
/// Код ответа лежит в теле: `200` — сеанс заведён, `405` — «сеанс
/// недействителен». Разбирается тело, а не статус: статус у обоих один.
fn session_accepted(body: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|json| json.get("code").and_then(|value| value.as_i64()))
        .is_some_and(|code| code == 200)
}

/// Один запрос к Яндексу.
fn yandex_request(
    base: &str,
    sid: &str,
    text: &str,
    from: &str,
    target: &str,
) -> Result<String, YandexReply> {
    let url = format!("{base}/translate?id={sid}-0-0&srv=android&format=text");
    let client = super::translate::http_client()
        .map_err(|error| YandexReply::Failed(Transient::retryable(0, error.to_string())))?;
    let response = client
        .post(url)
        .header("User-Agent", WEB_USER_AGENT)
        .form(&[("text", text.to_string()), ("lang", format!("{from}-{target}"))])
        .send()
        .map_err(|e| {
            YandexReply::Failed(Transient::retryable(0, format!("Служба перевода недоступна: {e}")))
        })?;
    let status = response.status();
    let body = response.text().map_err(|e| {
        YandexReply::Failed(Transient::retryable(
            status.as_u16(),
            format!("Служба перевода недоступна: {e}"),
        ))
    })?;
    if !status.is_success() {
        return Err(YandexReply::Failed(Transient::from_status(
            status.as_u16(),
            format!("Яндекс отказал: HTTP {status}"),
        )));
    }
    parse_yandex(&body)
}

/// Что ответил Яндекс.
enum YandexReply {
    /// Сессия забыта службой.
    Expired,
    /// Отказ: код ответа и объяснение.
    Failed(Transient),
}

/// Перевод из ответа Яндекса.
///
/// Код ответа лежит в теле, а не в статусе: «сеанс недействителен» приходит
/// кодом `405` при статусе `200`.
fn parse_yandex(body: &str) -> Result<String, YandexReply> {
    let json: serde_json::Value = serde_json::from_str(body).map_err(|_| {
        YandexReply::Failed(Transient::fatal(0, "Яндекс ответил непонятным ответом"))
    })?;
    let code = json.get("code").and_then(|value| value.as_i64()).unwrap_or(0);
    match code {
        200 => {}
        405 => return Err(YandexReply::Expired),
        other => {
            let reason = json
                .get("message")
                .and_then(|value| value.as_str())
                .unwrap_or("без объяснения");
            return Err(YandexReply::Failed(Transient::fatal(
                other as u16,
                format!("Яндекс отказал: код {other}: {reason}"),
            )));
        }
    }
    let text = json
        .get("text")
        .and_then(|value| value.as_array())
        .and_then(|parts| parts.first())
        .and_then(|part| part.as_str())
        .ok_or_else(|| {
            YandexReply::Failed(Transient::fatal(0, "Яндекс: в ответе нет перевода"))
        })?;
    Ok(text.to_string())
}

// ---------------------------------------------------------------------------
// MyMemory
// ---------------------------------------------------------------------------

/// Предел длины одного запроса к MyMemory — 480 байт.
///
/// Служба задаёт предел в **байтах** («Max 500 bytes»), а не в знаках.
/// Русский текст в 480 знаков — это уже 960 байт, и такой запрос служба не
/// берёт. Поэтому мерим в байтах, а 480 байт — это меньше и 500 байт из
/// документации, и 500 знаков, о которых пишет сама служба в ответе: оба
/// ограничения выполняются разом.
///
/// Служба отвечает и на большее, но бесплатный доступ без адреса почты
/// ограничен по объёму в день, и крупный кусок съедает его быстрее.
const MYMEMORY_CHUNK_LIMIT: usize = 480;

/// Адрес MyMemory по умолчанию.
const MYMEMORY_BASE: &str = "https://api.mymemory.translated.net";

/// Переводит текст через MyMemory, без ключа.
pub fn mymemory(text: &str, source: &str, target: &str, base_url: &str) -> AppResult<String> {
    let base = if base_url.trim().is_empty() {
        MYMEMORY_BASE
    } else {
        base_url.trim().trim_end_matches('/')
    };
    // «Любой» служба не принимает: код ответа `403` с пояснением.
    let from = if source.eq_ignore_ascii_case("auto") {
        super::translate::detect_language(text)
    } else {
        crate::nmt::normalize_language(source)
    };
    let mut out = String::new();
    for chunk in split_bytes(text, MYMEMORY_CHUNK_LIMIT) {
        out.push_str(&mymemory_chunk(base, chunk, &from, target)?);
    }
    if out.trim().is_empty() {
        return Err(AppError::msg("MyMemory ответил пустым переводом"));
    }
    Ok(out)
}

/// Перевод одного куска текста.
///
/// Отказ по дневному пределу повтором не чинится: предел восстанавливается
/// через сутки, а не через секунду. Остальное — временная поломка, и её
/// повторять можно.
fn mymemory_chunk(base: &str, text: &str, from: &str, target: &str) -> AppResult<String> {
    retry::with_retries_sleeping(retry::ATTEMPTS, |_| {
        let url = format!(
            "{base}/get?q={}&langpair={}|{}",
            urlencode(text),
            from,
            target
        );
        let response = super::translate::http_client()
            .map_err(|e| Transient::retryable(0, e.to_string()))?
            .get(url)
            .header("User-Agent", WEB_USER_AGENT)
            .send()
            .map_err(|e| {
                Transient::retryable(0, format!("Служба перевода недоступна: {e}"))
            })?;
        let status = response.status();
        let body = response.text().map_err(|e| {
            Transient::retryable(status.as_u16(), format!("Служба перевода недоступна: {e}"))
        })?;
        if !status.is_success() {
            // 429 у этой службы — не «слишком часто», а «исчерпан дневной
            // предел»: ждать тут нечего.
            if status.as_u16() == 429 {
                return Err(Transient::fatal(
                    429,
                    "MyMemory: исчерпан дневной предел бесплатного доступа",
                ));
            }
            return Err(Transient::from_status(
                status.as_u16(),
                format!("MyMemory отказал: {status}"),
            ));
        }
        parse_mymemory(&body)
    })
}

/// Перевод из ответа MyMemory.
fn parse_mymemory(body: &str) -> Result<String, Transient> {
    let json: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| Transient::fatal(0, format!("Непонятный ответ MyMemory: {e}")))?;
    let code = json
        .get("responseStatus")
        .and_then(|value| value.as_i64())
        .unwrap_or(200);
    if code != 200 {
        let reason = json
            .get("responseDetails")
            .and_then(|value| value.as_str())
            .unwrap_or("без объяснения");
        return Err(Transient::fatal(
            code as u16,
            format!("MyMemory отказал: {reason}"),
        ));
    }
    let text = json
        .get("responseData")
        .and_then(|value| value.get("translatedText"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| Transient::fatal(0, "MyMemory ответил без перевода"))?;
    // Служба отдаёт текст с HTML-сущностями: кавычки и апострофы приходят
    // как `&quot;` и `&#39;`, и в документе они смотрелись бы мусором.
    Ok(unescape(text))
}

/// Кодирование текста для адреса.
fn urlencode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Разворачивает HTML-сущности в тексте.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(end) = rest.find(';').filter(|end| *end <= 10) else {
            // Не сущность — знак «&» остаётся знаком.
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            other => other
                .strip_prefix('#')
                .and_then(|digits| match digits.strip_prefix('x').or_else(|| digits.strip_prefix('X')) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => digits.parse::<u32>().ok(),
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Разбор страницы
// ---------------------------------------------------------------------------

static AUTH_RE: OnceLock<regex::Regex> = OnceLock::new();
static IG_RE: OnceLock<regex::Regex> = OnceLock::new();
static IID_RE: OnceLock<regex::Regex> = OnceLock::new();

/// Готовое выражение: один раз компилируется и дальше берётся из клетки.
fn regex_cell(cell: &'static OnceLock<regex::Regex>, pattern: &str) -> AppResult<regex::Regex> {
    if let Some(compiled) = cell.get() {
        return Ok(compiled.clone());
    }
    let compiled = regex::Regex::new(pattern)
        .map_err(|e| AppError::msg(format!("Непонятный ответ службы: {e}")))?;
    Ok(cell.get_or_init(|| compiled).clone())
}

/// Значение группы захвата.
fn capture(captures: &regex::Captures<'_>, index: usize) -> String {
    captures
        .get(index)
        .map(|value| value.as_str().to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Проверки
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_answer_is_split_into_sentences() {
        let body = r#"[[["Привет, мир","Hello world",null,null,10]],null,"en"]"#;
        assert_eq!(parse_google(body).unwrap(), "Привет, мир");
    }

    #[test]
    fn google_answer_without_translation_is_an_error() {
        // Пустой ответ — не перевод: вернуть его значит стереть текст.
        assert!(parse_google("[]").is_err());
        assert!(parse_google("не json").is_err());
    }

    #[test]
    fn bing_answer_is_read_from_the_first_element() {
        let body = r#"[{"translations":[{"text":"Привет, мир","to":"ru"}],"usedLLM":true}]"#;
        match parse_reply(body) {
            Ok(text) => assert_eq!(text, "Привет, мир"),
            Err(BingReply::Failed(reason)) => panic!("неожиданный отказ: {reason}"),
            Err(BingReply::Expired) => panic!("неожиданное протухание"),
        }
    }

    #[test]
    fn an_expired_token_is_told_apart_from_a_refusal() {
        // Служба отвечает кодом 200, а протухание пишет внутри: по коду
        // ответа такое не отличить, и повтор не случился бы.
        let body = r#"{"statusCode":205}"#;
        assert!(matches!(parse_reply(body), Err(BingReply::Expired)));
        let other = r#"{"statusCode":400}"#;
        assert!(matches!(parse_reply(other), Err(BingReply::Failed(_))));
    }

    #[test]
    fn auth_is_read_from_the_page_markup() {
        // Заготовка повторяет то, что лежит в конфиге страницы: идентификаторы
        // запроса и рядом — ключ с токеном.
        let body = r#"<html><script>var sg={IG:"ABC123",data-iid="translator.5023"};
            params_AbusePreventionHelper = [1794672712835,"tok-1234",3600000];</script></html>"#;
        let auth = parse_auth(body).unwrap();
        assert_eq!(auth.key, "1794672712835");
        assert_eq!(auth.token, "tok-1234");
        assert_eq!(auth.ig, "ABC123");
        assert_eq!(auth.iid, "translator.5023");
    }

    #[test]
    fn a_changed_page_is_reported_as_such() {
        // Страница переводчика может переехать: молчаливый отказ хуже
        // прямого сообщения о том, что именно сломалось.
        assert!(parse_auth("<html>ничего похожего</html>").is_err());
    }

    #[test]
    fn long_text_is_cut_by_words_and_markers_survive() {
        let text = "слово ".repeat(400);
        let parts = split(&text, 1000);
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(part.encode_utf16().count() <= 1000, "кусок длиннее предела");
        }
        // Куски, сложенные вместе, дают исходный текст.
        assert_eq!(parts.concat(), text);
    }

    #[test]
    fn a_fragment_marker_is_never_cut_in_half() {
        let text = "начало {v0} конец";
        let parts = split(text, 8);
        assert_eq!(parts.concat(), text);
        // Метка целиком в одном куске: половины метки в разных кусках быть
        // не может — иначе переводчик её не увидит и потеряет фрагмент.
        assert!(
            parts.iter().all(|part| !part.contains("{v") || part.contains("}")),
            "метка разорвана: {parts:?}"
        );
    }

    /// Предел MyMemory меряется в байтах, а не в знаках.
    ///
    /// Служба документирует «Max 500 bytes». Русский текст в 480 знаков — это
    /// 960 байт, и такой запрос она не берёт: куски надо резать по-другому.
    #[test]
    fn the_mymemory_limit_is_measured_in_bytes() {
        let text = "слово ".repeat(400);
        let parts = split_bytes(&text, MYMEMORY_CHUNK_LIMIT);
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(
                part.len() <= MYMEMORY_CHUNK_LIMIT,
                "кусок длиннее предела: {} байт",
                part.len()
            );
        }
        assert_eq!(parts.concat(), text);
    }

    /// Сессия Яндекса проверяется по телу ответа, а не по статусу.
    ///
    /// «Сеанс недействителен» приходит кодом `405` при статусе `200`: раньше
    /// такой ответ считался успешной регистрацией, и весь перевод документа
    /// затем уходил в никуда.
    #[test]
    fn a_yandex_session_is_checked_by_the_body() {
        assert!(session_accepted(r#"{"code":200,"langs":[1,2]}"#));
        assert!(
            !session_accepted(r#"{"code":405,"message":"session expired"}"#),
            "сломанный сеанс не должен считаться заведённым"
        );
        assert!(!session_accepted("не json вовсе"));
        assert!(!session_accepted("{}"));
    }

    #[test]
    fn bing_language_codes_match_the_service() {
        assert_eq!(bing_language("auto"), "auto-detect");
        assert_eq!(bing_language("zh"), "zh-Hans");
        assert_eq!(bing_language("en-US"), "en");        assert_eq!(bing_language("ru"), "ru");
    }

    #[test]
    fn google_language_codes_match_the_service() {
        assert_eq!(google_language("zh"), "zh-CN");
        assert_eq!(google_language("ru"), "ru");
        assert_eq!(google_language("auto"), "auto");
    }

    #[test]
    fn the_post_address_shares_the_page_host() {
        assert_eq!(
            post_url("https://www.bing.com/translator"),
            "https://www.bing.com/ttranslatev3"
        );
        assert_eq!(
            post_url("https://cn.bing.com/translator"),
            "https://cn.bing.com/ttranslatev3"
        );
    }

    /// Проверка против живого адреса. Запускается по требованию.
    ///
    /// Обычная проверка от сети не зависит: адрес могут закрыть или он может
    /// отвечать отказом, и падать из-за этого должна была бы не сборка.
    /// Отказ по частоте запросов — не поломка адреса.
    ///
    /// Служба считает запросы с одного адреса и после залпа закрывается на
    /// время. Живая проверка обязана отличать такой отказ от настоящей
    /// ошибки: иначе она краснеет сама по себе и мешает увидеть поломку.
    fn refused_by_rate_limit(error: &AppError) -> bool {
        error.to_string().contains("429")
    }

    #[test]
    #[ignore = "нужна сеть"]
    fn the_live_google_answers_without_a_key() {
        let translated = match google(
            "The quick brown fox jumps over the lazy dog.",
            "en",
            "ru",
            "",
        ) {
            Ok(text) => text,
            Err(error) if refused_by_rate_limit(&error) => {
                eprintln!("Google закрыл запросы по частоте: {error}");
                return;
            }
            Err(error) => panic!("перевод от Google: {error}"),
        };
        assert!(
            translated.contains("лиса") || translated.contains("быстрая"),
            "перевод не похож на перевод: {translated}"
        );
    }

    /// То же для Bing: там ещё и материал авторизации надо добыть со страницы.
    #[test]
    #[ignore = "нужна сеть"]
    fn the_live_bing_answers_without_a_key() {
        let session = BingSession::default();
        let translated = bing(
            "The quick brown fox jumps over the lazy dog.",
            "en",
            "ru",
            "",
            &session,
        )
        .expect("перевод от Bing");
        assert!(
            translated.contains("лиса") || translated.contains("быстрая"),
            "перевод не похож на перевод: {translated}"
        );
    }

    /// Проверка под нагрузкой: восемь абзацев одновременно.
    ///
    /// Общий HTTP-клиент обязан выдерживать несколько потоков сразу: перевод
    /// документа идёт пачками, и паника пришлась бы на середине книги.
    #[test]
    #[ignore = "нужна сеть"]
    fn the_live_google_survives_a_parallel_burst() {
        use rayon::prelude::*;
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(8)
            .build()
            .expect("пул потоков");
        let texts: Vec<String> = (0..8)
            .map(|index| format!("Paragraph number {index} of the technical document."))
            .collect();
        let started = std::time::Instant::now();
        let results: Vec<Option<String>> = pool.install(|| {
            texts
                .par_iter()
                .map(|text| match google(text, "en", "ru", "") {
                    Ok(text) => Some(text),
                    Err(error) if refused_by_rate_limit(&error) => None,
                    Err(error) => panic!("перевод от Google: {error}"),
                })
                .collect()
        });
        let elapsed = started.elapsed();
        let done: Vec<String> = results.into_iter().flatten().collect();
        // Залп из восьми абзацев сам вызывает лимит: отказ службы — не поломка.
        if done.is_empty() {
            eprintln!("Google закрыл запросы по частоте: залп не прошёл");
            return;
        }
        for result in &done {
            assert!(!result.trim().is_empty(), "пустой перевод в залпе");
        }
        // Время печатаем, а не проверяем: сетевой замер в тесте обязан быть
        // строгим только на одной машине, а полезен он при разборе.
        eprintln!(
            "залп из {} абзацев: {} мс ({:.1} мс на абзац)",
            done.len(),
            elapsed.as_millis(),
            elapsed.as_millis() as f64 / done.len() as f64
        );
    }

    /// Яндекс без ключа: сессия заводится сама, а перевод идёт по адресу
    /// мобильного приложения.
    #[test]
    #[ignore = "нужна сеть"]
    fn the_live_yandex_answers_without_a_key() {
        let session = YandexSession::default();
        let translated = yandex(
            "The quick brown fox jumps over the lazy dog.",
            "en",
            "ru",
            "",
            &session,
        )
        .expect("перевод от Яндекса");
        assert!(
            translated.contains("лиса") || translated.contains("быстрая"),
            "перевод не похож на перевод: {translated}"
        );
    }

    /// MyMemory без ключа: направление строкой `en|ru`.
    #[test]
    #[ignore = "нужна сеть"]
    fn the_live_mymemory_answers_without_a_key() {
        let translated = mymemory(
            "The quick brown fox jumps over the lazy dog.",
            "en",
            "ru",
            "",
        )
        .expect("перевод от MyMemory");
        assert!(
            translated.contains("лиса") || translated.contains("быстрая"),
            "перевод не похож на перевод: {translated}"
        );
    }

    /// У Яндекса и MyMemory нет направления «любой» — язык оригинала
    /// определяем сами. Проверяется именно этот путь.
    #[test]
    #[ignore = "нужна сеть"]
    fn the_live_services_take_a_detected_source() {
        let session = YandexSession::default();
        let translated = yandex(
            "The quick brown fox jumps over the lazy dog.",
            "auto",
            "ru",
            "",
            &session,
        )
        .expect("перевод от Яндекса");
        assert!(
            translated.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')),
            "в переводе нет кириллицы: {translated}"
        );

        let translated = mymemory(
            "The quick brown fox jumps over the lazy dog.",
            "auto",
            "ru",
            "",
        )
        .expect("перевод от MyMemory");
        assert!(
            translated.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я')),
            "в переводе нет кириллицы: {translated}"
        );
    }

    #[test]
    fn the_session_id_has_no_dashes() {
        // С дефисами Яндекс отвечает «сеанс недействителен», хотя адрес тот же.
        let id = new_session_id();
        assert_eq!(id.len(), 32, "идентификатор сеанса: {id}");
        assert!(!id.contains('-'), "идентификатор сеанса: {id}");
    }

    #[test]
    fn html_entities_are_unfolded() {
        assert_eq!(unescape("&quot;кавычки&quot; и &#39;апостроф&#39;"), "\"кавычки\" и 'апостроф'");
        assert_eq!(unescape("a &amp; b"), "a & b");
        // Не сущность — знак остаётся знаком.
        assert_eq!(unescape("a & b"), "a & b");
        assert_eq!(unescape("&несущность;"), "&несущность;");
    }

    #[test]
    fn a_text_is_encoded_for_an_address() {
        assert_eq!(urlencode("Hello, world!"), "Hello%2C%20world%21");
        assert_eq!(urlencode("привет"), "%D0%BF%D1%80%D0%B8%D0%B2%D0%B5%D1%82");
    }
}
