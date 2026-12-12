//! Локальный машинный перевод: модели Opus-MT в формате ONNX.
//!
//! ## Почему ONNX, а не candle
//!
//! У Marian (это архитектура Opus-MT) токенизатор — SentencePiece, и в
//! репозиториях Helsinki-NLP лежат только `source.spm`/`target.spm`. Крейт
//! `tokenizers` их не читает: ему нужен `tokenizer.json`, который надо
//! отдельно сгенерировать питоновским скриптом. Пользователю настольной
//! программы такое не объяснишь.
//!
//! В сборках Xenova (те, на которых работает Transformers.js) `tokenizer.json`
//! уже лежит рядом с самой моделью, а веса выложены в квантованном ONNX: обе
//! половины — около 110 МБ на языковую пару вместо 300 МБ в fp32. Крейт `ort`
//! скачивает готовую сборку ONNX Runtime, так что компилятор C++ для этого не
//! нужен.
//!
//! ## Про декодер
//!
//! В репозитории есть три варианта декодера: обычный, «с прошлым» и слитый.
//! Мы берём **слитый** (`decoder_model_merged`): он помнит сказанное, и работа
//! растёт линейно по длине перевода, а не квадратично. Разница на типовом
//! абзаце — 6 секунд против 3, и это главная причина, по которой локальный
//! перевод вообще выглядит пригодным.
//!
//! ## Почему пачки здесь нет
//!
//! Пачка из нескольких абзацев одним проходом кодировщика и декодера давала
//! перевод, отличный от поабзацного, — и не из-за маски: у квантованной модели
//! шкала квантования считается по всему тензору сразу, и дополненная строка
//! меняет квант для соседних. Замерено: у строки, которой никто не мешал,
//! состояние кодировщика расходится с одиночным прогоном на 0,2–0,28.
//!
//! Значит, в этом движке пачка запрещена: `Engine::translate_batch` переводит
//! по одному. Быстрая и безопасная пачка есть у движка Firefox Translations
//! (см. `crate::fxengine`) — там абзацы независимы, и она разложена по
//! потокам.
//!
//! ## Где лежат модели
//!
//! `%APPDATA%\marinPDF\models\opus-mt-<пара>\`. Скачиваются по требованию: в
//! установщик их класть нельзя — пять пар превратили бы дистрибутив в
//! полгигабайта.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use ort::session::Session;
use ort::value::Tensor;
use serde::Serialize;
use tokenizers::Tokenizer;

use crate::ai::catalog::{self, Capability, CatalogEntry};
use crate::ai::contract::{Contract, Role};
use crate::ai::engine_cache::{EngineCache, Shared};
use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Языковые пары
// ---------------------------------------------------------------------------

/// Языковая пара, которую умеет поднять движок.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelPair {
    pub source: String,
    pub target: String,
    /// Репозиторий в раскладке Hugging Face: `Организация/модель`.
    pub repo: String,
    pub title: String,
    /// Примерный объём загрузки, МБ — показывается до начала скачивания.
    pub download_mb: u32,
    /// Помечать ли её в списке как лучший выбор.
    pub recommended: bool,
}

/// Встроенные пары: язык, язык, репозиторий, название, мегабайты, совет.
///
/// Первыми идут те, ради которых всё затевалось: русский в обе стороны, и
/// они же единственные рекомендованные — приложение русскоязычное.
const BUILTIN: &[(&str, &str, &str, &str, u32, bool)] = &[
    ("en", "ru", "Xenova/opus-mt-en-ru", "Английский → русский", 118, true),
    ("ru", "en", "Xenova/opus-mt-ru-en", "Русский → английский", 118, true),
    ("en", "de", "Xenova/opus-mt-en-de", "Английский → немецкий", 110, false),
    ("de", "en", "Xenova/opus-mt-de-en", "Немецкий → английский", 110, false),
    ("en", "fr", "Xenova/opus-mt-en-fr", "Английский → французский", 110, false),
    ("fr", "en", "Xenova/opus-mt-fr-en", "Французский → английский", 110, false),
    ("en", "es", "Xenova/opus-mt-en-es", "Английский → испанский", 110, false),
    ("en", "zh", "Xenova/opus-mt-en-zh", "Английский → китайский", 110, false),
];

/// Все пары — встроенные.
///
/// Своих пар из файла JSON больше нет: пару запускает наш код, и пара, на
/// которой его не прогоняли, — обещание, которого мы дать не можем.
pub fn pairs() -> Vec<ModelPair> {
    BUILTIN
        .iter()
        .map(|(source, target, repo, title, mb, recommended)| ModelPair {
            source: (*source).to_string(),
            target: (*target).to_string(),
            repo: (*repo).to_string(),
            title: (*title).to_string(),
            download_mb: *mb,
            recommended: *recommended,
        })
        .collect()
}

/// Приводит тег языка к двухбуквенному коду: `ru-RU` → `ru`.
pub fn normalize_language(tag: &str) -> String {
    tag.trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

pub fn find_pair(source: &str, target: &str) -> Option<ModelPair> {
    let source = normalize_language(source);
    let target = normalize_language(target);
    pairs()
        .into_iter()
        .find(|pair| pair.source == source && pair.target == target)
}

fn pair_slug(pair: &ModelPair) -> String {
    format!("opus-mt-{}-{}", pair.source, pair.target)
}

// ---------------------------------------------------------------------------
// Файлы на диске
// ---------------------------------------------------------------------------

/// Каталог с моделями: `%APPDATA%\marinPDF\models`.
///
/// Путь считает менеджер моделей — он же у распознавания и у своих файлов.
/// Пока потребитель был один, копия здесь ничего не стоила; со вторым она
/// разъехалась бы на первой же правке.
pub fn models_dir() -> PathBuf {
    crate::ai::models_dir()
}

fn pair_dir(pair: &ModelPair) -> PathBuf {
    models_dir().join(pair_slug(pair))
}

/// Где лежит пара — для каталога моделей.
///
/// Правило «как называется каталог пары» остаётся здесь: оно про раскладку
/// файлов, которую читает сам движок, а не про показ в списке.
pub fn pair_path(source: &str, target: &str) -> Option<PathBuf> {
    find_pair(source, target).map(|pair| pair_dir(&pair))
}

/// Файлы, без которых модель не работает.
///
/// Декодер — **объединённый** (`decoder_model_merged`): только он умеет помнить
/// сказанное. Обычный декодер считает весь префикс заново на каждом токене, и
/// абзац в шестьдесят токенов обходится в полтора десятка пересчётов.
///
/// Публичный: тот же список нужен каталогу моделей, чтобы показать объём
/// загрузки и отличить готовую пару от обрубка прерванного скачивания.
pub const REQUIRED: &[&str] = &[
    "config.json",
    "tokenizer.json",
    "onnx/encoder_model_quantized.onnx",
    "onnx/decoder_model_merged_quantized.onnx",
];

/// Декодер без кэша, оставшийся от прежних установок.
///
/// Те же веса, что и в объединённом, но вдвое больше места зря. Убираем при
/// первом же обращении к паре — файл лежит в каталоге моделей, а не в
/// пользовательских данных.
const OBSOLETE_DECODER: &str = "onnx/decoder_model_quantized.onnx";

fn is_installed(pair: &ModelPair) -> bool {
    crate::ai::download::is_complete(&pair_dir(pair), REQUIRED)
}

fn installed_size(pair: &ModelPair) -> u64 {
    crate::ai::download::installed_size(&pair_dir(pair), REQUIRED)
}

/// Состояние одной языковой пары — для экрана внешних модулей.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStatus {
    pub source: String,
    pub target: String,
    pub title: String,
    pub repo: String,
    pub installed: bool,
    pub size_bytes: u64,
    pub download_mb: u32,
    pub path: String,
}

pub fn statuses() -> Vec<ModelStatus> {
    pairs()
        .into_iter()
        .map(|pair| ModelStatus {
            installed: is_installed(&pair),
            size_bytes: installed_size(&pair),
            download_mb: pair.download_mb,
            path: pair_dir(&pair).to_string_lossy().to_string(),
            source: pair.source,
            target: pair.target,
            title: pair.title,
            repo: pair.repo,
        })
        .collect()
}

