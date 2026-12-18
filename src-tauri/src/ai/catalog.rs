//! Каталог: модели, которые мы умеем скачать и запустить сами.
//!
//! Правило у каталога одно и оно жёсткое: **в списке лежит только то, что
//! работает**. Кнопка «Скачать» рядом с моделью, которую потом нечем запустить,
//! — это не задел на будущее, а обманутый человек и сотня мегабайт мусора в
//! его профиле.
//!
//! ## Как это правило держится
//!
//! У каждой записи есть [контракт][Contract] — название кода, который умеет
//! подать модели вход и разобрать выход. Контракт — закрытое перечисление:
//! запись с незнакомым контрактом не разбирается вовсе, и не только в файле
//! пользователя, но и во встроенном списке. Встроенный список лежит в
//! `catalog.json` рядом с этим файлом и разбирается **тем же** кодом, что и
//! каталог пользователя; тест разбирает его при каждом прогоне. Опечатка в
//! контракте поэтому не доживает до сборки, а не всплывает у человека после
//! загрузки.
//!
//! ## Почему встроенный список — JSON, а не код
//!
//! Раньше он был кодом, и у своего каталога был второй, отдельный разбор. Два
//! разбора одного и того же однажды разошлись бы: во встроенной записи
//! появилось бы поле, которого не понимает пользовательская, или наоборот.
//!
//! ## Откуда берётся список пар Opus-MT
//!
//! Из [`crate::nmt::pairs`], а не из `catalog.json`. Пары Marian — свойство
//! движка: он умеет ровно ту раскладку файлов, что лежит в сборках Xenova, и
//! собирает список из встроенных пар и манифеста пользователя. Каталог только
//! показывает то, что движок умеет, — второй список разошёлся бы с первым на
//! первой же добавленной паре.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::ai::contract::{Contract, Role};
use crate::nmt;

/// К чему модель относится.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Capability {
    Translate,
    Ocr,
    /// Поиск границ листа на снимке.
    PageDetection,
    /// Разметка страницы: границы абзацев, заголовков и колонтитулов.
    Layout,
    /// Выпрямление изогнутого листа.
    Dewarp,
    /// Ориентация: на сколько повёрнут лист и на сколько перевёрнута строка.
    Orientation,
}

impl Capability {
    pub const ALL: [Capability; 6] = [
        Capability::Translate,
        Capability::Ocr,
        Capability::PageDetection,
        Capability::Layout,
        Capability::Dewarp,
        Capability::Orientation,
    ];

    /// Начало идентификатора записей этой способности.
    fn id_prefix(self) -> &'static str {
        match self {
            Capability::Translate => "translate/",
            Capability::Ocr => "ocr/",
            Capability::PageDetection => "detect/",
            Capability::Layout => "layout/",
            Capability::Dewarp => "dewarp/",
            Capability::Orientation => "orientation/",
        }
    }
}

/// Чем модель исполняется. От этого зависит и приговор, и путь вызова.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runtime {
    /// `ort` внутри нашего процесса.
    Onnx,
    /// Средствами Windows (`Windows.Media.Ocr`) — ничего не качается.
    WindowsBuiltin,
    /// Внешний сервер с диалектом OpenAI: Ollama, LM Studio, llama-server.
    OpenAiCompatible,
    /// Облачная служба по ключу пользователя.
    Cloud,
    /// Родной движок Firefox Translations на Rust.
    Firefox,
}

// ---------------------------------------------------------------------------
// Запись каталога в файле
// ---------------------------------------------------------------------------

/// Каталог в том виде, в каком он лежит в файле.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawCatalog {
    #[serde(default)]
    models: Vec<RawModel>,
}

/// Модель в том виде, в каком её пишет человек (или мы в `catalog.json`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RawModel {
    id: String,
    title: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    license: Option<String>,
    contract: Contract,
    /// Путь к файлам: `{baseUrl}/{repo}/{файл}`, без `baseUrl` — Hugging Face.
    repo: String,
    #[serde(default)]
    base_url: Option<String>,
    /// Папка внутри папки моделей. Пусто — по идентификатору.
    #[serde(default)]
    dir: Option<String>,
    files: Vec<RawFile>,
    #[serde(default)]
    languages: Vec<String>,
    /// Детектор, с которым этот распознаватель работает в паре.
    ///
    /// У PP-OCR линейки разошлись: распознаватель v3 взят из своего набора,
    /// и детектор v5 с ним работает хуже. Пусто — подходит любой детектор.
    #[serde(default)]
    detector: Option<String>,
    #[serde(default)]
    recommended: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawFile {
    path: String,
    role: Role,
    bytes: u64,
    #[serde(default)]
    sha256: Option<String>,
}

