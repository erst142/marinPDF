//! Обновление приложения с GitHub: спросить релиз, скачать установщик, поставить.
//!
//! Релизы marinPDF лежат в `github.com/erst142/marinPDF`: тег `v<версия>`, вложение —
//! установщик `marinPDF_<версия>_x64-setup.exe`. Проверка — один запрос к
//! GitHub; версии сравниваются по числам, а не по строкам: «0.1.10» новее
//! «0.1.9».
//!
//! ## Осторожность с закачкой
//!
//! * файл качается только с GitHub и только по ссылке из вложений релиза —
//!   иначе это был бы запуск чужого файла. Проверяется и адрес после
//!   перенаправления: вложение GitHub отдаёт из своего хранилища;
//! * запускается только скачанный установщик: файл из рабочей папки с именем
//!   `*-setup.exe`. Путь приходит из окна, а окно не должно решать, что запускать;
//! * установщик запускается только после того, как файл целиком лёг на диск:
//!   оборванная закачка запускать нечего;
//! * новая версия не должна быть старше нынешней: откат — не обновление.
//!
//! ## Установка
//!
//! Установщик переписывает файлы программы, а программа их держит, пока
//! работает. Поэтому установщик запускает не она, а помощник: он ждёт, пока
//! процесс программы исчезнет, и только тогда запускает установщик в
//! молчаливом режиме (`/S`). Помощника можно отменить — если человек
//! передумал закрывать программу, установка не должна случиться позже.

use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::util;

/// Адрес последнего релиза.
const RELEASE_URL: &str = "https://api.github.com/repos/erst142/marinPDF/releases/latest";

/// Страница релиза — её открывает интерфейс, если закачать нечем.
const RELEASE_PAGE: &str = "https://github.com/erst142/marinPDF/releases/latest";

/// Домен, с которого разрешено качать установщик.
const ASSET_HOST: &str = "github.com";

/// Ответ GitHub не должен ждать веforever: сеть может быть и вовсе не включена.
const TIMEOUT: Duration = Duration::from_secs(20);

/// Сколько помощник ждёт закрытия программы, пока не сдастся.
const WAIT_LIMIT: Duration = Duration::from_secs(180);

/// Ответ GitHub — только те поля, что нужны.
///
/// Имена полей — как их отдаёт GitHub: `tag_name`, `browser_download_url`.
/// Переименовывать их в `camelCase` нельзя: разбор ответа тогда падает,
/// а ошибка выглядит как «сеть недоступна».
#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// Вложение релиза — файл установщика.
#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Что программа знает об обновлении.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// Версия, что собрана в программе.
    pub current: String,
    /// Версия последнего релиза на GitHub.
    pub latest: String,
    /// Есть ли обновление.
    pub available: bool,
    /// Что нового в релизе — текст заметок.
    pub notes: String,
    /// Страница релиза.
    pub url: String,
    /// Имя файла установщика.
    pub installer: Option<String>,
    /// Размер установщика, байты.
    pub size: Option<u64>,
}

/// Помощник, ждущий закрытия программы: его надо уметь отменить.
fn pending() -> &'static Mutex<Option<Child>> {
    static PENDING: OnceLock<Mutex<Option<Child>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(None))
}

/// Версия, что собрана в программе.
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Спрашивает GitHub о последнем релизе и сравнивает его с нынешней версией.
pub async fn check() -> AppResult<UpdateInfo> {
    let release = fetch_release().await?;
    let latest = release.tag_name.trim_start_matches(['v', 'V']).to_string();
    let current = current_version().to_string();
    let notes = release.body.clone().unwrap_or_default();
    let installer = installer_of(&release).map(|asset| (asset.name.clone(), asset.size));
    let available = !release.draft
        && !release.prerelease
        && newer(&latest, &current)
        && installer.is_some();
    Ok(UpdateInfo {
        current,
        latest,
        available,
        notes,
        url: RELEASE_PAGE.to_string(),
        installer: installer.as_ref().map(|(name, _)| name.clone()),
        size: installer.map(|(_, size)| size),
    })
}

/// Ссылка на установщик из последнего релиза.
pub async fn installer_url() -> AppResult<String> {
    let release = fetch_release().await?;
    installer_of(&release)
        .map(|asset| asset.browser_download_url.clone())
        .ok_or_else(|| AppError::msg("В релизе нет установщика"))
}