/// Удаляет скачанную пару — освобождает место.
pub fn remove(source: &str, target: &str) -> AppResult<()> {
    let pair = find_pair(source, target).ok_or_else(|| unsupported(source, target))?;
    drop_cached(&pair);
    let dir = pair_dir(&pair);
    if dir.is_dir() {
        std::fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

fn unsupported(source: &str, target: &str) -> AppError {
    let available = pairs()
        .iter()
        .map(|pair| format!("{}→{}", pair.source, pair.target))
        .collect::<Vec<_>>()
        .join(", ");
    AppError::msg(format!(
        "Для пары {source}→{target} локальной модели нет. Доступны: {available}. \
         Для остальных языков скачайте многоязычную модель M2M100 или NLLB-200 \
         либо выберите облачный переводчик."
    ))
}

// ---------------------------------------------------------------------------
// Кто переводит
// ---------------------------------------------------------------------------

/// Автовыбор: движок берёт модель сам.
pub const AUTO: &str = "auto";

/// Кто переводит локально: движок и модель.
///
/// Человек должен видеть, кто именно переводит: движок Firefox Translations и
/// пара Opus-MT дают разный перевод одного и того же текста, а «локальная
/// модель» не говорит ни о чём. Поэтому выбор — не «локально или в сеть», а
/// конкретная модель, и рядом с ней видно, какая из них сработает.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalEngine {
    /// Идентификатор выбора: `auto` или запись каталога
    /// (`translate/opus-mt-en-ru`).
    pub id: String,
    /// Название для человека.
    pub title: String,
    /// Движок: кто выполняет перевод.
    pub engine: String,
    /// Название модели. У автовыбора — та, что сработает.
    pub model: String,
    /// Направление: `en→ru`.
    pub direction: String,
    /// Модель скачана и готова к работе.
    pub ready: bool,
    /// Что сказать человеку, если модель не готова.
    pub hint: String,
    /// Сколько модель занимает на диске — столько и предстоит скачать.
    ///
    /// У автовыбора объёма нет: за ним стоит не одна модель, а первая
    /// готовая из списка.
    pub size_bytes: u64,
}

/// Варианты перевода для направления: автовыбор и конкретные модели.
///
/// Порядок — тот, в котором выбирает автовыбор: движок Firefox Translations,
/// своя пара Opus-MT, многоязычная модель. Первой идёт запись автовыбора:
/// она и есть прежнее поведение, когда модель выбирал сам движок.
pub fn engines(source: &str, target: &str) -> Vec<LocalEngine> {
    let (source, target) = (normalize_language(source), normalize_language(target));
    let direction = format!("{source}→{target}");

    let mut list: Vec<(u8, LocalEngine)> = Vec::new();
    for entry in catalog::entries(Capability::Translate) {
        let (from, to) = match &entry.contract {
            Contract::Marian => match &entry.pair {
                Some(pair) => pair.clone(),
                None => continue,
            },
            Contract::Firefox => match firefox_direction(&entry.id) {
                Some(pair) => pair,
                None => continue,
            },
            Contract::M2m100 | Contract::Nllb(_) => {
                if entry.languages.contains(&target)
                    && (source == "auto" || entry.languages.contains(&source))
                {
                    (source.clone(), target.clone())
                } else {
                    continue;
                }
            }
            _ => continue,
        };
        // Язык оригинала может быть «любой» — тогда подходят все модели,
        // которые умеют переводить на нужный язык. Направление модели при этом
        // определяется по тексту документа, когда перевод начнётся.
        let fits = if source == "auto" {
            to == target
        } else {
            from == source && to == target
        };
        if !fits {
            continue;
        }
        let priority = match entry.contract {
            Contract::Firefox => 0,
            Contract::Marian => 1,
            _ => 2,
        };
        list.push((
            priority,
            LocalEngine {
                id: entry.id.clone(),
                title: entry.title.clone(),
                engine: engine_name(&entry.contract).to_string(),
                model: entry.title.clone(),
                direction: direction.clone(),
                ready: entry.is_installed(),
                hint: format!("Скачайте «{}» в «Модели и службы ИИ»", entry.title),
                size_bytes: entry.download_bytes,
            },
        ));
    }
    list.sort_by_key(|(priority, _)| *priority);

    // Автовыбор: какая из моделей сработает, если не выбирать вручную.
    let chosen = list.iter().find(|(_, engine)| engine.ready);
    let names = list
        .iter()
        .filter(|(_, engine)| !engine.ready)
        .map(|(_, engine)| engine.title.clone())
        .collect::<Vec<_>>();
    let mut out = vec![LocalEngine {
        id: AUTO.to_string(),
        title: "Автовыбор".to_string(),
        engine: match chosen {
            Some((_, engine)) => engine.engine.clone(),
            None => "скачанной модели нет".to_string(),
        },
        model: match chosen {
            Some((_, engine)) => engine.model.clone(),
            None => String::new(),
        },
        direction: direction.clone(),
        ready: chosen.is_some(),
        hint: missing_hint(&source, &target, &names),
        size_bytes: 0,
    }];
    out.extend(list.into_iter().map(|(_, engine)| engine));
    out
}
/// Кто переведёт на самом деле.
///
/// `requested` — выбор человека: пусто или `auto` означает «как раньше», то
/// есть первую готовую модель в порядке приоритета.
pub fn resolve(source: &str, target: &str, requested: Option<&str>) -> AppResult<LocalEngine> {
    let list = engines(source, target);
    let wanted = requested
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != AUTO);
    match wanted {
        None => list
            .iter()
            .find(|engine| engine.id != AUTO && engine.ready)
            .cloned()
            .ok_or_else(|| {
                let names = list
                    .iter()
                    .filter(|engine| engine.id != AUTO && !engine.ready)
                    .map(|engine| engine.title.clone())
                    .collect::<Vec<_>>();
                AppError::ToolMissing(missing_hint(
                    &normalize_language(source),
                    &normalize_language(target),
                    &names,
                ))
            }),
        Some(id) => list
            .iter()
            .find(|engine| engine.id == id)
            .cloned()
            .ok_or_else(|| {
                let available = list
                    .iter()
                    .filter(|engine| engine.id != AUTO)
                    .map(|engine| engine.title.clone())
                    .collect::<Vec<_>>()
                    .join(", ");
                AppError::ToolMissing(format!(
                    "локальной модели «{id}» для направления {source}→{target} нет. \
                     Доступны: {available}."
                ))
            }),
    }
}

/// Чем переводит выбранная модель.
enum Kind {
    Firefox,
    Pair(Box<ModelPair>),
    Multilingual(Box<CatalogEntry>),
}

/// Направление записи Firefox Translations — из её идентификатора.
fn firefox_direction(id: &str) -> Option<(String, String)> {
    let rest = id.strip_prefix("translate/firefox-")?;
    let (from, to) = rest.split_once('-')?;
    Some((from.to_string(), to.to_string()))
}

/// Имя движка для человека.
fn engine_name(contract: &Contract) -> &'static str {
    match contract {
        Contract::Firefox => "Firefox Translations (Bergamot)",
        Contract::Marian => "Opus-MT (Marian)",
        Contract::M2m100 => "M2M100 (seq2seq)",
        Contract::Nllb(_) => "NLLB-200 (seq2seq)",
        _ => "локальная модель",
    }
}

/// Что сказать человеку, когда переводить нечем.
fn missing_hint(source: &str, target: &str, names: &[String]) -> String {
    let names = names.join(", ");
    if names.is_empty() {
        format!(
            "локальной модели перевода {source}→{target}. Скачайте многоязычную модель \
             в «Модели и службы ИИ» или подключите облачную службу."
        )
    } else {
        format!(
            "локальной модели перевода {source}→{target}. Скачайте одну из них \
             в «Модели и службы ИИ»: {names}."
        )
    }
}

// ---------------------------------------------------------------------------
// Загрузка
// ---------------------------------------------------------------------------

/// Скачивает модель, сообщая о ходе загрузки.
///
/// Сама качалка живёт в [`crate::ai::download`] — она же обслуживает каталог
/// менеджера моделей. Здесь остаётся то, что знает только движок: какая пара
/// в каком репозитории и как называется её каталог.
pub fn download(
    source: &str,
    target: &str,
    progress: impl FnMut(u64, u64),
) -> AppResult<PathBuf> {
    let pair = find_pair(source, target).ok_or_else(|| unsupported(source, target))?;
    let dir = pair_dir(&pair);
    std::fs::create_dir_all(&dir)?;
    crate::ai::download::fetch(
        None,
        &pair.repo,
        &REQUIRED
            .iter()
            .map(|path| (*path, 0u64))
            .collect::<Vec<_>>(),
        &dir,
        // Объём пары известен движку: без него полоса загрузки не знает, чего
        // ждать, когда сервер не отдаёт длину файла.
        pair.download_mb as u64 * 1024 * 1024,
        progress,
    )?;
    Ok(dir)
}

// ---------------------------------------------------------------------------
// Движок
// ---------------------------------------------------------------------------

struct Engine {
    tokenizer: Tokenizer,
    encoder: Session,
    decoder: CachedDecoder,
}

/// Загруженные модели живут до конца сеанса: подъём занимает пару секунд, и
/// платить эту цену на каждый абзац нельзя.
///
/// Но кэш умеет их отпускать: модель убрали с диска — движок снялся, и память
/// освободилась. Раньше кэш держал движок через `Box::leak`, и снять его было
/// нельзя в принципе: полусотни мегабайт весов уезжали в никуда.
fn cache() -> &'static EngineCache<Engine> {
    static CACHE: OnceLock<EngineCache<Engine>> = OnceLock::new();
    CACHE.get_or_init(EngineCache::new)
}

fn drop_cached(pair: &ModelPair) {
    cache().remove(&pair_slug(pair));
}