/// Файл модели после проверки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFile {
    /// Путь внутри репозитория — он же путь внутри папки модели.
    pub path: String,
    pub role: Role,
    /// Точный размер. Ноль — неизвестен (пары Opus-MT: их объём мы знаем
    /// только приблизительно, до запроса `HEAD`).
    pub bytes: u64,
    /// Контрольная сумма, строчными буквами.
    pub sha256: Option<String>,
}

/// Проверенное описание модели — ещё без привязки к папке моделей.
///
/// Папка подставляется при сборке [`CatalogEntry`], а не здесь: человек может
/// перенести папку моделей, а описание из манифеста живёт в кэше дольше.
#[derive(Debug, Clone)]
pub struct ModelSpec {
    pub id: String,
    pub title: String,
    pub note: Option<String>,
    pub license: Option<String>,
    pub contract: Contract,
    pub repo: String,
    pub base_url: Option<String>,
    pub dir: String,
    pub files: Vec<ModelFile>,
    pub languages: Vec<String>,
    /// Свой детектор для пары с распознавателем — см. [`RawModel::detector`].
    pub detector: Option<String>,
    pub recommended: bool,
}

/// Строгость проверки.
///
/// Каталог в программе один — встроенный, и суммы у него обязательны. Своего
/// каталога больше нет: модель из чужого файла запускал бы наш код, ни разу на
/// ней не прогнанный. Мягкая строгость осталась только тестам — чтобы
/// проверять разбор записей, не выдумывая суммы для каждой.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Strictness {
    /// У каждого файла весов обязана быть сумма.
    Builtin,
    #[cfg(test)]
    User,
}

/// Разбирает каталог из текста JSON.
pub fn parse_catalog(text: &str, strictness: Strictness) -> Result<Vec<ModelSpec>, String> {
    let raw: RawCatalog = serde_json::from_str(text)
        .map_err(|error| format!("Не удалось разобрать JSON: {error}"))?;
    validate_models(raw.models, strictness)
}

/// Проверяет модели, пришедшие из чужого (или нашего) файла.
pub fn validate_models(raw: Vec<RawModel>, strictness: Strictness) -> Result<Vec<ModelSpec>, String> {
    let mut out: Vec<ModelSpec> = Vec::with_capacity(raw.len());
    for (index, model) in raw.into_iter().enumerate() {
        let spec = validate(model, strictness).map_err(|why| format!("Модель №{}: {why}", index + 1))?;
        if out.iter().any(|known| known.id == spec.id) {
            return Err(format!("Модель «{}» описана дважды", spec.id));
        }
        out.push(spec);
    }
    Ok(out)
}