/// Скачивает установщик и возвращает путь к файлу.
///
/// Ссылка проверяется: с GitHub можно качать, с чего угодно — нет.
pub async fn download(url: &str) -> AppResult<PathBuf> {
    if !trusted(url) {
        return Err(AppError::msg("Ссылка на обновление пришла не с GitHub"));
    }
    let client = client()?;
    let answer = client
        .get(url)
        .send()
        .await
        .map_err(|error| AppError::msg(format!("GitHub не ответил: {error}")))?;
    if !answer.status().is_success() {
        return Err(AppError::msg(format!(
            "GitHub ответил кодом {}",
            answer.status().as_u16()
        )));
    }
    // Ответ может прийти с другого адреса: GitHub отдаёт вложения из
    // хранилища (`release-assets.githubusercontent.com`). Проверяем и его —
    // иначе закачка уйдёт туда, куда мы не звали.
    if let Some(host) = answer.url().host_str() {
        if !trusted_host(host) {
            return Err(AppError::msg("Закачка ушла не с GitHub"));
        }
    }
    let expected = answer.content_length().unwrap_or(0);
    let body = answer
        .bytes()
        .await
        .map_err(|error| AppError::msg(format!("Закачка прервалась: {error}")))?;
    if expected > 0 && body.len() as u64 != expected {
        return Err(AppError::msg("Файл докачался не весь"));
    }
    let dir = work_dir()?;
    let name = url
        .rsplit('/')
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or("marinPDF-setup.exe");
    let path = dir.join(name);
    std::fs::write(&path, &body)?;
    Ok(path)
}

/// Готовит установку: запускает помощника, который дождётся закрытия
/// программы и запустит установщик в молчаливом режиме.
///
/// Помощник ждёт, пока процесс программы исчезнет: установщик не может
/// переписать занятый файл. Если человек передумал закрывать программу,
/// установку отменяют — помощник ждёт недолго и уходит.
pub fn install(path: &Path) -> AppResult<()> {
    // Путь приходит из интерфейса: проверяем, что это действительно
    // скачанный установщик, а не любой файл на диске. Иначе обещание
    // «запускаем только файл с GitHub» перестаёт быть правдой.
    if !is_downloaded_installer(path) {
        return Err(AppError::msg("Это не скачанный установщик"));
    }
    let script = work_dir()?.join("install.ps1");
    std::fs::write(&script, helper_script(path, std::process::id()))?;
    // Помощник — консольная программа: запускать её надо без чёрного окна,
    // иначе оно появится поверх рабочего стола, пока идёт ожидание.
    let child = util::quiet_command("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .spawn()
        .map_err(|error| AppError::msg(format!("Помощник установки не запустился: {error}")))?;
    let mut slot = pending()
        .lock()
        .map_err(|_| AppError::msg("Помощник установки уже занят"))?;
    // Прежний помощник, если он остался, больше не нужен.
    if let Some(mut old) = slot.take() {
        let _ = old.kill();
    }
    *slot = Some(child);
    Ok(())
}

/// Отменяет подготовленную установку: помощник гасится, установщик не
/// запустится.
pub fn cancel() {
    if let Ok(mut slot) = pending().lock() {
        if let Some(mut child) = slot.take() {
            let _ = child.kill();
        }
    }
}

/// Помощник: ждёт, пока программа закроется, и запускает установщик.
///
/// Скрипт написан файлом, а не строкой в аргументах: путь к установщику
/// может содержать пробелы и кавычки, и в командной строке они разъедутся.
fn helper_script(installer: &Path, pid: u32) -> String {
    format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$deadline = (Get-Date).AddSeconds({seconds})
while ((Get-Date) -lt $deadline) {{
  if (-not (Get-Process -Id {pid} -ErrorAction SilentlyContinue)) {{
    Start-Process -FilePath '{installer}' -ArgumentList '/S'
    break
  }}
  Start-Sleep -Milliseconds 400
}}
"#,
        seconds = WAIT_LIMIT.as_secs(),
        pid = pid,
        installer = escape_ps(&installer.display().to_string()),
    )
}

/// Кавычка в пути: в строке PowerShell она удваивается.
fn escape_ps(text: &str) -> String {
    text.replace('\'', "''")
}