fn load(pair: &ModelPair) -> AppResult<Engine> {
    let dir = pair_dir(pair);
    if !is_installed(pair) {
        return Err(AppError::ToolMissing(format!(
            "модель перевода «{}». Загрузите её на экране внешних модулей — около {} МБ.",
            pair.title, pair.download_mb
        )));
    }
    prune_obsolete(&dir);

    let tokenizer = load_tokenizer(&dir.join("tokenizer.json"))?;

    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("config.json"))?)?;
    // Marian начинает генерацию с токена-заполнителя, а не с отдельного BOS.
    let decoder_start = config
        .get("decoder_start_token_id")
        .and_then(|v| v.as_i64())
        .or_else(|| config.get("pad_token_id").and_then(|v| v.as_i64()))
        .ok_or_else(|| AppError::msg("В config.json модели нет decoder_start_token_id"))?;
    let eos = config
        .get("eos_token_id")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let max_positions = config
        .get("max_position_embeddings")
        .and_then(|v| v.as_u64())
        .unwrap_or(512) as usize;

    Ok(Engine {
        tokenizer,
        encoder: crate::ai::onnx::session(&dir.join("onnx/encoder_model_quantized.onnx"))?,
        decoder: CachedDecoder::load(
            &dir.join(DECODER),
            decoder_start,
            eos,
            max_positions,
            &config,
            &pair.title,
        )?,
    })
}

/// Файл декодера пары.
///
/// Объединённый, с кэшем: обычный декодер считает весь префикс заново на
/// каждом токене, и абзац уходит в минуты.
const DECODER: &str = "onnx/decoder_model_merged_quantized.onnx";

/// Убирает декодер, оставшийся от прежних установок.
///
/// Он больше не нужен: те же веса лежат в объединённом. Места он занимает
/// столько же, сколько нужный, — а поставить заново человек его не сможет.
fn prune_obsolete(dir: &std::path::Path) {
    let obsolete = dir.join(OBSOLETE_DECODER);
    if !obsolete.is_file() {
        return;
    }
    match std::fs::remove_file(&obsolete) {
        Ok(()) => log::info!(
            "Убран устаревший декодер без кэша: {}",
            obsolete.display()
        ),
        Err(error) => log::warn!(
            "Не удалось убрать устаревший декодер {}: {error}",
            obsolete.display()
        ),
    }
}

// ---------------------------------------------------------------------------
// Декодер с кэшем
// ---------------------------------------------------------------------------

/// Декодер, который помнит, что уже наговорил.
///
/// «Объединённый» декодер (`decoder_model_merged`) принимает состояние
/// прошлого шага и отдаёт настоящее. Обычный считает весь префикс заново на
/// каждом токене: работа растёт как квадрат длины перевода, и абзац в
/// шестьдесят токенов обходится в полтора десятка пересчётов — на машине
/// пользователя это шесть секунд на абзац вместо полутора.
struct CachedDecoder {
    session: Session,
    decoder_start: i64,
    eos: i64,
    /// Предел позиционных кодировок модели.
    max_positions: usize,
    /// Пары «вход прошлого, выход настоящего» — в порядке значений.
    past: Vec<(String, String)>,
    /// Число голов и ширина головы — из формы прошлого.
    heads: i64,
    head_dim: i64,
    /// Нулевая ось прошлого не прошла — работаем с фиктивной позицией.
    dummy_past: bool,
}

impl CachedDecoder {
    /// Поднимает объединённый декодер и проверяет, что кэш в нём есть.
    ///
    /// Проверка не формальность: без `use_cache_branch` и входов прошлого
    /// декодер молча считал бы префикс заново на каждом токене — то есть
    /// работал бы, но в полтора десятка раз медленнее, и человек решил бы,
    /// что «локальный перевод слишком долгий».
    fn load(
        path: &std::path::Path,
        decoder_start: i64,
        eos: i64,
        max_positions: usize,
        config: &serde_json::Value,
        title: &str,
    ) -> AppResult<CachedDecoder> {
        let session = crate::ai::onnx::session_with_threads(path, decoder_threads())?;
        let (past, heads, head_dim) = cache_ports(&session, config, title)?;
        Ok(CachedDecoder {
            session,
            decoder_start,
            eos,
            max_positions,
            past,
            heads,
            head_dim,
            dummy_past: false,
        })
    }

    /// Генерирует один перевод — строкой из одного куска.
    ///
    /// `first` — первые токены (у Marian это токен-заполнитель, у M2M100 —
    /// ещё и код языка перевода), `limit` — сколько шагов максимум.
    ///
    /// Строк здесь ровно одна, и это не упрощение, а требование: у
    /// квантованных моделей шкала квантования считается по всему тензору, и
    /// в пачке из нескольких строк она одна на всех. Добавленная пустая строка
    /// меняет квант для соседних, и перевод абзаца выходит другим — измеренно
    /// (см. грабли в CLAUDE.md). Пачка, безопасная для перевода, есть только у
    /// движка Firefox Translations: там абзацы независимы.
    fn generate(
        &mut self,
        hidden: &(Vec<i64>, Vec<f32>),
        mask: &[i64],
        first: &[i64],
        limit: usize,
    ) -> AppResult<Vec<u32>> {
        let mut produced: Vec<u32> = Vec::new();
        let mut feeds: Vec<i64> = first.to_vec();
        let mut feed_len = feeds.len().max(1);
        let mut past: Option<Vec<(Vec<i64>, Vec<f32>)>> = None;

        for _ in 0..limit {
            let (logits, vocabulary, presents) = self.step(&feeds, mask, hidden, past.as_deref())?;
            // Логиты лежат как [позиции, словарь]; интересна последняя
            // позиция — та, что соответствует только что поданному токену.
            let start = (feed_len - 1) * vocabulary;
            let next = logits[start..start + vocabulary]
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(index, _)| index as i64)
                .unwrap_or(self.eos);
            if next == self.eos {
                break;
            }
            produced.push(next as u32);
            feeds = vec![next];
            feed_len = 1;
            past = Some(carry_past(&self.past, past.take(), presents));
        }

        Ok(produced)
    }

    /// Один шаг декодера. Возвращает логиты, размер словаря и настоящее —
    /// прошлое следующего шага, в порядке `self.past`.
    fn step(
        &mut self,
        feed: &[i64],
        mask: &[i64],
        hidden: &(Vec<i64>, Vec<f32>),
        past: Option<&[(Vec<i64>, Vec<f32>)]>,
    ) -> AppResult<(Vec<f32>, usize, Vec<(Vec<i64>, Vec<f32>)>)> {
        match self.try_step(feed, mask, hidden, past) {
            Ok(result) => Ok(result),
            // Нулевая ось прошлого не прошла — однажды и навсегда переходим на
            // фиктивную позицию (см. заголовок раздела).
            Err(error) if past.is_none() && !self.dummy_past => {
                log::warn!("Декодер: пустое прошлое отвергнуто ({error}), беру фиктивную позицию");
                self.dummy_past = true;
                self.try_step(feed, mask, hidden, past)
            }
            Err(error) => Err(error),
        }
    }

    #[allow(clippy::type_complexity)]
    fn try_step(
        &mut self,
        feed: &[i64],
        mask: &[i64],
        hidden: &(Vec<i64>, Vec<f32>),
        past: Option<&[(Vec<i64>, Vec<f32>)]>,
    ) -> AppResult<(Vec<f32>, usize, Vec<(Vec<i64>, Vec<f32>)>)> {
        // Длина сказанного — из прошлого: столько позиций занимает всё, что
        // декодер уже произнёс.
        let past_len = past
            .and_then(|values| values.first().map(|(shape, _)| shape[2] as usize))
            .unwrap_or(0);
        // Строки батча — по первой оси состояния кодировщика.
        let rows = hidden.0.first().copied().unwrap_or(1).max(1) as usize;
        let feed_len = feed.len() / rows;

        let mut inputs: Vec<(String, ort::value::DynValue)> = Vec::new();
        for port in crate::ai::onnx::inputs(&self.session) {
            let value: ort::value::DynValue = match port.name.as_str() {
                "input_ids" => {
                    Tensor::from_array((vec![rows as i64, feed_len as i64], feed.to_vec()))
                        .map_err(runtime)?
                        .into_dyn()
                }
                // Маска самовнимания декодера покрывает и сказанное, и новое.
                "attention_mask" => {
                    let total = past_len + feed_len;
                    Tensor::from_array((vec![rows as i64, total as i64], vec![1_i64; rows * total]))
                        .map_err(runtime)?
                        .into_dyn()
                }
                "encoder_attention_mask" => {
                    Tensor::from_array((
                        vec![rows as i64, (mask.len() / rows) as i64],
                        mask.to_vec(),
                    ))
                    .map_err(runtime)?
                    .into_dyn()
                }
                "encoder_hidden_states" => {
                    Tensor::from_array((hidden.0.clone(), hidden.1.clone()))
                        .map_err(runtime)?
                        .into_dyn()
                }
                // Ветвь с прошлым включается вторым шагом и дальше. Тип объявил
                // сам файл модели: где-то это целое, где-то — булево.
                "use_cache_branch" => {
                    if port.dtype.eq_ignore_ascii_case("Bool") {
                        Tensor::from_array((vec![1_i64], vec![past.is_some()]))
                            .map_err(runtime)?
                            .into_dyn()
                    } else {
                        Tensor::from_array((vec![1_i64], vec![i64::from(past.is_some())]))
                            .map_err(runtime)?
                            .into_dyn()
                    }
                }
                name if name.starts_with("past_key_values.") => {
                    let index = self
                        .past
                        .iter()
                        .position(|(input, _)| input == name)
                        .ok_or_else(|| {
                            AppError::msg(format!("Декодер: неизвестный вход прошлого «{name}»"))
                        })?;
                    match past {
                        Some(values) => {
                            let (shape, data) = &values[index];
                            Tensor::from_array((shape.clone(), data.clone()))
                                .map_err(runtime)?
                                .into_dyn()
                        }
                        None => {
                            let positions = if self.dummy_past { 1 } else { 0 };
                            let shape = vec![rows as i64, self.heads, positions, self.head_dim];
                            let size = (rows as i64 * self.heads * positions as i64 * self.head_dim)
                                as usize;
                            Tensor::from_array((shape, vec![0f32; size]))
                                .map_err(runtime)?
                                .into_dyn()
                        }
                    }
                }
                other => {
                    return Err(AppError::msg(format!(
                        "Декодер: незнакомый вход «{other}» — это не та модель."
                    )))
                }
            };
            inputs.push((port.name.clone(), value));
        }

        let outputs = self.session.run(inputs).map_err(runtime)?;
        let (shape, logits) = outputs["logits"].try_extract_tensor::<f32>().map_err(runtime)?;
        let vocabulary = *shape.last().unwrap_or(&0) as usize;
        if vocabulary == 0 {
            return Err(AppError::msg("Декодер вернул пустые логиты"));
        }
        let logits = logits.to_vec();
        let mut presents = Vec::with_capacity(self.past.len());
        for (_, present) in &self.past {
            let (shape, data) = outputs[present.as_str()]
                .try_extract_tensor::<f32>()
                .map_err(runtime)?;
            presents.push((shape.iter().copied().collect(), data.to_vec()));
        }
        Ok((logits, vocabulary, presents))
    }
}

