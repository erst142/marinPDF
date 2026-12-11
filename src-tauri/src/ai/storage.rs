//! Где что лежит: настройки менеджера и сами модели.
//!
//! ## Два каталога, а не один
//!
//! * **Настройки** — `%APPDATA%\marinPDF`: реестр своих служб и файлов,
//!   выбор папки моделей. Маленькие, лежат всегда в одном месте.
//! * **Модели** — по умолчанию `%APPDATA%\marinPDF\models`, но человек может
//!   выбрать любую папку. Тяжёлые модели забивают системный диск, и вынести их
//!   на второй — обычное желание.
//!
//! Реестр раньше лежал вместе с моделями, и это было ошибкой, которая
//! проявилась бы ровно при смене папки: подключённые службы уехали бы вслед за
//! моделями или потерялись. Поэтому он переселяется в каталог настроек, а
//! старый файл подхватывается один раз при первом чтении.
//!
//! ## Смена папки переносит модели
//!
//! Иначе после смены уже скачанное выглядело бы нескачанным, и человек качал
//! бы те же сотни мегабайт второй раз. Перенос — переименованием, если папки
//! на одном томе, и копированием, если на разных. Место на новом томе
//! проверяется до первого байта, а то, что перенести не вышло, называется
//! поимённо, а не молча остаётся в старой папке.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::ai::catalog::{self, Capability};
use crate::ai::download;
use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Каталоги
// ---------------------------------------------------------------------------

/// Каталог настроек: `%APPDATA%\marinPDF`. За моделями не переезжает.
pub fn config_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("marinPDF")
}

fn default_models_dir(config: &Path) -> PathBuf {
    config.join("models")
}

/// Выбранная папка моделей — в памяти, чтобы не читать файл настроек на
/// каждом абзаце перевода: движок спрашивает путь к паре на каждом вызове.
fn cached() -> &'static RwLock<Option<PathBuf>> {
    static CACHE: OnceLock<RwLock<Option<PathBuf>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(None))
}

/// Каталог моделей: выбранный человеком или умолчание.
pub fn models_dir() -> PathBuf {
    if let Some(dir) = cached().read().ok().and_then(|guard| guard.clone()) {
        return dir;
    }
    let dir = models_dir_in(&config_dir());
    if let Ok(mut guard) = cached().write() {
        *guard = Some(dir.clone());
    }
    dir
}

fn models_dir_in(config: &Path) -> PathBuf {
    read_settings(config)
        .models_dir
        .filter(|dir| !dir.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_models_dir(config))
}

// ---------------------------------------------------------------------------
// Настройки
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    /// Папка моделей. Пусто — умолчание рядом с настройками.
    #[serde(default)]
    models_dir: Option<String>,
}

fn settings_file(config: &Path) -> PathBuf {
    config.join("ai.json")
}

fn read_settings(config: &Path) -> Settings {
    std::fs::read_to_string(settings_file(config))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_settings(config: &Path, settings: &Settings) -> AppResult<()> {
    std::fs::create_dir_all(config)?;
    let text = serde_json::to_string_pretty(settings)
        .map_err(|error| AppError::msg(format!("Не удалось записать настройки: {error}")))?;
    let file = settings_file(config);
    let temporary = file.with_extension("json.part");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, &file)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Реестр: переезд из папки моделей
// ---------------------------------------------------------------------------

/// Каталог, где лежит реестр своих служб. Заодно подхватывает старый файл.
pub fn registry_dir() -> PathBuf {
    let config = config_dir();
    migrate_registry(&config);
    config
}

/// Старый реестр лежал в папке моделей по умолчанию. Переносим один раз —
/// и только если на новом месте ещё ничего нет: затереть свежий реестр
/// старым значило бы откатить правки человека.
fn migrate_registry(config: &Path) {
    static ONCE: OnceLock<Mutex<bool>> = OnceLock::new();
    let lock = ONCE.get_or_init(|| Mutex::new(false));
    let Ok(mut done) = lock.lock() else { return };
    if *done {
        return;
    }
    *done = true;
    migrate_registry_in(config);
}

fn migrate_registry_in(config: &Path) {
    let old = default_models_dir(config).join("registry.json");
    let new = config.join("registry.json");
    if old.is_file() && !new.exists() {
        let _ = std::fs::rename(&old, &new);
    }
}

// ---------------------------------------------------------------------------
// Смена папки моделей
// ---------------------------------------------------------------------------

/// Итог смены папки.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Relocation {
    /// Сколько моделей переехало.
    pub moved: u32,
    /// Что осталось в прежней папке и почему — поимённо.
    pub left_behind: Vec<String>,
}