/// Скачанный установщик: файл в рабочей папке с именем установщика.
///
/// Проверяются обе части: папка (чтобы не запустить что попало) и имя
/// (чтобы в рабочей папке не оказалось чужого файла).
fn is_downloaded_installer(path: &Path) -> bool {
    let Ok(dir) = work_dir() else {
        return false;
    };
    let Some(parent) = path.parent() else {
        return false;
    };
    let (Ok(left), Ok(right)) = (
        std::fs::canonicalize(parent),
        std::fs::canonicalize(&dir),
    ) else {
        return false;
    };
    let name = path
        .file_name()
        .map(|part| part.to_string_lossy().to_string())
        .unwrap_or_default();
    left == right && name.ends_with("-setup.exe") && path.is_file()
}

/// Папка, где лежат закачанный установщик и скрипт помощника.
fn work_dir() -> AppResult<PathBuf> {
    let dir = std::env::temp_dir().join("marinPDF-update");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Клиент GitHub: с тайм-аутом и именем программы.
fn client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(TIMEOUT)
        .user_agent(concat!("marinPDF/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| AppError::msg(format!("Сеть недоступна: {error}")))
}

/// Последний релиз с GitHub.
async fn fetch_release() -> AppResult<Release> {
    let answer = client()?
        .get(RELEASE_URL)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
        .map_err(|error| AppError::msg(format!("GitHub не ответил: {error}")))?;
    if !answer.status().is_success() {
        return Err(AppError::msg(format!(
            "GitHub ответил кодом {}",
            answer.status().as_u16()
        )));
    }
    answer
        .json()
        .await
        .map_err(|error| AppError::msg(format!("Ответ GitHub не разобран: {error}")))
}

/// Установщик среди вложений релиза.
fn installer_of(release: &Release) -> Option<&Asset> {
    release
        .assets
        .iter()
        .find(|asset| asset.name.ends_with("-setup.exe"))
        .or_else(|| release.assets.iter().find(|asset| asset.name.ends_with(".exe")))
}

/// Ссылка с GitHub — можно качать.
fn trusted(url: &str) -> bool {
    if !url.starts_with("https://") {
        return false;
    }
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_string))
        .map(|host| trusted_host(&host))
        .unwrap_or(false)
}

/// Домен, с которого можно брать установщик.
///
/// Кроме самого `github.com` — его хранилище вложений
/// (`objects.githubusercontent.com`): GitHub отдаёт файл оттуда, и это
/// по-прежнему GitHub.
fn trusted_host(host: &str) -> bool {
    host == ASSET_HOST
        || host.ends_with(&format!(".{ASSET_HOST}"))
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com")
}

/// Разбор версии: числа до первого не-числа.
fn parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .map(|part| {
            part.chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>()
                .parse()
                .unwrap_or(0)
        })
        .collect()
}