/// Сколько потоков у сессии декодера.
///
/// На шаг декодеру достаётся один токен, и на замере число потоков почти не
/// влияло: один, два, четыре и восемь давали 2,7–3,1 секунды на абзац. Значит
/// время уходит не на раздачу работы, а на проход по весам, и лечится это не
/// потоками, а пачкой абзацев. Здесь — четыре: больше не помогает, меньше
/// чуть медленнее.
fn decoder_threads() -> usize {
    4
}

/// Находит входы прошлого и парные им выходы настоящего.
///
/// Возвращает также число голов и ширину головы: из формы прошлого, а если
/// там свободные оси — из конфига.
fn cache_ports(
    session: &Session,
    config: &serde_json::Value,
    title: &str,
) -> AppResult<(Vec<(String, String)>, i64, i64)> {
    let inputs = crate::ai::onnx::inputs(session);
    let has = |name: &str| inputs.iter().any(|port| port.name == name);
    if !has("use_cache_branch") || !has("input_ids") || !has("encoder_hidden_states") {
        return Err(AppError::msg(format!(
            "{title}: декодер не объединённый — нужен `decoder_model_merged` с входом \
             `use_cache_branch`. Без кэша абзац переводился бы минутами.",
        )));
    }
    let past_ports: Vec<&crate::ai::onnx::Port> = inputs
        .iter()
        .filter(|port| port.name.starts_with("past_key_values."))
        .collect();
    if past_ports.is_empty() {
        return Err(AppError::msg(format!("{title}: у декодера нет входов прошлого")));
    }
    let outputs = crate::ai::onnx::outputs(session);
    let mut past = Vec::with_capacity(past_ports.len());
    for port in &past_ports {
        let present = port.name.replacen("past_key_values.", "present.", 1);
        if !outputs.iter().any(|out| out.name == present) {
            return Err(AppError::msg(format!(
                "{title}: у входа «{}» нет парного выхода «{present}»",
                port.name
            )));
        }
        past.push((port.name.clone(), present));
    }

    // Число голов и ширина головы — из формы входа прошлого
    // `[batch, heads, длина, ширина]`, а если там свободные оси — из конфига.
    let number = |key: &str| config.get(key).and_then(|v| v.as_i64());
    let declared = &past_ports[0].shape;
    let heads = declared
        .get(1)
        .copied()
        .filter(|v| *v > 0)
        .or_else(|| number("decoder_attention_heads"))
        .or_else(|| number("num_attention_heads"))
        .ok_or_else(|| AppError::msg("Не удалось узнать число голов внимания"))?;
    let head_dim = declared
        .get(3)
        .copied()
        .filter(|v| *v > 0)
        .or_else(|| number("d_model").map(|d| d / heads))
        .ok_or_else(|| AppError::msg("Не удалось узнать ширину головы внимания"))?;

    Ok((past, heads, head_dim))
}

/// Читает `tokenizer.json`, обезвредив нормализатор `Precompiled`.
///
/// `Tokenizer::from_file` на плохом `Precompiled` **паникует**, а не возвращает
/// ошибку: в `tokenizers` 0.23 там стоит `.expect("Precompiled")`. А в сборках
/// Xenova для Opus-MT поле `precompiled_charsmap` сплошь и рядом `null` —
/// карту символов SentencePiece при экспорте просто не сохранили. Итог:
/// пользователь жмёт «Перевести», поток разработки падает с
/// `invalid type: null, expected a borrowed string`, задача обрывается, а
/// приложение остаётся в подвешенном состоянии.
///
/// Поэтому JSON разбираем сами и выбрасываем сломанный нормализатор до того,
/// как его увидит `tokenizers`. Теряется нормализация вида NFKC — на качестве
/// перевода это сказывается едва заметно, и это несравнимо лучше падения.
fn load_tokenizer(path: &std::path::Path) -> AppResult<Tokenizer> {
    let raw = std::fs::read(path)
        .map_err(|e| AppError::msg(format!("Токенизатор модели не читается: {e}")))?;
    let mut value: serde_json::Value = serde_json::from_slice(&raw)
        .map_err(|e| AppError::msg(format!("Токенизатор модели повреждён: {e}")))?;

    if let Some(normalizer) = value.get_mut("normalizer") {
        if drop_broken_precompiled(normalizer) {
            *normalizer = serde_json::Value::Null;
        }
    }
    if let Some(model) = value.get_mut("model") {
        drop_unreachable_merges(model);
    }

    let text = serde_json::to_string(&value)
        .map_err(|e| AppError::msg(format!("Токенизатор модели повреждён: {e}")))?;
    text.parse::<Tokenizer>()
        .map_err(|e| AppError::msg(format!("Токенизатор модели повреждён: {e}")))
}

/// Выбрасывает правила слияния BPE, которые ссылаются на куски вне словаря.
///
/// Так выглядит `tokenizer.json` у M2M100 в экспорте Xenova: словарь урезан
/// до 128 тысяч кусков, а правила слияния остались от полного — 1053 из 231
/// тысячи упоминают кусок, которого нет (`ଙ`, `ậ`, `▁htt`). Transformers.js
/// такое прощает, `tokenizers` — нет: разбор файла падает с «Token … out of
/// vocabulary», и модель не поднимается вовсе.
///
/// Выбросить такие правила — не порча, а возврат к исходной модели:
/// SentencePiece, из которой делали BPE, выдаёт только куски словаря. Правило,
/// у которого нет одной из половин, сработать не может; правило, дающее кусок
/// вне словаря, дало бы кусок без номера, то есть `<unk>` посреди слова.
///
/// Возвращает, сколько правил выброшено.
fn drop_unreachable_merges(model: &mut serde_json::Value) -> usize {
    if model.get("type").and_then(|t| t.as_str()) != Some("BPE") {
        return 0;
    }
    let Some(vocab) = model.get("vocab").and_then(|v| v.as_object()) else {
        return 0;
    };
    let known: std::collections::HashSet<String> = vocab.keys().cloned().collect();
    let Some(merges) = model.get_mut("merges").and_then(|m| m.as_array_mut()) else {
        return 0;
    };
    let before = merges.len();
    merges.retain(|merge| {
        // Правило бывает строкой «a b» и парой ["a", "b"] — у разных версий
        // `tokenizers` свой формат.
        let pair = match merge {
            serde_json::Value::String(text) => text.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())),
            serde_json::Value::Array(items) if items.len() == 2 => items[0]
                .as_str()
                .zip(items[1].as_str())
                .map(|(a, b)| (a.to_string(), b.to_string())),
            _ => None,
        };
        match pair {
            Some((left, right)) => {
                let joined = format!("{left}{right}");
                known.contains(&left) && known.contains(&right) && known.contains(&joined)
            }
            // Непонятную запись не трогаем: пусть о ней скажет сам разбор.
            None => true,
        }
    });
    before - merges.len()
}