fn validate(raw: RawModel, strictness: Strictness) -> Result<ModelSpec, String> {
    let capability = raw.contract.capability();

    // Пары Marian описываются в разделе `pairs`: у них своя маршрутизация по
    // направлению, и вторая запись той же пары здесь поспорила бы с первой.
    if raw.contract == Contract::Marian {
        return Err("модели Marian описываются в разделе «pairs», а не «models»".into());
    }

    let id = raw.id.trim().to_string();
    let prefix = capability.id_prefix();
    let Some(slug) = id.strip_prefix(prefix) else {
        return Err(format!(
            "идентификатор «{id}» должен начинаться с «{prefix}» — так называются модели \
             контракта «{}»",
            raw.contract.name()
        ));
    };
    if !is_slug(slug) {
        return Err(format!(
            "идентификатор «{id}»: после «{prefix}» допустимы строчные латинские буквы, \
             цифры, точка, дефис и подчёркивание"
        ));
    }

    if raw.title.trim().is_empty() {
        return Err("не указано название".into());
    }
    if raw.repo.trim().is_empty() {
        return Err("не указан репозиторий с файлами модели".into());
    }
    if let Some(base) = raw.base_url.as_deref() {
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err("адрес источника должен начинаться с http:// или https://".into());
        }
    }

    // Папка и пути файлов идут в `join` с папкой моделей. Запись вида
    // `../../Startup` дотянулась бы до автозагрузки — поэтому проверяется
    // каждое звено, а не строка целиком.
    let dir = match raw.dir.as_deref() {
        Some(dir) => {
            if !is_relative_path(dir, 3) {
                return Err(format!("папка «{dir}» должна быть относительной и без «..»"));
            }
            dir.to_string()
        }
        None => id.replace('/', "-"),
    };

    if raw.files.is_empty() {
        return Err("не перечислены файлы".into());
    }
    let mut files = Vec::with_capacity(raw.files.len());
    for file in raw.files {
        if !is_relative_path(&file.path, 8) {
            return Err(format!("путь «{}» должен быть относительным и без «..»", file.path));
        }
        if file.bytes == 0 {
            return Err(format!("у файла «{}» не указан размер", file.path));
        }
        let sha256 = match file.sha256 {
            Some(sum) => {
                let sum = sum.trim().to_ascii_lowercase();
                if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(format!("у файла «{}» сумма не похожа на SHA-256", file.path));
                }
                Some(sum)
            }
            None if strictness == Strictness::Builtin && file.role.is_weights() => {
                return Err(format!("у файла весов «{}» нет контрольной суммы", file.path));
            }
            None => None,
        };
        files.push(ModelFile {
            path: file.path,
            role: file.role,
            bytes: file.bytes,
            sha256,
        });
    }

    // Состав сверяется с контрактом в обе стороны. Недостающая роль — модель
    // не поднимется. Лишняя — мы скачали бы то, чем не пользуемся.
    let required = raw.contract.roles();
    for role in required {
        let count = files.iter().filter(|file| file.role == *role).count();
        if count != 1 {
            return Err(format!(
                "контракту «{}» нужен ровно один файл с ролью «{}», а указано {count}",
                raw.contract.name(),
                role_name(*role)
            ));
        }
    }
    if let Some(extra) = files.iter().find(|file| !required.contains(&file.role)) {
        return Err(format!(
            "файл «{}» с ролью «{}» контракту «{}» не нужен",
            extra.path,
            role_name(extra.role),
            raw.contract.name()
        ));
    }

    // Свой детектор распознавателя: идентификатор из каталога, а не слово.
    // Опечатка здесь стоила бы распознавания в чужой паре — молча и незаметно.
    let detector = match raw.detector.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => {
            if !id.starts_with("ocr/") || !is_slug(&id["ocr/".len()..]) {
                return Err(format!(
                    "детектор «{id}» должен называться как «ocr/имя-детектора»"
                ));
            }
            Some(id.to_string())
        }
        _ => None,
    };

    let mut languages: Vec<String> = raw
        .languages
        .iter()
        .map(|tag| nmt::normalize_language(tag))
        .filter(|tag| !tag.is_empty())
        .collect();
    let mut seen = HashSet::new();
    languages.retain(|tag| seen.insert(tag.clone()));

    match raw.contract {
        Contract::M2m100 if languages.len() < 2 => {
            return Err("у многоязычной модели должно быть хотя бы два языка".into());
        }
        // У NLLB язык — это код модели, и коды у неё свои: `rus_Cyrl`, а не
        // `ru`. Язык без кода модель не поймёт, а ошибка вылезет при первом
        // же переводе — лучше при разборе каталога.
        Contract::Nllb(ref contract) => {
            if let Some(missing) = languages
                .iter()
                .find(|tag| !contract.codes.contains_key(*tag))
            {
                return Err(format!(
                    "у языка «{missing}» нет кода для модели NLLB: коды живут в «codes» контракта"
                ));
            }
        }
        Contract::PpocrRec(_) if languages.is_empty() => {
            return Err("у распознавателя не указан язык".into());
        }
        _ => {}
    }

    Ok(ModelSpec {
        id,
        title: raw.title.trim().to_string(),
        note: raw.note.filter(|note| !note.trim().is_empty()),
        license: raw.license.filter(|license| !license.trim().is_empty()),
        contract: raw.contract,
        repo: raw.repo.trim().trim_matches('/').to_string(),
        base_url: raw.base_url.map(|base| base.trim_end_matches('/').to_string()),
        dir,
        files,
        languages,
        detector,
        recommended: raw.recommended,
    })
}

fn is_slug(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_'))
        && value.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
}

