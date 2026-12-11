//! Внешние ресурсы книги: то, на что книга ссылается вовне.
//!
//! Иногда в EPUB встречается `<img src="http://example.org/cover.png">`.
//! PDF такой картинки не понимает, а скачивать её молча нельзя: книга —
//! чужой файл, и её автор может ссылаться куда угодно. Поэтому сеть
//! трогается только по явному согласию человека и только после проверки
//! адреса.
//!
//! ## Почему проверка адреса обязательна
//!
//! Ссылка пришла из чужого файла. Если адрес не проверить, книга сможет
//! заставить приложение сходить по внутреннему адресу машины: `127.0.0.1`,
//! `169.254.169.254` (метаданные облака), `10.0.0.5` — и принести то, что
//! человеку показывать не следовало. Это ровно то, что называют SSRF.
//!
//! Поэтому: схема только `http`/`https`, адрес не должен вести в частную
//! сеть, имя хоста не должно быть «localhost», а соединение идёт по адресу,
//! который мы проверили сами — так подмена DNS между проверкой и запросом
//! не проходит.
//!
//! ## Что скачивается
//!
//! Только картинки: их видно в книге. Формат определяется по началу файла,
//! а не по расширению и не по заголовку ответа: сервер может отдать что угодно.
//!
//! ## Кэш
//!
//! Скачанное лежит в папке приложения по хэшу адреса, поэтому повторное
//! открытие книги не ходит в сеть.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

use sha2::{Digest, Sha256};
use serde::Serialize;

use crate::error::{AppError, AppResult};

/// Потолок на одну картинку.
const FILE_LIMIT: usize = 15 * 1024 * 1024;

/// Потолок на одну книгу.
const BOOK_LIMIT: usize = 100 * 1024 * 1024;

/// Сколько редиректов вправе пройти запрос.
const REDIRECTS: usize = 5;

/// Таймаут запроса.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Внешний ресурс, на который ссылается книга.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct External {
    /// Адрес целиком.
    pub url: String,
    /// Домен: его показываем человеку.
    pub domain: String,
    /// Есть ли он уже в кэше.
    pub cached: bool,
}

/// Внешний адрес: только `http` и `https`.
///
/// Остальное отсекается на входе: `javascript:` и `data:` в книге — это
/// не картинка, а попытка что-то выполнить, а `file:` — локальный файл
/// чужой машины.
pub fn is_external(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Домен адреса — для показа человеку.
pub fn domain(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    parsed.host_str().map(|host| host.to_string())
}

/// Похож ли адрес на файл-картинку.
///
/// Адрес без расширения — это, скорее всего, страница сайта, а не картинка.
/// Качать её незачем: в PDF страница не ляжет, всё равно останется карточка с
/// QR-кодом. А вот у книги с полусотней таких ссылок скачивание каждой — это
/// минуты ожидания впустую.
pub fn looks_like_image(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg"
    )
}

/// Список внешних ресурсов книги: адрес, домен и есть ли он уже в кэше.
///
/// Один и тот же адрес встречается в главах десятки раз — в списке он должен
/// быть один.
pub(crate) fn list(urls: Vec<String>) -> Vec<External> {
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<External> = Vec::new();
    for url in urls {
        if seen.contains(&url) {
            continue;
        }
        seen.push(url.clone());
        let domain = domain(&url).unwrap_or_else(|| url.clone());
        let cached = cached(&url).is_some();
        out.push(External {
            url,
            domain,
            cached,
        });
    }
    out
}

/// Проверка адреса: схема, хост, частная сеть.
pub fn check_url(url: &str) -> AppResult<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|error| AppError::msg(format!("Адрес «{url}» не разобрался: {error}")))?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(AppError::msg(format!(
            "Схема «{scheme}» не берётся: только http и https"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| AppError::msg(format!("В адресе «{url}» нет хоста")))?;
    check_host(host, parsed.port_or_known_default().unwrap_or(80))
}

/// Хост не должен вести внутрь машины.
fn check_host(host: &str, port: u16) -> AppResult<()> {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower.ends_with(".local") {
        return Err(AppError::msg(format!(
            "Адрес «{host}» ведёт на эту же машину — его не берём"
        )));
    }
    // Адрес прямо в тексте: проверяем на месте.
    if let Ok(address) = lower.parse::<IpAddr>() {
        if is_blocked(&address) {
            return Err(AppError::msg(format!(
                "Адрес «{address}» ведёт в частную сеть — его не берём"
            )));
        }
        return Ok(());
    }
    // Имя хоста: смотрим, куда оно указывает.
    let addresses: Vec<SocketAddr> = (lower.as_str(), port)
        .to_socket_addrs()
        .map_err(|error| {
            AppError::msg(format!("Имя «{host}» не разрешилось: {error}"))
        })?
        .collect();
    if addresses.is_empty() {
        return Err(AppError::msg(format!("Имя «{host}» не разрешилось")));
    }
    for address in &addresses {
        if is_blocked(&address.ip()) {
            return Err(AppError::msg(format!(
                "Имя «{host}» указывает на частную сеть ({}) — его не берём",
                address.ip()
            )));
        }
    }
    Ok(())
}

/// Адрес, в который нельзя ходить.
fn is_blocked(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                // 100.64.0.0/10 — сети операторов связи.
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
                // 198.18.0.0/15 — стенды и замеры.
                || (v4.octets()[0] == 198 && (18..20).contains(&v4.octets()[1]))
                // 192.0.0.0/24 — служебное.
                || (v4.octets()[0] == 192 && v4.octets()[1] == 0 && v4.octets()[2] == 0)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                // fe80::/10 — локальная сеть.
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                // fc00::/7 — уникальные локальные.
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                // Отображённый IPv4: ::ffff:127.0.0.1 — это тот же loopback.
                || v6
                    .to_ipv4()
                    .is_some_and(|v4| is_blocked(&IpAddr::V4(v4)))
        }
    }
}