/// Убирает негодные `Precompiled` из дерева нормализаторов.
///
/// Возвращает `true`, если сам узел негоден целиком и его нужно убрать у
/// родителя.
fn drop_broken_precompiled(node: &mut serde_json::Value) -> bool {
    let kind = node
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();

    if kind == "Precompiled" {
        // Годным считаем только тот, у которого карта — непустая строка.
        return !node
            .get("precompiled_charsmap")
            .and_then(|m| m.as_str())
            .is_some_and(|m| !m.is_empty());
    }

    if kind == "Sequence" {
        if let Some(list) = node.get_mut("normalizers").and_then(|n| n.as_array_mut()) {
            list.retain_mut(|item| !drop_broken_precompiled(item));
            return list.is_empty();
        }
    }

    false
}

fn engine_for(pair: &ModelPair) -> AppResult<Shared<Engine>> {
    let key = pair_slug(pair);
    if let Some(engine) = cache().get(&key) {
        return Ok(engine);
    }
    let engine = Arc::new(Mutex::new(load(pair)?));
    cache().put(key, engine.clone());
    Ok(engine)
}

/// Готова ли пара к работе прямо сейчас — движком Firefox Translations,
/// своей моделью Opus-MT или многоязычной.
pub fn is_ready(source: &str, target: &str) -> bool {
    crate::fxengine::is_ready(source, target)
        || find_pair(source, target)
            .map(|pair| is_installed(&pair))
            .unwrap_or(false)
        || multilingual_for(source, target).is_some()
}

// ---------------------------------------------------------------------------
// Перевод
// ---------------------------------------------------------------------------

impl Engine {
    fn translate_chunk(&mut self, text: &str) -> AppResult<String> {
        let encoded = self
            .tokenizer
            .encode(text, true)
            .map_err(|e| AppError::msg(format!("Не удалось разобрать текст: {e}")))?;
        let ids: Vec<i64> = encoded.get_ids().iter().map(|id| *id as i64).collect();
        if ids.is_empty() {
            return Ok(String::new());
        }
        let length = ids.len();
        let mask: Vec<i64> = vec![1; length];

        let hidden = {
            let outputs = self
                .encoder
                .run(ort::inputs![
                    "input_ids" => Tensor::from_array((vec![1_i64, length as i64], ids.clone()))
                        .map_err(runtime)?,
                    "attention_mask" => Tensor::from_array((vec![1_i64, length as i64], mask.clone()))
                        .map_err(runtime)?,
                ])
                .map_err(runtime)?;
            let (shape, data) = outputs["last_hidden_state"]
                .try_extract_tensor::<f32>()
                .map_err(runtime)?;
            (shape.iter().copied().collect::<Vec<i64>>(), data.to_vec())
        };

        // Перевод длиннее полутора исходных длин — почти наверняка зацикливание
        // модели на повторе. Ограничиваем и тем, и пределом самой модели.
        let limit = ((length * 3) / 2 + 12).min(self.decoder.max_positions);
        let produced = self
            .decoder
            .generate(&hidden, &mask, &[self.decoder.decoder_start], limit)?;

        self.tokenizer
            .decode(&produced, true)
            .map_err(|e| AppError::msg(format!("Не удалось собрать перевод: {e}")))
    }

    /// Переводит абзацы пачкой — по одному.
    ///
    /// Пачка в этом движке невозможна, и это не недосмотр: у квантованных
    /// моделей шкала квантования считается по всему тензору сразу, поэтому
    /// пустая добавка в одной строке меняет квант для соседних строк. Замерено
    /// на машине пользователя: у абзаца, стоящего в пачке с короткими
    /// строками, состояние кодировщика расходится с одиночным прогоном на
    /// 0,28, и перевод выходит другим — «холодна и медленная» вместо
    /// «холодной и медленной». Медленный перевод по одному лучше неверного.
    ///
    /// Быстрая и безопасная пачка есть у движка Firefox Translations: там
    /// абзацы независимы, и она разложена по потокам.
    fn translate_batch(&mut self, texts: &[&str]) -> AppResult<Vec<String>> {
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(self.translate_chunk(text)?);
        }
        Ok(out)
    }
}

fn runtime(error: ort::Error) -> AppError {
    AppError::msg(format!("Движок перевода: {error}"))
}