/// Относительный путь из обычных звеньев: ни `..`, ни `\`, ни диска.
fn is_relative_path(value: &str, max_depth: usize) -> bool {
    let parts: Vec<&str> = value.split('/').collect();
    !value.is_empty()
        && parts.len() <= max_depth
        && parts.iter().all(|part| {
            !part.is_empty()
                && *part != "."
                && *part != ".."
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        })
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Model => "model",
        Role::Dict => "dict",
        Role::Tokenizer => "tokenizer",
        Role::Config => "config",
        Role::Encoder => "encoder",
        Role::Decoder => "decoder",
    }
}

/// Встроенный каталог.
///
/// Разбирается один раз. Сломаться он не может — тест разбирает его при каждом
/// прогоне, — но ронять программу из-за него нельзя всё равно: пустой список
/// моделей лучше закрытого окна с открытыми документами.
fn builtin() -> &'static [ModelSpec] {
    static BUILTIN: OnceLock<Vec<ModelSpec>> = OnceLock::new();
    BUILTIN.get_or_init(|| {
        parse_catalog(include_str!("catalog.json"), Strictness::Builtin).unwrap_or_else(|error| {
            log::error!("Встроенный каталог моделей не разобрался: {error}");
            Vec::new()
        })
    })
}

/// Все описания моделей — только встроенные.
///
/// Прежде к ним добавлялся свой каталог из файла JSON. Он убран: скачать можно
/// любую модель с подходящим контрактом, но код движка на ней не прогоняли, и
/// «загрузилось» не означало бы «работает».
fn specs() -> Vec<ModelSpec> {
    builtin().to_vec()
}

// ---------------------------------------------------------------------------
// Запись каталога для остального приложения
// ---------------------------------------------------------------------------

/// Запись каталога.
#[derive(Debug, Clone)]
pub struct CatalogEntry {
    pub id: String,
    pub title: String,
    pub note: String,
    pub capability: Capability,
    pub runtime: Runtime,
    pub contract: Contract,
    /// Репозиторий в раскладке Hugging Face — или путь на зеркале.
    pub repo: String,
    /// Зеркало; пусто — берём с Hugging Face.
    pub base_url: Option<String>,
    /// Файлы, без которых модель не работает.
    pub files: Vec<ModelFile>,
    pub download_bytes: u64,
    /// Направление перевода — только у пар Opus-MT.
    pub pair: Option<(String, String)>,
    /// Языки модели: у пары — оба, у распознавателя и многоязычной — все.
    pub languages: Vec<String>,
    /// Детектор, с которым распознаватель работает в паре.
    pub detector: Option<String>,
    /// Папка внутри папки моделей — по ней её находит перенос.
    pub relative_dir: String,
    /// Куда модель кладётся.
    pub dir: PathBuf,
    /// Лучший выбор в своей категории — бейдж «Рекомендуется» в окне.
    pub recommended: bool,
}

impl CatalogEntry {
    fn from_spec(spec: ModelSpec) -> CatalogEntry {
        let note = match (&spec.note, &spec.license) {
            (Some(note), Some(license)) => format!("{note} Лицензия {license}."),
            (Some(note), None) => note.clone(),
            (None, _) => String::new(),
        };
        CatalogEntry {
            capability: spec.contract.capability(),
            runtime: match spec.contract {
                // Модель Firefox Translations исполняется не через `ort`, а
                // родным движком на Rust.
                Contract::Firefox => Runtime::Firefox,
                _ => Runtime::Onnx,
            },
            download_bytes: spec.files.iter().map(|file| file.bytes).sum(),
            dir: crate::ai::models_dir().join(&spec.dir),
            relative_dir: spec.dir,
            pair: None,
            id: spec.id,
            title: spec.title,
            note,
            contract: spec.contract,
            repo: spec.repo,
            base_url: spec.base_url,
            files: spec.files,
            languages: spec.languages,
            detector: spec.detector,
            recommended: spec.recommended,
        }
    }

    /// Пути файлов внутри папки модели — в том виде, в каком их ждёт загрузчик.
    pub fn paths(&self) -> Vec<&str> {
        self.files.iter().map(|file| file.path.as_str()).collect()
    }

    /// Файлы вместе с ожидаемым объёмом — как их знает каталог.
    ///
    /// Объём нужен загрузчику: запрос `HEAD` некоторые зеркала не отдают, и
    /// без известного объёма полоса загрузки не знает, сколько ещё ждать.
    pub fn files_with_sizes(&self) -> Vec<(&str, u64)> {
        self.files
            .iter()
            .map(|file| (file.path.as_str(), file.bytes))
            .collect()
    }