/// Выбирает папку моделей и переносит туда уже скачанное.
///
/// `None` или пустая строка — вернуться к умолчанию.
pub fn set_models_dir(target: Option<&str>) -> AppResult<Relocation> {
    let config = config_dir();
    let current = models_dir();
    let relocation = set_models_dir_in(&config, &current, target)?;
    if let Ok(mut guard) = cached().write() {
        *guard = Some(models_dir_in(&config));
    }
    Ok(relocation)
}

fn set_models_dir_in(config: &Path, current: &Path, target: Option<&str>) -> AppResult<Relocation> {
    let chosen = target.map(str::trim).filter(|value| !value.is_empty());
    let destination = chosen
        .map(PathBuf::from)
        .unwrap_or_else(|| default_models_dir(config));

    if same_place(current, &destination) {
        return Ok(Relocation::default());
    }
    if destination.starts_with(current) {
        // Папка внутри нынешней: перенос положил бы модели в самих себя.
        return Err(AppError::msg(
            "Новая папка лежит внутри нынешней папки моделей — выберите другую",
        ));
    }
    ensure_writable(&destination)?;

    let movable = movable_models(current);
    let bytes: u64 = movable.iter().map(|(_, size)| *size).sum();
    if !same_volume(current, &destination) {
        // Переименование места не просит, а копирование — просит всё сразу.
        download::ensure_room(bytes, crate::ai::hardware::free_space(&destination))?;
    }

    let mut relocation = Relocation::default();
    for (name, _) in movable {
        let from = current.join(&name);
        let to = destination.join(&name);
        if to.exists() {
            relocation
                .left_behind
                .push(format!("{name}: в новой папке уже есть одноимённая"));
            continue;
        }
        match move_dir(&from, &to) {
            Ok(()) => relocation.moved += 1,
            Err(error) => relocation.left_behind.push(format!("{name}: {error}")),
        }
    }

    // Настройку пишем после переноса: упади перенос на полпути, прежняя папка
    // осталась бы выбранной и рабочей.
    let mut settings = read_settings(config);
    settings.models_dir = chosen.map(str::to_string);
    write_settings(config, &settings)?;
    Ok(relocation)
}

/// Модели каталога, лежащие в `root`: имя папки и объём.
///
/// Переносим только то, что знаем, — папки с моделями каталога. Чужое, что
/// человек мог сложить рядом, не трогаем: это его файлы, а не наши.
fn movable_models(root: &Path) -> Vec<(String, u64)> {
    Capability::ALL
        .into_iter()
        .flat_map(catalog::entries)
        .filter_map(|entry| {
            let name = entry.dir.file_name()?.to_string_lossy().to_string();
            let dir = root.join(&name);
            dir.is_dir().then(|| (name, directory_size(&dir)))
        })
        .collect()
}

fn directory_size(dir: &Path) -> u64 {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

/// Переименование, а если тома разные — копирование и удаление.
fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to)?;
    // Копия готова — оригинал больше не нужен. Не удалось стереть (файл
    // держит другая программа) — это не провал переноса: модели уже на новом
    // месте, а в старом останется лишняя копия.
    let _ = std::fs::remove_dir_all(from);
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.map_err(std::io::Error::other)?;
        let relative = entry
            .path()
            .strip_prefix(from)
            .map_err(std::io::Error::other)?;
        let target = to.join(relative);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Можно ли писать в папку: создаём её и пробный файл.