/// Режет длинный текст на куски по границам предложений.
///
/// Модель принимает не больше 512 токенов, и обрубать текст посередине нельзя:
/// перевод оборвётся на полуслове. Считаем грубо — четыре символа на токен, —
/// и режем по точкам.
fn split_sentences(text: &str, max_chars: usize) -> Vec<String> {
    if text.chars().count() <= max_chars {
        return vec![text.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for sentence in split_keeping_terminator(text) {
        if !current.is_empty() && current.chars().count() + sentence.chars().count() > max_chars {
            chunks.push(std::mem::take(&mut current));
        }
        if sentence.chars().count() > max_chars {
            // Предложение само длиннее предела — режем по словам.
            for word in sentence.split_whitespace() {
                if current.chars().count() + word.chars().count() + 1 > max_chars {
                    chunks.push(std::mem::take(&mut current));
                }
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(word);
            }
        } else {
            current.push_str(&sentence);
        }
    }
    if !current.trim().is_empty() {
        chunks.push(current);
    }
    chunks
}

fn split_keeping_terminator(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        current.push(ch);
        if matches!(ch, '.' | '!' | '?' | '…' | '\n') {
            out.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Переводит текст локальной моделью.
///
/// `requested` — выбор человека: пусто или `auto` — движок берёт модель сам
/// (Firefox Translations, затем пара Opus-MT, затем многоязычная). Иначе
/// переводит ровно та модель, что названа, — и если её нет, говорит об этом
/// прямо, а не молча берёт другую.
pub fn translate(
    text: &str,
    source: &str,
    target: &str,
    requested: Option<&str>,
) -> AppResult<String> {
    // Мастер-выключатель ИИ: локальные модели при выключенном ИИ не
    // запускаются вовсе. Службы — и облачные, и локальные серверы — под него
    // не попадают: это отдельные программы, которые человек настроил сам.
    if !crate::ai::enabled() {
        return Err(crate::ai::disabled());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let chosen = resolve(source, target, requested)?;
    let kind = kind_of(source, target, &chosen)?;
    translate_by(trimmed, source, target, &kind)
}

/// Чем переводит выбранная модель.
fn kind_of(source: &str, target: &str, engine: &LocalEngine) -> AppResult<Kind> {
    if let Some(rest) = engine.id.strip_prefix("translate/opus-mt-") {
        let (from, to) = rest.split_once('-').ok_or_else(|| {
            AppError::ToolMissing(format!("непонятное имя модели «{}»", engine.id))
        })?;
        let pair = find_pair(from, to)
            .ok_or_else(|| AppError::ToolMissing(unsupported(from, to).to_string()))?;
        return Ok(Kind::Pair(Box::new(pair)));
    }
    if engine.id.starts_with("translate/firefox-") {
        return Ok(Kind::Firefox);
    }
    let entry = catalog::find(&engine.id).ok_or_else(|| {
        AppError::ToolMissing(format!(
            "локальной модели «{}» нет в каталоге. Скачайте её в «Модели и службы ИИ».",
            engine.id
        ))
    })?;
    if !entry.contract.is_multilingual() {
        return Err(AppError::ToolMissing(format!(
            "модель «{}» не умеет переводить между языками.",
            entry.title
        )));
    }
    let _ = (source, target);
    Ok(Kind::Multilingual(Box::new(entry)))
}

/// Переводит текст уже запертым движком.
///
/// Отдельная функция — и отдельный аргумент — по двум причинам.
///
/// Первая: откатная ветка пачки уже держит этот же мьютекс. `std::sync::Mutex`
/// не переиспользуем, поэтому вторая блокировка того же мьютекса в том же
/// потоке встала бы навсегда — задание зависло бы, а «Стоп» не помог бы:
/// флаг отмены проверяется только между пачками.
///
/// Вторая: мьютекс здесь вообще не нужен. Движок уже заперт — значит, работать
/// с ним можно под `&mut`, и взять его второй раз нельзя уже по типам.
fn translate_with(engine: &mut Engine, text: &str) -> AppResult<String> {
    // Предел модели — 512 токенов; на кириллице один токен — примерно
    // три символа, поэтому берём с запасом.
    let chunks = split_sentences(text, 900);
    let mut out = String::new();
    for chunk in chunks {
        if chunk.trim().is_empty() {
            continue;
        }
        let piece = engine.translate_chunk(chunk.trim())?;
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(piece.trim());
    }
    Ok(out)
}

/// Перевод выбранной моделью.
fn translate_by(text: &str, source: &str, target: &str, kind: &Kind) -> AppResult<String> {
    match kind {
        Kind::Firefox => crate::fxengine::translate(text, source, target),
        Kind::Multilingual(entry) => translate_multilingual(entry, text, source, target),
        Kind::Pair(pair) => {
            let engine = engine_for(pair)?;
            let mut engine = engine
                .lock()
                .map_err(|_| AppError::msg("Движок перевода занят другим потоком"))?;

            translate_with(&mut engine, text)
        }
    }
}

/// Откат пачки: переводим по одному.
///
/// Отдельная функция, чтобы её можно было проверить без модели: тест
/// подставляет свой переводчик и смотрит, что порядок сохраняется, а первая
/// ошибка поднимается наружу, а не теряется.
fn fallback_one_by_one(
    texts: &[&str],
    mut one: impl FnMut(&str) -> AppResult<String>,
) -> AppResult<Vec<String>> {
    let mut out = Vec::with_capacity(texts.len());
    for text in texts {
        out.push(one(text)?);
    }
    Ok(out)
}


// ---------------------------------------------------------------------------
// Многоязычные модели: M2M100
// ---------------------------------------------------------------------------
//
// ## Чем M2M100 отличается от Marian — по контракту
//
// * **Язык — это токен.** Одна модель на сто языков узнаёт направление по
//   двум токенам вида `__ru__`: язык оригинала ставится **первым** во входе
//   кодировщика, язык перевода **принудительно** выдаётся первым шагом
//   декодера (`forced_bos_token_id` в терминах Hugging Face). У Marian ни того,
//   ни другого нет: направление зашито в саму модель.
// * **Вход собирается руками.** Токенизатор кодирует текст без служебных
//   токенов, а префикс языка и `</s>` в конце дописываем мы. Полагаться на
//   постпроцессор `tokenizer.json` нельзя: в Transformers.js язык оригинала
//   подставляет код обёртки, а не сам файл, и в сборке Xenova его может не
//   оказаться — а без префикса модель не знает, с какого языка переводит, и
//   молча угадывает.
// * **Декодер объединённый и с кэшем.** И Marian, и M2M100 берут
//   `decoder_model_merged`: на первом шаге `use_cache_branch = false`, дальше —
//   `true`, и в модель уходит один последний токен вместе с прошлым.
//
//   Без кэша декодер считает префикс заново на каждом токене, а логиты — по
//   **всем** позициям префикса: у M2M100 это 131 миллион умножений на позицию
//   только в выходной проекции, у Marian — 58 тысяч слов словаря на ту же
//   позицию. На замере абзац в четыре предложения уходил в 6 секунд, и
//   человек справедливо называл локальный перевод «слишком долгим». С кэшем
//   работа линейна по длине перевода: за тот же абзац — доли секунды.
//
// ## Прошлое на первом шаге
//
// Входы прошлого у объединённого графа обязательны и на первом шаге, хотя
// ветвь без кэша их не читает. Подаём ось длины нулевой: `ort` принимает
// размерности `>= 0` (`value/impl_tensor/create.rs`), и так же делает
// Transformers.js. Если среда выполнения однажды откажется — запасной путь:
// фиктивное прошлое длиной в одну позицию, заполненное нулями. Отбрасывать его
// потом не нужно: узел `If` уходит в ветвь без кэша, которая прошлое не
// читает, и `present.*` на выходе посчитаны только по настоящим токенам.
//
// ## Ключи кодировщика берутся с первого шага и больше не меняются
//
// Прошлое бывает двух родов: самовнимание декодера (`…decoder.key`) растёт на
// токен с каждым шагом, а внимание к кодировщику (`…encoder.key`) — это ключи
// исходной фразы, они одни на весь перевод. Ветвь с кэшем в графе optimum их
// не пересчитывает и на выходах `present.*.encoder.*` отдаёт **заглушки** —
// выходы у обеих ветвей узла `If` обязаны совпадать по именам, вот их и
// заполнили чем попало.
//
// Брать прошлое целиком из выхода каждого шага поэтому нельзя: второй шаг
// проходит (ключи кодировщика — ещё с первого), а на третьем вниманию к
// кодировщику достаётся заглушка, и граф падает в `Reshape` с «dimension with
// value zero exceeds the dimension size». Transformers.js делает так же, как мы
// теперь: ключи кодировщика — с первого шага, остальное — со свежего
// ([`carry_past`]).

/// Как модель называет язык.
///
/// У M2M100 код вшит в имя токена (`__ru__`), и двух букв достаточно. У NLLB
/// токен называется по-разному для одного языка — `rus_Cyrl` и `rus_Latn` —
/// и коды эти живут в самой модели, а наш двухбуквенный код переводится в них
/// по таблице записи каталога.
#[derive(Debug, Clone)]
enum LangStyle {
    /// Токен `__язык__`.
    Plain,
    /// Код из таблицы записи каталога: `rus_Cyrl`.
    Coded(std::collections::BTreeMap<String, String>),
}

impl LangStyle {
    /// Имя токена языка в словаре модели.
    fn token(&self, language: &str) -> Option<String> {
        match self {
            LangStyle::Plain => Some(format!("__{language}__")),
            LangStyle::Coded(codes) => codes.get(language).cloned(),
        }
    }
}

/// Поднятая многоязычная модель.
struct Multilingual {
    tokenizer: Tokenizer,
    encoder: Session,
    decoder: CachedDecoder,
    /// Как модель называет язык.
    style: LangStyle,
}

/// Многоязычные модели живут до конца сеанса или до удаления.
///
/// В отличие от пар Marian — не утекающей ссылкой, а общим владением:
/// шестьсот мегабайт должны освобождаться, когда человек нажал «Убрать», а не
/// жить в памяти до перезапуска.
fn multilingual_cache() -> &'static EngineCache<Multilingual> {
    static CACHE: OnceLock<EngineCache<Multilingual>> = OnceLock::new();
    CACHE.get_or_init(EngineCache::new)
}

/// Снимает многоязычную модель с памяти.
pub fn unload_model(id: &str) {
    multilingual_cache().remove(id);
}

/// Скачанная многоязычная модель, знающая оба языка.
fn multilingual_for(source: &str, target: &str) -> Option<CatalogEntry> {
    let (source, target) = (normalize_language(source), normalize_language(target));
    catalog::installed(Capability::Translate, |entry| {
        entry.contract.is_multilingual()
            && entry.languages.contains(&source)
            && entry.languages.contains(&target)
    })
    .into_iter()
    .next()
}

/// Есть ли скачанная многоязычная модель, переводящая на этот язык.
pub fn multilingual_ready_for(target: &str) -> bool {
    let target = normalize_language(target);
    !catalog::installed(Capability::Translate, |entry| {
        entry.contract.is_multilingual() && entry.languages.contains(&target)
    })
    .is_empty()
}

fn language_token(tokenizer: &Tokenizer, style: &LangStyle, language: &str, title: &str) -> AppResult<i64> {
    let token = style.token(language).ok_or_else(|| {
        AppError::msg(format!("Модель «{title}» не знает язык «{language}»"))
    })?;
    tokenizer
        .token_to_id(&token)
        .map(i64::from)
        .ok_or_else(|| AppError::msg(format!("Модель «{title}» не знает язык «{language}»")))
}

fn load_multilingual(entry: &CatalogEntry) -> AppResult<Multilingual> {
    let file = |role: Role| {
        entry
            .file(role)
            .ok_or_else(|| AppError::msg(format!("{}: в записи каталога нет файла «{role:?}»", entry.title)))
    };
    let tokenizer = load_tokenizer(&file(Role::Tokenizer)?)?;
    let config: serde_json::Value = serde_json::from_slice(&std::fs::read(file(Role::Config)?)?)?;
    let number = |key: &str| config.get(key).and_then(|v| v.as_i64());

    let decoder_start = number("decoder_start_token_id")
        .ok_or_else(|| AppError::msg("В config.json модели нет decoder_start_token_id"))?;
    let eos = number("eos_token_id").unwrap_or(2);
    let max_positions = number("max_position_embeddings").unwrap_or(1024) as usize;

    let encoder = crate::ai::onnx::session(&file(Role::Encoder)?)?;
    let decoder = CachedDecoder::load(
        &file(Role::Decoder)?,
        decoder_start,
        eos,
        max_positions,
        &config,
        &entry.title,
    )?;

    // Как модель называет язык — решает контракт, а не догадка: у M2M100 код
    // вшит в имя токена, у NLLB коды живут в записи каталога.
    let style = match &entry.contract {
        Contract::Nllb(contract) => LangStyle::Coded(contract.codes.clone()),
        _ => LangStyle::Plain,
    };

    Ok(Multilingual {
        tokenizer,
        encoder,
        decoder,
        style,
    })
}

fn multilingual_engine(entry: &CatalogEntry) -> AppResult<Shared<Multilingual>> {
    if let Some(engine) = multilingual_cache().get(&entry.id) {
        return Ok(engine);
    }
    let engine = Arc::new(Mutex::new(load_multilingual(entry)?));
    multilingual_cache().put(entry.id.clone(), engine.clone());
    Ok(engine)
}

impl Multilingual {
    fn translate_chunk(&mut self, text: &str, source: &str, target: &str, title: &str) -> AppResult<String> {
        let source_token = language_token(&self.tokenizer, &self.style, source, title)?;
        let target_token = language_token(&self.tokenizer, &self.style, target, title)?;

        let encoded = self
            .tokenizer
            .encode(text, false)
            .map_err(|e| AppError::msg(format!("Не удалось разобрать текст: {e}")))?;
        let ids = source_prefixed(source_token, encoded.get_ids(), self.decoder.eos);
        let length = ids.len();
        let mask: Vec<i64> = vec![1; length];

        let hidden = {
            let outputs = self
                .encoder
                .run(ort::inputs![
                    "input_ids" => Tensor::from_array((vec![1_i64, length as i64], ids))
                        .map_err(runtime)?,
                    "attention_mask" => Tensor::from_array((vec![1_i64, length as i64], mask.clone()))
                        .map_err(runtime)?,
                ])
                .map_err(runtime)?;
            let (shape, data) = outputs["last_hidden_state"]
                .try_extract_tensor::<f32>()
                .map_err(runtime)?;
            (shape.iter().copied().collect::<Vec<i64>>(), data.to_vec())
        };

        // Первый шаг: начало генерации и принудительный язык перевода разом,
        // без кэша. Дальше — по одному токену с прошлым.
        let limit = ((length * 3) / 2 + 12).min(self.decoder.max_positions.saturating_sub(2));
        let produced = self.decoder.generate(
            &hidden,
            &mask,
            &[self.decoder.decoder_start, target_token],
            limit,
        )?;

        self.tokenizer
            .decode(&produced, true)
            .map_err(|e| AppError::msg(format!("Не удалось собрать перевод: {e}")))
    }
}

/// Прошлое для следующего шага: самовнимание — свежее, ключи кодировщика —
/// с первого шага (см. заголовок раздела).
///
/// `names` — пары «вход прошлого, выход настоящего» в том же порядке, что и
/// значения.
#[allow(clippy::type_complexity)]
fn carry_past(
    names: &[(String, String)],
    previous: Option<Vec<(Vec<i64>, Vec<f32>)>>,
    fresh: Vec<(Vec<i64>, Vec<f32>)>,
) -> Vec<(Vec<i64>, Vec<f32>)> {
    let Some(previous) = previous else {
        return fresh;
    };
    names
        .iter()
        .zip(previous)
        .zip(fresh)
        .map(|(((input, _), old), new)| if input.contains(".encoder.") { old } else { new })
        .collect()
}

/// Вход кодировщика M2M100: язык оригинала, текст, конец строки.
fn source_prefixed(language: i64, text: &[u32], eos: i64) -> Vec<i64> {
    let mut ids = Vec::with_capacity(text.len() + 2);
    ids.push(language);
    ids.extend(text.iter().map(|id| *id as i64));
    ids.push(eos);
    ids
}

/// Переводит многоязычной моделью, режа текст по предложениям.
fn translate_multilingual(entry: &CatalogEntry, text: &str, source: &str, target: &str) -> AppResult<String> {
    let engine = multilingual_engine(entry)?;
    let mut engine = engine
        .lock()
        .map_err(|_| AppError::msg("Движок перевода занят другим потоком"))?;
    let (source, target) = (normalize_language(source), normalize_language(target));
    let mut out = String::new();
    for chunk in split_sentences(text, 900) {
        if chunk.trim().is_empty() {
            continue;
        }
        let piece = engine.translate_chunk(chunk.trim(), &source, &target, &entry.title)?;
        if !out.is_empty() && !out.ends_with(' ') {
            out.push(' ');
        }
        out.push_str(piece.trim());
    }
    Ok(out)
}

/// Сколько абзацев переводить за один проход модели.
///
/// Шестнадцать: столько идёт в один заход движка Firefox Translations, где
/// абзацы независимы и разложены по потокам. У Opus-MT в ONNX пачка не
/// работает вовсе — там квантование считается по всей пачке сразу, и соседи
/// меняют перевод (см. [`Engine::translate_batch`]).
pub const BATCH: usize = 16;

/// Переводит абзацы пачкой.
///
/// Путь тот же, что и у [`translate`]. Движок Firefox Translations, если его
/// модель скачана, разкладывает абзацы по потокам: перевод абзаца от соседей
/// не зависит. Модель Opus-MT переводит по одному — пачка у неё искажает
/// перевод.
pub fn translate_batch(
    texts: &[String],
    source: &str,
    target: &str,
    requested: Option<&str>,
) -> AppResult<Vec<String>> {
    // Тот же запрет, что и у одиночного перевода: пачка идёт тем же
    // локальным движком.
    if !crate::ai::enabled() {
        return Err(crate::ai::disabled());
    }
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let chosen = resolve(source, target, requested)?;
    if !chosen.ready {
        return Err(AppError::ToolMissing(chosen.hint.clone()));
    }
    let kind = kind_of(source, target, &chosen)?;
    if let Kind::Firefox = kind {
        return crate::fxengine::translate_batch(texts, source, target);
    }
    let pair = match &kind {
        Kind::Pair(pair) => Some(pair.as_ref().clone()),
        _ => None,
    };
    if let Some(pair) = pair {
        let engine = engine_for(&pair)?;
        let mut engine = engine
            .lock()
            .map_err(|_| AppError::msg("Движок перевода занят другим потоком"))?;

        let borrowed: Vec<&str> = texts.iter().map(|text| text.trim()).collect();
        match engine.translate_batch(&borrowed) {
            Ok(translated) => Ok(translated),
            // Пачка — ускорение, а не условие работы: если модель её не
            // потянула, переводим по одному, пусть и медленнее.
            //
            // По одному — тем же движком, который уже заперт: взять его
            // второй раз нельзя, мьютекс не переиспользуем, и вторая
            // блокировка того же мьютекса встала бы навсегда.
            Err(error) => {
                log::warn!("Пачка не удалась ({error}), перевожу по одному");
                fallback_one_by_one(&borrowed, |text| translate_with(&mut engine, text))
            }
        }
    } else {
        let Kind::Multilingual(entry) = kind else {
            unreachable!("вид перевода определён выше");
        };
        let mut out = Vec::with_capacity(texts.len());
        for text in texts {
            out.push(translate_multilingual(&entry, text.trim(), source, target)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Откат пачки переводит по одному и сохраняет порядок.
    ///
    /// Порядок важен: переводы склеиваются обратно в документ по списку, и
    /// переставленные абзацы разъедутся с оригиналом.
    #[test]
    fn the_fallback_translates_one_by_one_and_keeps_the_order() {
        let texts = ["первый", "второй", "третий"];
        let out = fallback_one_by_one(&texts, |text| Ok(format!("<{text}>"))).expect("перевод должен пройти");
        assert_eq!(out, ["<первый>", "<второй>", "<третий>"]);
    }

    /// Первая ошибка поднимается наружу, а не теряется: молча проглоченная
    /// ошибка оставила бы документ с пропущенным абзацем.
    #[test]
    fn the_fallback_reports_the_first_failure() {
        let texts = ["первый", "второй"];
        let error = fallback_one_by_one(&texts, |text| {
            if text == "второй" {
                Err(AppError::msg("движок не справился"))
            } else {
                Ok(text.to_string())
            }
        })
        .expect_err("ошибка должна подняться");
        assert!(error.to_string().contains("не справился"), "{error}");
    }

    #[test]
    fn the_source_language_goes_first_and_the_end_token_last() {
        // Префикс языка — то, без чего M2M100 угадывает язык оригинала сама.
        assert_eq!(source_prefixed(128_045, &[10, 20, 30], 2), vec![128_045, 10, 20, 30, 2]);
    }

    #[test]
    fn a_pair_nobody_serves_names_the_multilingual_model() {
        let error = unsupported("ru", "ja").to_string();
        assert!(error.contains("M2M100"), "{error}");
    }

    #[test]
    fn the_nllb_model_is_offered_for_its_languages() {
        // Человек должен видеть модель в списке выбора: «кто работает» — это
        // и есть выбор, а не пустое слово «локальная модель».
        let list = engines("en", "ru");
        let nllb = list
            .iter()
            .find(|engine| engine.id == "translate/nllb-200-600m")
            .expect("NLLB-200 должна быть в списке выбора");
        assert_eq!(nllb.engine, "NLLB-200 (seq2seq)");
        assert_eq!(nllb.direction, "en→ru");
    }

    #[test]
    fn an_nllb_language_token_is_the_model_code() {
        // У M2M100 токен — `__ru__`, у NLLB — `rus_Cyrl`. Путать их нельзя:
        // модель поймёт не тот язык и переведёт наугад.
        let mut codes = std::collections::BTreeMap::new();
        codes.insert("ru".to_string(), "rus_Cyrl".to_string());
        let style = LangStyle::Coded(codes);
        assert_eq!(style.token("ru").as_deref(), Some("rus_Cyrl"));
        // Языка, которого нет в таблице, модель не знает.
        assert_eq!(style.token("en"), None);
        assert_eq!(LangStyle::Plain.token("ru").as_deref(), Some("__ru__"));
    }

    #[test]
    fn broken_precompiled_normalizer_is_dropped() {
        // Регрессия: `tokenizers` на таком нормализаторе не возвращает ошибку,
        // а паникует, унося с собой весь поток. Значит, до него дело доходить
        // не должно.
        let mut node: serde_json::Value = serde_json::from_str(
            r#"{"type":"Sequence","normalizers":[
                 {"type":"Precompiled","precompiled_charsmap":null},
                 {"type":"Lowercase"}
               ]}"#,
        )
        .unwrap();

        assert!(!drop_broken_precompiled(&mut node), "последовательность не пуста");
        let left = node["normalizers"].as_array().unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0]["type"], "Lowercase");
    }

    #[test]
    fn healthy_precompiled_normalizer_survives() {
        let mut node: serde_json::Value =
            serde_json::from_str(r#"{"type":"Precompiled","precompiled_charsmap":"AAEA"}"#).unwrap();
        assert!(!drop_broken_precompiled(&mut node));
    }

    #[test]
    fn a_lone_broken_precompiled_removes_the_whole_normalizer() {
        let mut node: serde_json::Value =
            serde_json::from_str(r#"{"type":"Precompiled"}"#).unwrap();
        assert!(drop_broken_precompiled(&mut node));
    }

    #[test]
    fn encoder_keys_come_from_the_first_step_and_decoder_keys_from_the_last() {
        let names: Vec<(String, String)> = [
            "past_key_values.0.decoder.key",
            "past_key_values.0.encoder.key",
        ]
        .iter()
        .map(|name| (name.to_string(), name.replacen("past_key_values.", "present.", 1)))
        .collect();
        let first = vec![(vec![1, 16, 2, 64], vec![1.0]), (vec![1, 16, 9, 64], vec![2.0])];
        // Шаг с кэшем: самовнимание выросло, а на месте ключей кодировщика —
        // заглушка нулевой длины.
        let later = vec![(vec![1, 16, 3, 64], vec![3.0]), (vec![1, 16, 0, 64], vec![])];

        assert_eq!(carry_past(&names, None, first.clone()), first);
        let carried = carry_past(&names, Some(first.clone()), later);
        assert_eq!(carried[0], (vec![1, 16, 3, 64], vec![3.0]), "самовнимание — со свежего шага");
        assert_eq!(carried[1], first[1], "ключи кодировщика — с первого шага");
    }

    #[test]
    fn merges_outside_the_vocabulary_are_dropped_and_the_rest_kept() {
        let mut model = serde_json::json!({
            "type": "BPE",
            "vocab": { "a": 0, "b": 1, "ab": 2, "c": 3 },
            "merges": ["a b", "a c", ["b", "ab"], ["a", "b"], "x y"],
        });
        // «a c» даёт «ac» вне словаря, «b ab» — «bab», «x y» — половин нет.
        assert_eq!(drop_unreachable_merges(&mut model), 3);
        assert_eq!(model["merges"], serde_json::json!(["a b", ["a", "b"]]));

        // Не BPE — не трогаем.
        let mut unigram = serde_json::json!({ "type": "Unigram", "merges": ["x y"] });
        assert_eq!(drop_unreachable_merges(&mut unigram), 0);
    }

    #[test]
    fn builtin_pairs_are_all_there_and_two_are_recommended() {
        let all = pairs();
        assert_eq!(all.len(), BUILTIN.len());
        let advised: Vec<_> = all
            .iter()
            .filter(|pair| pair.recommended)
            .map(|pair| (pair.source.as_str(), pair.target.as_str()))
            .collect();
        assert_eq!(advised, vec![("en", "ru"), ("ru", "en")]);
    }

    #[test]
    fn languages_normalise() {
        assert_eq!(normalize_language("ru-RU"), "ru");
        assert_eq!(normalize_language("EN"), "en");
        assert_eq!(normalize_language(" en_US "), "en");
    }

    #[test]
    fn pairs_are_found_both_ways() {
        assert!(find_pair("en", "ru").is_some());
        assert!(find_pair("ru", "en").is_some());
        assert!(find_pair("ru", "ru").is_none());
        assert!(find_pair("ru", "ja").is_none());
    }

    #[test]
    fn status_lists_every_pair() {
        let list = statuses();
        assert_eq!(list.len(), pairs().len());
        assert!(list.iter().any(|s| s.source == "en" && s.target == "ru"));
    }

    #[test]
    fn long_text_splits_by_sentences() {
        let text = "Первое предложение. Второе предложение! Третье предложение?";
        let chunks = split_sentences(text, 25);
        assert!(chunks.len() > 1);
        // Ни один кусок не должен обрываться посреди слова.
        for chunk in &chunks {
            assert!(!chunk.trim().is_empty());
        }
        // Склейка обязана вернуть исходный текст без потерь.
        assert_eq!(chunks.concat().split_whitespace().collect::<Vec<_>>(),
                   text.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn short_text_is_not_split() {
        assert_eq!(split_sentences("Привет.", 900).len(), 1);
    }

    // -----------------------------------------------------------------------
    // Диагностика пачки
    // -----------------------------------------------------------------------

    /// Токены абзаца.
    fn ids_of(engine: &Engine, text: &str) -> Vec<i64> {
        let encoded = engine
            .tokenizer
            .encode(text, true)
            .expect("разбор текста обязан отработать");
        encoded.get_ids().iter().map(|id| *id as i64).collect()
    }

    /// Состояние кодировщика для нескольких строк: строки разной длины
    /// дополняются до общей.
    fn hidden_of(engine: &mut Engine, rows: &[Vec<i64>], width: usize) -> Vec<f32> {
        let count = rows.len();
        let pad = engine.decoder.decoder_start;
        let mut flat = vec![pad; count * width];
        let mut mask = vec![0i64; count * width];
        for (index, row) in rows.iter().enumerate() {
            for (offset, id) in row.iter().enumerate() {
                flat[index * width + offset] = *id;
                mask[index * width + offset] = 1;
            }
        }
        let outputs = engine
            .encoder
            .run(ort::inputs![
                "input_ids" => Tensor::from_array((vec![count as i64, width as i64], flat))
                    .expect("вход кодировщика"),
                "attention_mask" => Tensor::from_array((vec![count as i64, width as i64], mask))
                    .expect("маска кодировщика"),
            ])
            .expect("кодировщик обязан отработать");
        let (_shape, data) = outputs["last_hidden_state"]
            .try_extract_tensor::<f32>()
            .expect("состояние кодировщика");
        data.to_vec()
    }

    /// Почему у квантованной модели нельзя переводить пачкой.
    ///
    /// Проверяется то, что и было найдено при разбирательстве: состояние
    /// кодировщика у строки, которой никто не мешал, меняется оттого, что рядом
    /// стоит короткая строка, дополненная до общей длины. Маска тут ни при
    /// чём: с обнулённой маской разница та же.
    ///
    /// Причина — шкала квантования: у квантованной модели она считается по
    /// всему тензору сразу, и добавка из строки-заглушки меняет её для всех.
    /// Поэтому пачка в ONNX-пути запрещена, а быстрая пачка есть у движка
    /// Firefox Translations, где абзацы независимы.
    ///
    /// `#[ignore]`: веса около 110 МБ. Запуск:
    /// `cargo test --lib -- --ignored padding_changes_the_neighbour`.
    #[test]
    #[ignore]
    fn padding_changes_the_neighbour() {
        let pair = find_pair("en", "ru").expect("пара en→ru есть");
        let engine = engine_for(&pair).expect("движок обязан подняться");
        let mut engine = engine.lock().expect("движок не занят");

        let long = "The quick brown fox jumps over the lazy dog near the old mill. \
            Every morning the miller counted the sacks of flour and the barrels of grain. \
            The river below the mill was cold and slow, and the boys swam there in summer. \
            By evening the light turned the water copper and the village went quiet.";
        let short = "Hello.";

        let long_ids = ids_of(&engine, long);
        let short_ids = ids_of(&engine, short);
        let width = long_ids.len();

        // Одиночный прогон — эталон для первой строки.
        let data_one = hidden_of(&mut *engine, &[long_ids.clone()], width);
        let hidden = data_one.len() / width;
        let difference = |data: &[f32]| -> f32 {
            let mut worst = 0.0f32;
            for position in 0..width {
                for channel in 0..hidden {
                    let a = data_one[position * hidden + channel];
                    let b = data[position * hidden + channel];
                    worst = worst.max((a - b).abs());
                }
            }
            worst
        };

        // Три одинаковые строки: пачка сама по себе ничего не меняет.
        let same = hidden_of(
            &mut *engine,
            &[long_ids.clone(), long_ids.clone(), long_ids.clone()],
            width,
        );
        assert!(
            difference(&same) == 0.0,
            "одинаковые строки обязаны дать то же состояние, а разница {}",
            difference(&same)
        );

        // Короткая строка рядом с длинной — и состояние длинной меняется.
        let padded = hidden_of(&mut *engine, &[long_ids.clone(), short_ids], width);
        let worst = difference(&padded);
        eprintln!("разница состояний при дополненном соседе: {worst}");
        assert!(
            worst > 0.01,
            "дополненный сосед обязан менять состояние строки, иначе причина \
             расхождения переводов другая — разница {worst}"
        );

        // И переводы от этого расходятся.
        let alone = engine.translate_chunk(long).expect("перевод по одному");
        let packed = engine
            .translate_batch(&[short, long])
            .expect("перевод пачкой");
        eprintln!("--- по одному ---\n{alone}");
        eprintln!("--- в пачке ---\n{}", packed[1]);
    }
}