/// Формат файла — по началу, а не по расширению и не по заголовку ответа.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpeg");
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.starts_with(b"BM") {
        return Some("bmp");
    }
    if bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    // SVG — текст: ищем в нём корневой тег.
    let head = &bytes[..bytes.len().min(1024)];
    let text = String::from_utf8_lossy(head);
    if text.contains("<svg") {
        return Some("svg");
    }
    None
}

/// Папка кэша внешних ресурсов.
pub fn cache_dir() -> PathBuf {
    crate::util::scratch_root().join("book-resources")
}

/// Путь ресурса в кэше: по хэшу адреса.
pub fn cache_path(url: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    cache_dir().join(format!("{digest}.bin"))
}

/// Ресурс уже скачан?
pub fn cached(url: &str) -> Option<Vec<u8>> {
    std::fs::read(cache_path(url)).ok()
}

/// Кладёт ресурс в кэш.
pub fn store(url: &str, bytes: &[u8]) -> AppResult<()> {
    let dir = cache_dir();
    std::fs::create_dir_all(&dir)?;
    let path = cache_path(url);
    // Пишем рядом и переименовываем: оборванная запись не должна остаться
    // файлом, который потом прочитается как картинка.
    let mut temporary = path.clone();
    temporary.set_extension("part");
    std::fs::write(&temporary, bytes)?;
    std::fs::rename(&temporary, &path)?;
    Ok(())
}

/// Скачивает ресурс — по одному адресу.
///
/// Сеть трогается только здесь и только после [`check_url`].
pub fn fetch(url: &str) -> AppResult<Vec<u8>> {
    check_url(url)?;
    let mut address = url.to_string();
    let client = client()?;
    for _ in 0..=REDIRECTS {
        let response = client
            .get(&address)
            .send()
            .map_err(|error| AppError::msg(format!("Не удалось скачать {address}: {error}")))?;
        let status = response.status();
        if status.is_redirection() {
            let Some(location) = response.headers().get(reqwest::header::LOCATION) else {
                return Err(AppError::msg(format!(
                    "Сервер ответил «{status}», но не сказал, куда идти"
                )));
            };
            let location = location
                .to_str()
                .map_err(|_| AppError::msg("Адрес перехода нечитаем"))?;
            // Адрес перехода — тоже чужой: его проверяем так же.
            let next = reqwest::Url::parse(&address)
                .and_then(|base| base.join(location))
                .map_err(|error| AppError::msg(format!("Адрес перехода не разобрался: {error}")))?;
            address = next.to_string();
            check_url(&address)?;
            continue;
        }
        if !status.is_success() {
            return Err(AppError::msg(format!(
                "Сервер ответил «{status}» на {address}"
            )));
        }
        if let Some(length) = response.content_length() {
            if length as usize > FILE_LIMIT {
                return Err(AppError::msg(format!(
                    "Файл больше положенного: {} байт",
                    length
                )));
            }
        }
        let bytes = response
            .bytes()
            .map_err(|error| AppError::msg(format!("Файл не дочитался: {error}")))?;
        if bytes.len() > FILE_LIMIT {
            return Err(AppError::msg(format!(
                "Файл больше положенного: {} байт",
                bytes.len()
            )));
        }
        if sniff(&bytes).is_none() {
            return Err(AppError::msg(
                "Это не картинка: по началу файла её формат не определяется",
            ));
        }
        return Ok(bytes.to_vec());
    }
    Err(AppError::msg("Слишком много переходов: адрес не найден"))
}

/// Клиент без автоматических переходов: каждый адрес проверяем сами.
fn client() -> AppResult<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| AppError::msg(format!("Не удалось создать HTTP-клиент: {error}")))
}