fn ensure_writable(dir: &Path) -> AppResult<()> {
    std::fs::create_dir_all(dir).map_err(|error| {
        AppError::msg(format!("Не удалось создать папку {}: {error}", dir.display()))
    })?;
    let probe = dir.join(".marinpdf-probe");
    std::fs::write(&probe, b"").map_err(|_| {
        AppError::msg(format!(
            "В папку {} нельзя записывать — выберите другую",
            dir.display()
        ))
    })?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn same_place(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// На одном ли томе: по букве диска на Windows, по корню на прочих.
fn same_volume(a: &Path, b: &Path) -> bool {
    fn root(path: &Path) -> Option<std::ffi::OsString> {
        path.components()
            .next()
            .map(|component| component.as_os_str().to_ascii_uppercase())
    }
    root(a) == root(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("marinpdf-storage-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Имя папки первой пары каталога — таким её и ищет перенос.
    fn catalog_slug() -> String {
        catalog::entries(Capability::Translate)[0]
            .dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string()
    }

    #[test]
    fn without_a_choice_models_live_next_to_the_settings() {
        let config = scratch("default");
        assert_eq!(models_dir_in(&config), config.join("models"));
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn a_new_folder_takes_the_models_along() {
        let config = scratch("move");
        let current = default_models_dir(&config);
        let slug = catalog_slug();
        std::fs::create_dir_all(current.join(&slug).join("onnx")).unwrap();
        std::fs::write(current.join(&slug).join("onnx/model.onnx"), b"weights").unwrap();
        // Чужой файл рядом с моделями — его перенос не трогает.
        std::fs::write(current.join("заметки.txt"), b"mine").unwrap();

        let target = config.join("elsewhere");
        let relocation =
            set_models_dir_in(&config, &current, Some(target.to_str().unwrap())).unwrap();

        assert_eq!(relocation.moved, 1);
        assert!(relocation.left_behind.is_empty(), "{:?}", relocation.left_behind);
        assert!(target.join(&slug).join("onnx/model.onnx").is_file());
        assert!(!current.join(&slug).exists(), "модель осталась и в старой папке");
        assert!(current.join("заметки.txt").is_file(), "чужой файл тронут");
        assert_eq!(models_dir_in(&config), target);
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn an_occupied_destination_is_named_not_overwritten() {
        let config = scratch("occupied");
        let current = default_models_dir(&config);
        let target = config.join("elsewhere");
        let slug = catalog_slug();
        std::fs::create_dir_all(current.join(&slug)).unwrap();
        std::fs::write(current.join(&slug).join("config.json"), b"old").unwrap();
        std::fs::create_dir_all(target.join(&slug)).unwrap();
        std::fs::write(target.join(&slug).join("config.json"), b"new").unwrap();

        let relocation =
            set_models_dir_in(&config, &current, Some(target.to_str().unwrap())).unwrap();
        assert_eq!(relocation.moved, 0);
        assert_eq!(relocation.left_behind.len(), 1);
        assert_eq!(
            std::fs::read(target.join(&slug).join("config.json")).unwrap(),
            b"new",
            "перенос затёр то, что уже лежало на новом месте"
        );
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn a_folder_inside_the_current_one_is_refused() {
        let config = scratch("nested");
        let current = default_models_dir(&config);
        std::fs::create_dir_all(&current).unwrap();
        let inner = current.join("inner");
        let error = set_models_dir_in(&config, &current, Some(inner.to_str().unwrap()))
            .unwrap_err()
            .to_string();
        assert!(error.contains("внутри"), "{error}");
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn an_empty_choice_returns_to_the_default() {
        let config = scratch("reset");
        let current = config.join("elsewhere");
        std::fs::create_dir_all(&current).unwrap();
        write_settings(
            &config,
            &Settings {
                models_dir: Some(current.to_string_lossy().to_string()),
            },
        )
        .unwrap();
        set_models_dir_in(&config, &current, Some("   ")).unwrap();
        assert_eq!(models_dir_in(&config), default_models_dir(&config));
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn the_old_registry_moves_once_and_never_over_a_newer_one() {
        let config = scratch("registry");
        let old = default_models_dir(&config).join("registry.json");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, b"{\"old\":true}").unwrap();

        migrate_registry_in(&config);
        assert_eq!(std::fs::read(config.join("registry.json")).unwrap(), b"{\"old\":true}");
        assert!(!old.exists());

        // Старый файл появился снова — новый реестр он не затирает.
        std::fs::write(&old, b"{\"stale\":true}").unwrap();
        migrate_registry_in(&config);
        assert_eq!(std::fs::read(config.join("registry.json")).unwrap(), b"{\"old\":true}");
        std::fs::remove_dir_all(&config).ok();
    }

    #[test]
    fn volumes_are_compared_by_drive_letter() {
        assert!(same_volume(Path::new(r"C:\a"), Path::new(r"c:\b")));
        assert!(!same_volume(Path::new(r"C:\a"), Path::new(r"D:\a")));
    }
}