    /// Файл по роли.
    pub fn file(&self, role: Role) -> Option<PathBuf> {
        self.files
            .iter()
            .find(|file| file.role == role)
            .map(|file| self.dir.join(&file.path))
    }

    /// Скачана целиком.
    pub fn is_installed(&self) -> bool {
        crate::ai::download::is_complete(&self.dir, &self.paths())
    }
}

const BUILTIN_NOTE: &str = "Работает без интернета. Переводит грубее облачных служб, зато текст документа не покидает машину.";

/// Идентификатор пары перевода: `translate/opus-mt-en-ru`.
///
/// Со схемой «способность/модель» идентификаторы двух способностей не
/// столкнутся, даже если однажды совпадут названия.
pub fn translate_id(source: &str, target: &str) -> String {
    format!("translate/opus-mt-{source}-{target}")
}

/// Идентификатор встроенной модели поиска границ.
pub const PAGE_DETECTION_ID: &str = "detect/doccornernet-lean";

/// Идентификатор встроенной модели разметки страницы.
pub const LAYOUT_MODEL_ID: &str = "layout/pp-doclayout-s";

/// Роли файлов Opus-MT по их именам в [`nmt::REQUIRED`].
fn marian_role(path: &str) -> Role {
    match path {
        "config.json" => Role::Config,
        "tokenizer.json" => Role::Tokenizer,
        path if path.contains("encoder") => Role::Encoder,
        _ => Role::Decoder,
    }
}

pub fn entries(capability: Capability) -> Vec<CatalogEntry> {
    let mut out: Vec<CatalogEntry> = Vec::new();

    if capability == Capability::Translate {
        out.extend(nmt::pairs().into_iter().map(|pair| {
            let dir = nmt::pair_path(&pair.source, &pair.target)
                .expect("пара взята из того же списка, что и разрешает движок");
            CatalogEntry {
                id: translate_id(&pair.source, &pair.target),
                note: BUILTIN_NOTE.to_string(),
                capability: Capability::Translate,
                runtime: Runtime::Onnx,
                contract: Contract::Marian,
                files: nmt::REQUIRED
                    .iter()
                    .map(|path| ModelFile {
                        path: (*path).to_string(),
                        role: marian_role(path),
                        bytes: 0,
                        sha256: None,
                    })
                    .collect(),
                detector: None,
                // В каталоге объём в мегабайтах — он же показывается до
                // загрузки. Точную величину узнаёт сама загрузка запросом
                // `HEAD`, но до неё надо что-то показать.
                download_bytes: pair.download_mb as u64 * 1024 * 1024,
                relative_dir: dir
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default(),
                dir,
                recommended: pair.recommended,
                languages: vec![pair.source.clone(), pair.target.clone()],
                pair: Some((pair.source.clone(), pair.target.clone())),
                title: pair.title,
                repo: pair.repo,
                base_url: None,
            }
        }));
    }

    out.extend(
        specs()
            .into_iter()
            .filter(|spec| spec.contract.capability() == capability)
            .map(CatalogEntry::from_spec),
    );
    out
}

/// Запись каталога по идентификатору.
pub fn find(id: &str) -> Option<CatalogEntry> {
    Capability::ALL
        .into_iter()
        .flat_map(entries)
        .find(|entry| entry.id == id)
}