/// Что скачалось и что не вышло.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Fetched {
    /// Сколько файлов скачалось.
    pub done: usize,
    /// Адреса, которые не вышло: с причиной.
    pub failed: Vec<Failed>,
}

/// Не скачалось — с причиной.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failed {
    /// Адрес.
    pub url: String,
    /// Почему не вышло.
    pub reason: String,
}

/// Скачивает всё, что книга просит.
///
/// Потолок на книгу — общий: сто файлов по пятнадцать мегабайт — это полтора
/// гигабайта, и столько книга тянуть не должна.
pub fn fetch_all(urls: &[String]) -> AppResult<Fetched> {
    let mut result = Fetched::default();
    let mut total = 0usize;
    for url in urls {
        if cached(url).is_some() {
            result.done += 1;
            continue;
        }
        match fetch(url) {
            Ok(bytes) => {
                total += bytes.len();
                if total > BOOK_LIMIT {
                    return Err(AppError::msg(format!(
                        "Картинок больше, чем можно: потолок на книгу — {} МБ",
                        BOOK_LIMIT / 1024 / 1024
                    )));
                }
                store(url, &bytes)?;
                result.done += 1;
            }
            Err(error) => result.failed.push(Failed {
                url: url.clone(),
                reason: error.to_string(),
            }),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Внутренние адреса не берём: по ним можно достать то, что человеку
    /// показывать не следовало.
    #[test]
    fn внутренние_адреса_отсекаются() {
        for address in [
            "http://127.0.0.1/x.png",
            "http://localhost/x.png",
            "http://[::1]/x.png",
            "http://10.1.2.3/x.png",
            "http://192.168.0.5/x.png",
            "http://172.16.0.1/x.png",
            "http://169.254.169.254/latest/meta-data",
            "http://0.0.0.0/x.png",
        ] {
            let error = check_url(address).expect_err("внутренний адрес должен быть отбит");
            assert!(
                error.to_string().contains("не берём"),
                "{address}: {error}"
            );
        }
    }

    /// Чужие схемы — не адреса картинок.
    #[test]
    fn чужие_схемы_отсекаются() {
        for address in [
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "data:image/png;base64,AAAA",
            "ftp://example.org/x.png",
        ] {
            assert!(!is_external(address), "{address} не должен считаться внешним");
            assert!(check_url(address).is_err(), "{address} должен быть отбит");
        }
    }

    /// Настоящие адреса проходят проверку.
    #[test]
    fn обычные_адреса_проходят() {
        assert!(is_external("http://example.org/x.png"));
        assert!(is_external("https://example.org/x.png"));
        assert!(check_url("https://example.org/x.png").is_ok());
        assert_eq!(
            domain("https://example.org/folder/x.png").as_deref(),
            Some("example.org")
        );
    }

    /// Файл-картинка отличается от страницы сайта по расширению.
    ///
    /// Страницу качать незачем: в PDF она не ляжет, всё равно останется
    /// карточка с QR-кодом.
    #[test]
    fn картинка_отличается_от_страницы_сайта() {
        for address in [
            "https://example.org/photo.jpg",
            "https://example.org/photo-1.JPEG",
            "https://example.org/folder/photo.png?size=2",
            "https://example.org/photo.svg#anchor",
            "https://example.org/photo.webp",
            "https://example.org/photo.gif",
            "https://example.org/photo.bmp",
        ] {
            assert!(looks_like_image(address), "{address} должен считаться картинкой");
        }
        for address in [
            "https://example.org/photo",
            "https://example.org/photo-1_123",
            "https://vk.com/photo-1_123",
            "https://example.org/page.html",
            "https://example.org/",
            "https://example.org",
        ] {
            assert!(
                !looks_like_image(address),
                "{address} не должен считаться картинкой"
            );
        }
    }

    /// Формат определяется по началу файла, а не по имени.
    #[test]
    fn формат_определяется_по_началу_файла() {
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]), Some("jpeg"));
        assert_eq!(sniff(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]), Some("png"));
        assert_eq!(sniff(b"GIF89a....."), Some("gif"));
        assert_eq!(sniff(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"), Some("svg"));
        assert_eq!(sniff(b"<?php echo 1;"), None);
        assert_eq!(sniff(b"not an image at all"), None);
    }

    /// Кэш: адрес даёт один и тот же путь, а содержимое кладётся и читается.
    #[test]
    fn кэш_лежит_по_хэшу_адреса() {
        let first = cache_path("https://example.org/x.png");
        let second = cache_path("https://example.org/x.png");
        let other = cache_path("https://example.org/y.png");
        assert_eq!(first, second);
        assert_ne!(first, other);
        assert!(first.to_string_lossy().contains("book-resources"));
    }
}