/// Новее ли `candidate`, чем `current`.
fn newer(candidate: &str, current: &str) -> bool {
    let (left, right) = (parts(candidate), parts(current));
    for index in 0..left.len().max(right.len()) {
        let newer = left.get(index).copied().unwrap_or(0);
        let older = right.get(index).copied().unwrap_or(0);
        if newer != older {
            return newer > older;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn ten_is_newer_than_nine() {
        assert!(newer("0.1.10", "0.1.9"));
        assert!(!newer("0.1.9", "0.1.10"));
    }

    #[test]
    fn the_tag_does_not_matter() {
        assert!(newer("v0.2.0", "0.1.10"));
        assert!(!newer("v0.1.10", "0.1.10"));
    }

    #[test]
    fn a_shorter_version_is_older() {
        assert!(newer("0.2", "0.1.10"));
        assert!(!newer("0.1", "0.1.10"));
    }

    #[test]
    fn only_github_is_trusted() {
        assert!(trusted("https://github.com/erst142/marinPDF/releases/download/v0.2.0/a.exe"));
        assert!(!trusted("https://example.com/a.exe"));
        assert!(!trusted("http://github.com/a.exe"));
        assert!(!trusted("https://github.com.evil.net/a.exe"));
    }

    #[test]
    fn the_helper_waits_for_this_process() {
        let script = helper_script(
            Path::new(r"C:\Program Files\marinPDF\setup.exe"),
            std::process::id(),
        );
        assert!(script.contains(&std::process::id().to_string()));
        assert!(script.contains("Start-Process"));
        assert!(script.contains("'/S'"));
    }

    #[test]
    fn a_quote_in_the_path_is_escaped() {
        let script = helper_script(Path::new(r"C:\Users\O'Brien\setup.exe"), 1);
        assert!(script.contains("O''Brien"));
    }

    #[test]
    fn the_helper_runs_the_installer_after_the_program_closes() {
        // Настоящая проверка ожидания: пока «программа» жива, установщик
        // не запускается; как только она закрылась — запускается.
        let dir = work_dir().expect("рабочая папка");
        let marker = dir.join("marker-test.txt");
        let installer = dir.join("fake-setup.cmd");
        let _ = std::fs::remove_file(&marker);
        std::fs::write(
            &installer,
            format!(
                "@echo off\r\necho готово > \"{}\"\r\n",
                marker.display()
            ),
        )
        .expect("подставной установщик записан");
        let script = dir.join("helper-test.ps1");
        // «Программа» — посторонний процесс, который живёт три секунды.
        let mut program = Command::new("powershell")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 3"])
            .spawn()
            .expect("подставная программа запущена");
        std::fs::write(&script, helper_script(&installer, program.id()))
            .expect("скрипт помощника записан");
        let mut helper = Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .spawn()
            .expect("помощник запущен");
        // Программа ещё жива — установщик запускаться не должен.
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!marker.is_file(), "пока программа жива, установщик не запущен");
        let _ = program.wait();
        // Программа закрылась — установщик должен запуститься.
        for _ in 0..40 {
            if marker.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        assert!(marker.is_file(), "после закрытия программы установщик запущен");
        let _ = helper.wait();
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_file(&installer);
        let _ = std::fs::remove_file(&script);
    }

    #[test]
    fn the_storage_of_github_is_trusted_too() {
        // Вложение GitHub отдаётся из хранилища: адрес меняется, а
        // наша проверка должна это пропустить — но только его.
        assert!(trusted_host("objects.githubusercontent.com"));
        assert!(trusted_host("release-assets.githubusercontent.com"));
        assert!(!trusted_host("github.com.evil.net"));
        assert!(!trusted_host("evil-githubusercontent.com"));
    }

    #[test]
    fn only_the_downloaded_installer_is_installed() {
        let dir = work_dir().expect("рабочая папка");
        let good = dir.join("marinPDF_0.2.0_x64-setup.exe");
        std::fs::write(&good, b" MZ").expect("файл записан");
        assert!(is_downloaded_installer(&good));
        // Чужой файл в рабочей папке — не установщик.
        let wrong_name = dir.join("marinPDF_0.2.0_x64-helper.exe");
        std::fs::write(&wrong_name, b" MZ").expect("файл записан");
        assert!(!is_downloaded_installer(&wrong_name));
        // Файл из другой папки — тоже не установщик.
        let elsewhere = std::env::temp_dir().join("marinPDF-0.2.0_x64-setup.exe");
        std::fs::write(&elsewhere, b" MZ").expect("файл записан");
        assert!(!is_downloaded_installer(&elsewhere));
        let _ = std::fs::remove_file(&good);
        let _ = std::fs::remove_file(&wrong_name);
        let _ = std::fs::remove_file(&elsewhere);
    }

    #[test]
    fn the_answer_of_github_is_read() {
        // Настоящий ответ GitHub: имена полей с подчёркиваниями. Если
        // переименовать их в camelCase, разбор ответа падает — и ошибка
        // выглядит как «сеть недоступна».
        let answer = r#"{
            "tag_name": "v0.2.0",
            "body": "Что нового",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "marinPDF_0.2.0_x64-setup.exe",
                    "browser_download_url": "https://github.com/erst142/marinPDF/releases/download/v0.2.0/marinPDF_0.2.0_x64-setup.exe",
                    "size": 32474881
                }
            ]
        }"#;
        let release: Release = serde_json::from_str(answer).expect("ответ GitHub разобран");
        assert_eq!(release.tag_name, "v0.2.0");
        assert_eq!(release.body.as_deref(), Some("Что нового"));
        let installer = installer_of(&release).expect("установщик найден");
        assert_eq!(installer.name, "marinPDF_0.2.0_x64-setup.exe");
        assert_eq!(installer.size, 32474881);
        assert!(trusted(&installer.browser_download_url));
    }
}