/// Скачанные модели способности, подходящие под условие, — рекомендованные
/// первыми.
///
/// Так движки выбирают, чем работать, когда моделей одного назначения
/// несколько: взять скачанную, а из скачанных — ту, что мы советуем.
pub fn installed(capability: Capability, fits: impl Fn(&CatalogEntry) -> bool) -> Vec<CatalogEntry> {
    let mut found: Vec<CatalogEntry> = entries(capability)
        .into_iter()
        .filter(|entry| fits(entry) && entry.is_installed())
        .collect();
    // Устойчивая сортировка: среди равных остаётся порядок каталога.
    found.sort_by_key(|entry| !entry.recommended);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_catalog_parses_and_every_weight_file_has_a_sum() {
        let specs = parse_catalog(include_str!("catalog.json"), Strictness::Builtin)
            .expect("встроенный каталог обязан разбираться");
        assert!(!specs.is_empty());
        for spec in &specs {
            for file in spec.files.iter().filter(|file| file.role.is_weights()) {
                assert!(file.sha256.is_some(), "{}: {} без суммы", spec.id, file.path);
            }
        }
    }

    #[test]
    fn the_builtin_catalog_keeps_doccornernet_where_it_always_lived() {
        // Папка не должна переехать: у людей модель уже скачана туда.
        let spec = builtin()
            .iter()
            .find(|spec| spec.id == PAGE_DETECTION_ID)
            .expect("DocCornerNet обязан остаться в каталоге");
        assert_eq!(spec.dir, "doccornernet");
        assert_eq!(spec.files[0].path, "doccornernet_lean.onnx");
    }

    #[test]
    fn every_ocr_recognizer_has_a_detector_to_work_with() {
        let ocr: Vec<_> = builtin()
            .iter()
            .filter(|spec| spec.contract.capability() == Capability::Ocr)
            .collect();
        assert!(ocr.iter().any(|spec| matches!(spec.contract, Contract::PpocrDet(_))));
        assert!(ocr
            .iter()
            .any(|spec| matches!(spec.contract, Contract::PpocrRec(_)) && spec.languages.contains(&"ru".to_string())));
    }

    #[test]
    fn every_translation_pair_reaches_the_catalog() {
        let entries = entries(Capability::Translate);
        let marian = entries.iter().filter(|entry| entry.contract == Contract::Marian).count();
        assert_eq!(marian, nmt::pairs().len());
        assert!(entries.iter().all(|entry| entry.download_bytes > 0));
    }

    #[test]
    fn every_nllb_language_has_a_code_the_model_understands() {
        // У NLLB язык — это токен с кодом BCP-47 и названием письма. Язык без
        // кода модель не поймёт, и перевод вышел бы наугад: направление она
        // берёт из первого токена.
        let entries: Vec<_> = entries(Capability::Translate)
            .into_iter()
            .filter(|entry| matches!(entry.contract, Contract::Nllb(_)))
            .collect();
        assert!(!entries.is_empty(), "в каталоге должна быть модель NLLB");
        for entry in &entries {
            let Contract::Nllb(contract) = &entry.contract else {
                continue;
            };
            for language in &entry.languages {
                let code = contract
                    .codes
                    .get(language)
                    .unwrap_or_else(|| panic!("у языка «{language}» нет кода"));
                assert!(
                    code.contains('_'),
                    "код «{code}» должен называть и язык, и письмо"
                );
            }
        }
    }

    #[test]
    fn a_recogniser_points_at_a_detector_that_exists() {
        // Поле «свой детектор» — это ссылка на другую запись каталога. Ссылка
        // в пустоту не сломала бы разбор, но подставила бы чужой детектор
        // молча: человек скачал арабский, а работал детектор от другой линейки.
        let all: Vec<CatalogEntry> = Capability::ALL.into_iter().flat_map(entries).collect();
        for entry in &all {
            let Some(id) = entry.detector.as_deref() else {
                continue;
            };
            let paired = all.iter().find(|other| other.id == id);
            assert!(paired.is_some(), "{} ссылается на несуществующий детектор {id}", entry.id);
            assert!(
                matches!(paired.map(|other| &other.contract), Some(Contract::PpocrDet(_))),
                "{} ссылается не на детектор: {id}",
                entry.id
            );
        }
    }

    #[test]
    fn identifiers_are_unique() {
        let mut ids: Vec<String> = Capability::ALL
            .into_iter()
            .flat_map(entries)
            .map(|entry| entry.id)
            .collect();
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "идентификаторы каталога столкнулись");
    }

    #[test]
    fn russian_pairs_are_recommended_and_only_they() {
        let recommended: Vec<_> = entries(Capability::Translate)
            .into_iter()
            .filter(|entry| entry.recommended)
            .filter_map(|entry| entry.pair)
            .collect();
        assert_eq!(recommended.len(), 2);
        assert!(recommended.contains(&("en".to_string(), "ru".to_string())));
        assert!(recommended.contains(&("ru".to_string(), "en".to_string())));
    }

    #[test]
    fn an_entry_is_found_by_its_identifier() {
        let id = translate_id("en", "ru");
        let entry = find(&id).expect("пара английский → русский обязана быть");
        assert_eq!(entry.pair, Some(("en".to_string(), "ru".to_string())));
        assert_eq!(entry.runtime, Runtime::Onnx);
        assert!(entry.file(Role::Encoder).is_some());
    }

    fn one(json: &str) -> Result<Vec<ModelSpec>, String> {
        parse_catalog(&format!(r#"{{ "models": [{json}] }}"#), Strictness::User)
    }

    const REC: &str = r#""id": "ocr/my-rec", "title": "t", "repo": "Org/m",
        "contract": { "profile": "ppocr-rec" }, "languages": ["ru-RU"]"#;

    #[test]
    fn a_user_model_reads_with_its_roles_and_languages() {
        let specs = one(&format!(
            r#"{{ {REC}, "files": [
                {{ "path": "rec.onnx", "role": "model", "bytes": 10 }},
                {{ "path": "dict.txt", "role": "dict", "bytes": 5 }}
            ] }}"#
        ))
        .expect("запись верна");
        assert_eq!(specs[0].languages, vec!["ru"]);
        assert_eq!(specs[0].dir, "ocr-my-rec");
    }

    #[test]
    fn a_missing_role_is_refused_by_name() {
        let error = one(&format!(
            r#"{{ {REC}, "files": [{{ "path": "rec.onnx", "role": "model", "bytes": 10 }}] }}"#
        ))
        .unwrap_err();
        assert!(error.contains("dict"), "{error}");
        assert!(error.contains("№1"), "{error}");
    }

    #[test]
    fn a_file_the_contract_does_not_need_is_refused() {
        let error = one(&format!(
            r#"{{ {REC}, "files": [
                {{ "path": "rec.onnx", "role": "model", "bytes": 10 }},
                {{ "path": "dict.txt", "role": "dict", "bytes": 5 }},
                {{ "path": "tokenizer.json", "role": "tokenizer", "bytes": 5 }}
            ] }}"#
        ))
        .unwrap_err();
        assert!(error.contains("не нужен"), "{error}");
    }

    #[test]
    fn a_path_leading_out_of_the_models_folder_is_refused() {
        for path in ["../evil.onnx", "a/../../b.onnx", "C:/x.onnx", "a\\b.onnx", "/abs.onnx"] {
            let error = one(&format!(
                r#"{{ {REC}, "files": [
                    {{ "path": "{}", "role": "model", "bytes": 10 }},
                    {{ "path": "dict.txt", "role": "dict", "bytes": 5 }}
                ] }}"#,
                path.replace('\\', "\\\\")
            ))
            .unwrap_err();
            assert!(error.contains("относительным"), "{path}: {error}");
        }
        let error = one(&format!(
            r#"{{ {REC}, "dir": "../Startup", "files": [
                {{ "path": "rec.onnx", "role": "model", "bytes": 10 }},
                {{ "path": "dict.txt", "role": "dict", "bytes": 5 }}
            ] }}"#
        ))
        .unwrap_err();
        assert!(error.contains("папка"), "{error}");
    }

    #[test]
    fn an_identifier_must_match_the_capability_of_its_contract() {
        let error = one(
            r#"{ "id": "translate/wrong", "title": "t", "repo": "Org/m",
                 "contract": { "profile": "ppocr-det" },
                 "files": [{ "path": "det.onnx", "role": "model", "bytes": 10 }] }"#,
        )
        .unwrap_err();
        assert!(error.contains("ocr/"), "{error}");
    }

    #[test]
    fn marian_belongs_to_pairs_not_to_models() {
        let error = one(
            r#"{ "id": "translate/x", "title": "t", "repo": "Org/m",
                 "contract": { "profile": "marian" },
                 "files": [{ "path": "config.json", "role": "config", "bytes": 10 }] }"#,
        )
        .unwrap_err();
        assert!(error.contains("pairs"), "{error}");
    }

    #[test]
    fn the_builtin_strictness_demands_sums_on_weights_only() {
        let text = r#"{ "models": [{ "id": "ocr/r", "title": "t", "repo": "Org/m",
            "contract": { "profile": "ppocr-rec" }, "languages": ["en"],
            "files": [
                { "path": "rec.onnx", "role": "model", "bytes": 10 },
                { "path": "dict.txt", "role": "dict", "bytes": 5 }
            ] }] }"#;
        assert!(parse_catalog(text, Strictness::User).is_ok());
        let error = parse_catalog(text, Strictness::Builtin).unwrap_err();
        assert!(error.contains("rec.onnx"), "{error}");
    }
}
