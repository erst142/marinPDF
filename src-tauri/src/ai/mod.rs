//! Менеджер моделей: что установлено, что можно скачать и пойдёт ли оно здесь.
//!
//! Модуль обслуживает две способности сразу — перевод и распознавание — и обе
//! описывает одинаково. Причина не в экономии кода: до этого у перевода был
//! свой экран с моделями, у распознавания не было никакого, а ключи облачных
//! служб лежали в третьем месте. Человек, который ищет «чем переводить», и
//! человек, который ищет «чем распознавать», задают один и тот же вопрос, и
//! отвечать на него в трёх местах — верный способ развести показания.
//!
//! ## Устройство
//!
//! * [`hardware`] — профиль машины и приговор о совместимости.
//! * [`catalog`] — что мы умеем скачать и запустить сами.
//! * [`registry`] — состояние на диске: свои службы и свои файлы.
//! * [`download`] — качалка с Hugging Face.
//! * [`gguf`] — разбор заголовка чужого файла модели.
//! * [`secret`] — ключи облачных служб под DPAPI.
//! * [`local`] — прогрев и выгрузка модели на локальном сервере.
//! * [`storage`] — где лежат настройки и модели, смена папки моделей.
//! * [`onnx`] — общая обвязка над `ort`: сессия и сверка контракта модели.
//! * [`engine_cache`] — поднятые модели в памяти: держать, чтобы не поднимать
//!   заново, и отпускать, когда модель убрали.
//! * [`updates`] — не выложили ли на сервере новые веса своей модели.
//!
//! Про Tauri модуль не знает, как и `ops/*`: события загрузки шлёт
//! `commands.rs`.
//!
//! ## Приговор считает ядро, а не окно
//!
//! Цветная метка рядом с моделью приходит в интерфейс готовой. Правило
//! «сколько памяти нужно» в двух местах разъехалось бы на первой же правке —
//! ровно так однажды разошлись показания фильтра в сканере: лист был
//! чёрно-белым в ленте и цветным в собранном PDF.

pub mod catalog;
pub mod contract;
pub mod download;
pub mod engine_cache;
pub mod gguf;
pub mod hardware;
pub mod local;
pub mod onnx;
pub mod registry;
pub mod secret;
pub mod storage;
pub mod updates;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use catalog::{Capability, Runtime};
use hardware::{FitnessVerdict, MachineProfile, ModelNeeds};
use registry::EndpointDialect;

/// Каталог с моделями: выбранный человеком или `%APPDATA%\marinPDF\models`.
///
/// Единственное место, где это решается, — см. [`storage`].
pub fn models_dir() -> PathBuf {
    storage::models_dir()
}

// ---------------------------------------------------------------------------
// Настройки ИИ
// ---------------------------------------------------------------------------

/// Как приложение пользуется нейросетями.
///
/// Мастер-выключатель. «Никогда» означает одно: локальные модели не
/// запускаются вовсе — ни поиск границ нейросетью, ни PP-OCR, ни разметка
/// страницы, ни переводчики на весах.
///
/// Облачные службы и локальные серверы под него не попадают, и это не
/// случайность, а решение: выключатель касается того, что считает **это**
/// приложение на **этой** машине. Служба — отдельная программа, которую
/// человек сам запустил и сам настроил; облачная — тем более. Запрещать
/// перевод через DeepL, на который человек завёл ключ, потому что он
/// выключил локальные модели, — значит ломать то, что он не трогал.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AiUsage {
    /// Как получится: нейросети помогают там, где это уместно.
    #[default]
    Auto,
    /// Никогда: локальные модели не запускаются.
    Never,
}

/// Чем считать модели ONNX.
///
/// Видеокарта тут — не украшение, а отдельный путь исполнения: DirectML
/// раскладывает граф на узлы сам, и несовместимый узел уезжает считаться на
/// процессор. Поэтому «видеокарта» означает не «всё на видеокарте», а
/// «провайдер подключён, а что он потянет — решает он сам».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionProvider {
    /// Только процессор.
    Cpu,
    /// Видеокарта через DirectML; при любой неудаче — тихий откат.
    DirectMl,
    /// Решает ядро: крупные модели — на видеокарте, мелкие — на процессоре.
    #[default]
    Auto,
}

/// Настройки ИИ целиком: мастер-выключатель и место счёта.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AiSettings {
    /// Как приложение пользуется нейросетями.
    pub usage: AiUsage,
    /// Чем считать модели ONNX.
    pub execution_provider: ExecutionProvider,
}

/// Настройки ИИ, как их видит приложение.
pub fn settings() -> AiSettings {
    storage::ai_settings()
}

/// Записывает настройки ИИ и отдаёт то, что записалось.
pub fn set_settings(settings: AiSettings) -> AppResult<AiSettings> {
    storage::set_ai_settings(settings)
}

/// Разрешено ли запускать локальные нейросети.
///
/// Читается по требованию, но из памяти: переключатель меняют раз в полгода,
/// а читать его на каждый абзац перевода — значит зрядить диск сотни раз на
/// книгу. Файл — источник правды, память — его копия (см. [`storage`]).
pub fn enabled() -> bool {
    settings().usage != AiUsage::Never
}

/// Отказ «ИИ выключен» — теми же словами, что и любой другой отказ.
pub fn disabled() -> AppError {
    AppError::msg(
        "ИИ выключен в настройках («Перевод и ИИ» → «Использовать нейросети» → «Никогда»).",
    )
}

// ---------------------------------------------------------------------------
// Единый вид модели
// ---------------------------------------------------------------------------

/// Откуда модель взялась.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Origin {
    /// Из встроенного каталога.
    Catalog,
    /// Средствами самой системы — ставить нечего.
    System,
    /// Файл, на который указал пользователь.
    UserFile,
    /// Служба, которую подключил пользователь.
    UserEndpoint,
    /// Нашлась сама: на известном порту отвечает локальный сервер.
    Discovered,
}

/// В каком состоянии модель.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum InstallState {
    /// Не скачана.
    Absent,
    /// Файлы есть, но набор неполон — обрубок прерванной загрузки.
    Broken { reason: String },
    /// Готова к работе.
    Ready { path: String },
    /// Внешняя служба отвечает.
    Reachable,
    /// Внешняя служба не отвечает или её нечем вызвать.
    Unreachable { reason: String },
}

/// Одна строка в списке — неважно, встроенная модель, своя или облачная.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCard {
    pub id: String,
    pub title: String,
    pub note: String,
    pub capability: Capability,
    pub runtime: Runtime,
    pub origin: Origin,
    pub state: InstallState,
    /// Сколько занимает на диске (у скачанной) или займёт (у скачиваемой).
    pub size_bytes: u64,
    pub languages: Vec<String>,
    pub verdict: FitnessVerdict,
    /// Есть ли у службы сохранённый ключ. Сам ключ наружу не уходит никогда.
    pub has_key: bool,
    /// Можно ли убрать запись из списка.
    pub removable: bool,
    /// Лучший выбор в своей категории.
    pub is_recommended: bool,
    /// Почему скачать нельзя — обычно не хватает места на диске. Кнопка в окне
    /// по этому полю гаснет, но и само ядро скачивать откажется.
    pub install_blocked: Option<String>,
    /// Что известно про обновления. Пусто — источник не задан.
    pub update: Option<UpdateInfo>,
}

/// Состояние обновлений своей модели.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// Откуда берутся новые веса.
    pub source: String,
    /// На сервере лежит другое.
    pub available: bool,
    /// Чем кончилась последняя проверка — человеческим текстом.
    pub note: Option<String>,
    /// Когда проверяли, секунды эпохи. Пусто — ни разу.
    pub checked_at: Option<i64>,
}

/// Полный ответ окна менеджера: профиль машины и список моделей.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerView {
    pub machine: MachineProfile,
    pub models: Vec<ModelCard>,
    pub models_dir: String,
    /// Папка моделей — умолчание, а не выбранная человеком.
    pub models_dir_is_default: bool,
}

/// Накладные расходы ONNX-модели поверх размера файлов.
///
/// Веса читаются в память целиком, плюс буферы графа и таблица токенов. Треть
/// — оценка сверху по замерам на Opus-MT; завышать здесь правильнее, чем
/// занижать.
fn onnx_needs(bytes: u64) -> ModelNeeds {
    ModelNeeds {
        ram: bytes + bytes / 3,
        // На ускоритель наши ONNX-модели не просятся: они мелкие, и процессор
        // для них не уступка, а штатный режим.
        vram: 0,
    }
}

// ---------------------------------------------------------------------------
// Список
// ---------------------------------------------------------------------------

/// Собирает окно менеджера для одной способности.
pub fn view(capability: Capability) -> ManagerView {
    // Ключи встроенных переводчиков из прежних версий показываются обычными
    // службами — переносим их до того, как собрать список.
    registry::migrate_provider_keys();
    let machine = hardware::profile();
    let mut models = Vec::new();

    if capability == Capability::Ocr {
        models.push(system_ocr());
    }

    let stored = registry::load();

    for entry in catalog::entries(capability) {
        let paths = entry.paths();
        let installed = download::installed_size(&entry.dir, &paths);
        let complete = download::is_complete(&entry.dir, &paths);
        let size = if complete {
            installed
        } else {
            entry.download_bytes
        };

        let state = if complete {
            InstallState::Ready {
                path: entry.dir.to_string_lossy().to_string(),
            }
        } else if download::is_partial(&entry.dir, &paths) {
            InstallState::Broken {
                reason: "Загрузка не завершилась — нажмите «Скачать», недостающее \
                         докачается"
                    .into(),
            }
        } else {
            InstallState::Absent
        };

        let languages = entry.languages.clone();

        // Недостающее — это объём по каталогу минус уже лежащее, обрубки
        // включая: докачке нужно место только под остаток.
        let missing = entry.download_bytes.saturating_sub(installed);
        let install_blocked = if complete {
            None
        } else {
            download::ensure_room(missing, machine.models_free_space)
                .err()
                .map(|error| error.to_string())
        };
        let removable = complete || download::is_partial(&entry.dir, &paths);
        drop(paths);

        models.push(ModelCard {
            id: entry.id,
            title: entry.title.to_string(),
            note: entry.note.to_string(),
            capability: entry.capability,
            runtime: entry.runtime,
            origin: Origin::Catalog,
            state,
            size_bytes: size,
            languages,
            verdict: hardware::judge(onnx_needs(size), &machine),
            has_key: false,
            removable,
            is_recommended: entry.recommended,
            install_blocked,
            update: None,
        });
    }

    for model in stored.files.iter().filter(|m| m.capability == capability) {
        let exists = std::path::Path::new(&model.path).is_file();
        models.push(ModelCard {
            id: model.id.clone(),
            title: model.title.clone(),
            note: model.summary.caption(),
            capability,
            runtime: Runtime::OpenAiCompatible,
            origin: Origin::UserFile,
            state: if exists {
                // Файл описан и оценён, но исполнять GGUF мы не умеем — об
                // этом говорится прямо, а не намёком: иначе человек будет
                // ждать перевода от записи в списке.
                InstallState::Unreachable {
                    reason: "Файл разобран, но запускать GGUF marinPDF не умеет. \
                             Откройте его в Ollama или LM Studio и подключите \
                             службу во вкладке «Облачные API»."
                        .into(),
                }
            } else {
                InstallState::Broken {
                    reason: "Файл по сохранённому пути больше не лежит".into(),
                }
            },
            size_bytes: model.summary.file_bytes,
            languages: Vec::new(),
            verdict: if exists {
                hardware::judge(model.summary.needs(), &machine)
            } else {
                hardware::unavailable("Файла нет — оценить нечего")
            },
            has_key: false,
            removable: true,
            is_recommended: false,
            install_blocked: None,
            update: model.update_url.as_ref().map(|source| UpdateInfo {
                source: source.clone(),
                available: model.update_available,
                note: model.update_note.clone(),
                checked_at: model.checked_at,
            }),
        });
    }

    for endpoint in stored.endpoints.iter().filter(|e| e.capability == capability) {
        models.push(ModelCard {
            id: endpoint.id.clone(),
            title: endpoint.title.clone(),
            note: endpoint_note(endpoint),
            capability,
            runtime: if endpoint.dialect.is_chat() && local::is_loopback(&endpoint.base_url) {
                Runtime::OpenAiCompatible
            } else {
                Runtime::Cloud
            },
            origin: Origin::UserEndpoint,
            state: if endpoint.enabled {
                InstallState::Reachable
            } else {
                InstallState::Unreachable {
                    reason: "Служба выключена".into(),
                }
            },
            size_bytes: 0,
            languages: Vec::new(),
            // Память чужой машины нас не касается — считать там нечего.
            verdict: hardware::unavailable(if local::is_loopback(&endpoint.base_url) {
                "Считает локальный сервер — его память мы не видим"
            } else {
                "Считает облачная служба"
            }),
            has_key: endpoint.has_key(),
            removable: true,
            is_recommended: false,
            install_blocked: None,
            update: None,
        });
    }

    let dir = models_dir();
    ManagerView {
        machine,
        models,
        models_dir_is_default: dir == storage::config_dir().join("models"),
        models_dir: dir.to_string_lossy().to_string(),
    }
}

/// Системный распознаватель — единственная модель, которую не надо ставить.
fn system_ocr() -> ModelCard {
    let info = crate::ops::ocr::engine_info();
    let languages: Vec<String> = info.languages.iter().map(|l| l.tag.clone()).collect();

    ModelCard {
        id: "ocr/windows".into(),
        title: info.name.to_string(),
        note: if info.available {
            format!(
                "Уже в системе, ничего не весит. Языков установлено: {}",
                languages.len()
            )
        } else {
            info.hint.to_string()
        },
        capability: Capability::Ocr,
        runtime: Runtime::WindowsBuiltin,
        origin: Origin::System,
        state: if info.available {
            InstallState::Ready {
                path: "Компонент Windows".into(),
            }
        } else {
            InstallState::Absent
        },
        size_bytes: 0,
        languages,
        verdict: if info.available {
            // Системный движок считает в своём процессе и своей памятью;
            // мерить его нашей меркой нечем и незачем.
            hardware::FitnessVerdict {
                fitness: hardware::Fitness::Recommended,
                needs_ram: 0,
                needs_vram: 0,
                reason: "Встроен в Windows — ставить нечего".into(),
            }
        } else {
            hardware::unavailable("Компонент распознавания в системе не установлен")
        },
        has_key: false,
        removable: false,
        // Движков теперь два, и выбор делается в окне распознавания. Совет
        // остаётся за системным: «Авто» берёт его первым — он проверен на
        // живых сканах и ничего не весит, — а PP-OCR выручает там, где у
        // Windows нет языка.
        is_recommended: true,
        install_blocked: None,
        update: None,
    }
}

// ---------------------------------------------------------------------------
// Действия
// ---------------------------------------------------------------------------

/// Скачивает модель каталога.
pub fn install(id: &str, progress: impl FnMut(u64, u64)) -> AppResult<()> {
    let entry = catalog::find(id).ok_or_else(|| unknown(id))?;
    // Место проверяем и здесь, а не только гасим кнопку в окне: окно могло
    // показать приговор минуту назад, а диск с тех пор заполнился.
    let paths = entry.paths();
    let missing = entry
        .download_bytes
        .saturating_sub(download::installed_size(&entry.dir, &paths));
    download::ensure_room(missing, hardware::free_space(&entry.dir))?;
    std::fs::create_dir_all(&entry.dir)?;
    download::fetch(
        entry.base_url.as_deref(),
        &entry.repo,
        &entry.files_with_sizes(),
        &entry.dir,
        entry.download_bytes,
        progress,
    )?;
    verify(&entry)
}

/// Сверяет скачанное с контрольной суммой каталога.
///
/// Нужно там, где источник не подписывает файл сам. Загрузка считает успехом
/// всё, что пришло целиком по заявленной длине, — а прийти может страница
/// ошибки, перехват провайдера или чужой файл, если адрес однажды займёт
/// кто-то другой. Разбираться с этим при первом запуске модели поздно: там
/// сообщение будет про сломанный ONNX, а не про сорванную загрузку.
///
/// Несовпадение стирает файл. Оставить его значило бы обречь человека на
/// «Скачать» по кругу: докачка видит файл на месте и вежливо пропускает его.
///
/// Проверяется **каждый** файл, а не первый: у распознавателя это граф и
/// словарь, и словарь от другой модели дал бы не отказ, а правдоподобную
/// кашу из чужих букв. Там, где суммы нет, сверяется хотя бы размер — у
/// страницы ошибки он почти никогда не совпадает с размером весов.
fn verify(entry: &catalog::CatalogEntry) -> AppResult<()> {
    for file in &entry.files {
        let path = entry.dir.join(&file.path);
        let broken = if let Some(expected) = file.sha256.as_deref() {
            !sha256_of(&path)?.eq_ignore_ascii_case(expected)
        } else if file.bytes > 0 {
            std::fs::metadata(&path)?.len() != file.bytes
        } else {
            false
        };
        if broken {
            let _ = std::fs::remove_file(&path);
            return Err(AppError::msg(format!(
                "Файл «{}» модели «{}» скачался повреждённым и удалён. Попробуйте ещё раз.",
                file.path, entry.title
            )));
        }
    }
    Ok(())
}

fn sha256_of(path: &std::path::Path) -> AppResult<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Убирает модель: скачанную стирает, чужой файл забывает, службу удаляет.
pub fn forget(id: &str) -> AppResult<()> {
    if let Some(entry) = catalog::find(id) {
        if entry.dir.is_dir() {
            // Движок держит поднятые модели до конца сеанса — снимаем, иначе
            // удалённая пара продолжила бы переводить из памяти.
            if let Some((source, target)) = entry.pair {
                crate::nmt::remove(&source, &target)?;
                return Ok(());
            }
            // Та же причина у всех остальных движков: поднятая модель живёт
            // до конца сеанса, и без снятия удалённая продолжила бы работать
            // из памяти — человек нажал «Убрать» и не увидел бы никакой
            // разницы.
            unload(&entry);
            std::fs::remove_dir_all(&entry.dir)?;
        }
        return Ok(());
    }

    if id.starts_with("endpoint/") {
        registry::remove_endpoint(id)?;
        return Ok(());
    }
    if id.contains("/file/") {
        registry::remove_file(id)?;
        return Ok(());
    }
    Err(unknown(id))
}

/// Снимает модель с памяти движка, который её держит.
fn unload(entry: &catalog::CatalogEntry) {
    use contract::Contract;
    match entry.contract {
        Contract::CornerRegression(_) | Contract::DocumentMask(_) => {
            crate::scan::neural::unload(&entry.id)
        }
        Contract::PpocrDet(_) | Contract::PpocrRec(_) => crate::ppocr::unload(&entry.id),
        Contract::M2m100 | Contract::Nllb(_) => crate::nmt::unload_model(&entry.id),
        // Движок Firefox Translations держит веса отображением в память: без
        // снятия удалённая модель продолжала бы переводить из памяти.
        Contract::Firefox => crate::fxengine::unload_by_id(&entry.id),
        Contract::DocLayout => crate::ops::layout_ai::unload(),
        Contract::Dewarp(_) => crate::scan::ai_page::unload(&entry.id),
        // Ориентация: лист и строки держат свои сессии.
        Contract::PageOrientation(_) => crate::scan::orient_ai::unload(&entry.id),
        Contract::TextlineOrientation(_) => crate::ppocr::line_ori::unload(&entry.id),
        // Пары Opus-MT снимает `nmt::remove` выше, вместе с папкой.
        Contract::Marian => {}
    }
}

// ---------------------------------------------------------------------------
// Обновления своих моделей
// ---------------------------------------------------------------------------

/// Опрашивает источники обновлений всех своих файлов этой способности.
///
/// Запрос лёгкий — один `HEAD` на файл, — но всё-таки сетевой, и потому
/// делается по кнопке, а не при открытии окна: список моделей не должен
/// зависеть от того, доступен ли сейчас чей-то сервер.
pub fn check_updates(capability: Capability) -> AppResult<()> {
    for model in registry::load()
        .files
        .into_iter()
        .filter(|model| model.capability == capability)
    {
        let Some(url) = model.update_url.as_deref() else {
            continue;
        };
        let local = std::fs::metadata(&model.path).map(|meta| meta.len()).unwrap_or(0);

        // Недоступный источник — это заметка у модели, а не провал всей
        // проверки: у соседней модели сервер может быть жив.
        let (available, note) = match updates::probe(url) {
            Ok(remote) => match updates::compare(model.seen.as_ref(), local, &remote) {
                updates::Verdict::Fresh => (false, Some("Обновлений нет".to_string())),
                updates::Verdict::Available(reason) => (true, Some(reason)),
                updates::Verdict::Unknown(reason) => (false, Some(reason)),
            },
            Err(error) => (false, Some(error.to_string())),
        };
        registry::set_update_state(&model.id, available, note)?;
    }
    Ok(())
}

/// Забирает новые веса своей модели.
///
/// Файл сначала ложится рядом и разбирается как GGUF и только потом занимает
/// место старого: оборванная загрузка или страница ошибки вместо модели иначе
/// стёрли бы рабочий файл.
pub fn update_model(id: &str, progress: impl FnMut(u64, u64)) -> AppResult<()> {
    let model = registry::file(id).ok_or_else(|| unknown(id))?;
    let url = model.update_url.clone().ok_or_else(|| {
        AppError::msg("У этой модели не задан источник обновлений")
    })?;

    let path = std::path::PathBuf::from(&model.path);
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".new");
    let staging = path.with_file_name(name);

    let headers = download::fetch_url(&url, &staging, progress)?;
    let summary = match gguf::read(&staging) {
        Ok(summary) => summary,
        Err(error) => {
            let _ = std::fs::remove_file(&staging);
            return Err(AppError::msg(format!(
                "Скачанное не похоже на модель GGUF, прежний файл не тронут: {error}"
            )));
        }
    };
    std::fs::rename(&staging, &path)?;

    let signature = updates::RemoteSignature::from_headers(&headers).stored();
    registry::set_downloaded(id, signature, summary)?;
    Ok(())
}

/// Сохраняет ключ встроенного облачного переводчика.
///
/// Ключ приходит из окна один раз и обратно не отдаётся: наружу уходит только
/// признак «ключ задан». Раньше он лежал в `localStorage` интерфейса открытым
/// текстом — теперь у встроенных служб и у своих один порядок хранения.
pub fn save_provider_key(provider: &str, key: Option<&str>) -> AppResult<()> {
    let known = crate::ops::translate::status()
        .cloud_providers
        .iter()
        .any(|item| item.id == provider);
    if !known {
        return Err(AppError::msg(format!(
            "Службы «{provider}» среди встроенных переводчиков нет"
        )));
    }
    registry::set_provider_key(provider, key)?;
    Ok(())
}

fn unknown(id: &str) -> AppError {
    AppError::msg(format!("Модель «{id}» в списке не значится"))
}

// ---------------------------------------------------------------------------
// Локальные серверы
// ---------------------------------------------------------------------------

/// Известные локальные службы. Только петлевой адрес: стучаться за его
/// пределы — уже сканирование чужой сети, и делать это без спроса нельзя.
const PROBES: &[(&str, &str)] = &[
    ("Ollama", "http://127.0.0.1:11434/v1"),
    ("LM Studio", "http://127.0.0.1:1234/v1"),
    ("llama.cpp server", "http://127.0.0.1:8080/v1"),
];

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredServer {
    pub title: String,
    pub base_url: String,
    /// Имена моделей, которые служба готова считать.
    pub models: Vec<String>,
}

/// Ищет запущенные локальные серверы.
///
/// Таймаут нарочно крошечный: служба либо слушает порт на этой же машине и
/// отвечает мгновенно, либо её нет. Секунда ожидания на каждый из трёх адресов
/// превратила бы открытие окна в паузу.
pub fn probe_local_servers() -> Vec<DiscoveredServer> {
    let Ok(client) = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_millis(400))
        .build()
    else {
        return Vec::new();
    };

    PROBES
        .iter()
        .filter_map(|(title, base)| {
            let body: serde_json::Value = client
                .get(format!("{base}/models"))
                .send()
                .ok()?
                .json()
                .ok()?;
            let models = body
                .get("data")?
                .as_array()?
                .iter()
                .filter_map(|item| item.get("id")?.as_str().map(str::to_string))
                .collect::<Vec<_>>();
            Some(DiscoveredServer {
                title: (*title).to_string(),
                base_url: (*base).to_string(),
                models,
            })
        })
        .collect()
}

/// Ответ на кнопку «Проверить связь».
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointCheck {
    pub ok: bool,
    pub message: String,
}

pub fn test_endpoint(id: &str) -> EndpointCheck {
    let Some(endpoint) = registry::endpoint(id) else {
        return EndpointCheck {
            ok: false,
            message: "Служба в реестре не найдена".into(),
        };
    };
    let key = endpoint.key();
    probe(endpoint, key)
}

/// Проверка службы из окна подключения — до сохранения.
///
/// Человек проверяет то, что видит в окне: адрес, ключ, каталог, шаблон. Если
/// бы проверялась только сохранённая запись, каждую опечатку пришлось бы
/// сначала сохранить, а потом искать, почему не работает.
pub fn test_connection(input: &registry::EndpointInput) -> EndpointCheck {
    match registry::preview(input) {
        Ok((endpoint, key)) => probe(endpoint, key),
        Err(error) => EndpointCheck {
            ok: false,
            message: error.to_string(),
        },
    }
}

/// Настоящий запрос: перевод фразы.
///
/// Прежде проверка спрашивала `GET /models`, и это говорило только о том, что
/// сервер жив. У Яндекса, DeepL и Google такого вызова нет вовсе, и исправный
/// ключ выглядел бы сломанным, а у службы с моделью «жив» ещё не значит, что
/// модель с таким именем там есть.
fn probe(endpoint: registry::CustomEndpoint, key: Option<String>) -> EndpointCheck {
    match crate::ops::translate::probe(&crate::ops::translate::Service::new(endpoint, key)) {
        Ok(message) => EndpointCheck { ok: true, message },
        Err(error) => EndpointCheck {
            ok: false,
            message: error.to_string(),
        },
    }
}

/// Подпись службы в списке: адрес и модель — или то, что у неё вместо них.
fn endpoint_note(endpoint: &registry::CustomEndpoint) -> String {
    let address = if endpoint.base_url.is_empty() {
        "адрес по ключу".to_string()
    } else {
        endpoint.base_url.clone()
    };
    match endpoint.dialect {
        EndpointDialect::OpenAiChat => format!("{address} · {}", endpoint.model),
        EndpointDialect::LibreTranslate => format!("LibreTranslate · {address}"),
        EndpointDialect::DeepL => format!("DeepL · {address}"),
        EndpointDialect::Google => "Google Cloud Translation".to_string(),
        EndpointDialect::GoogleWeb => "Google · без ключа".to_string(),
        EndpointDialect::BingWeb => "Bing · без ключа".to_string(),
        EndpointDialect::YandexWeb => "Яндекс · без ключа".to_string(),
        EndpointDialect::MyMemory => "MyMemory · без ключа".to_string(),
        EndpointDialect::Yandex => match endpoint.folder_id.as_deref() {
            Some(folder) => format!("Yandex Cloud · каталог {folder}"),
            None => "Yandex Cloud".to_string(),
        },
        EndpointDialect::Http => format!("HTTP · {address}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_onnx_model_asks_for_no_accelerator() {
        // Ноль в `vram` — не забывчивость, а утверждение: эти модели считают
        // на процессоре по замыслу, и жёлтая метка «режим процессора» была бы
        // на них враньём.
        let needs = onnx_needs(120 * 1024 * 1024);
        assert_eq!(needs.vram, 0);
        assert!(needs.ram > 120 * 1024 * 1024);
    }

    #[test]
    fn the_translation_list_is_built() {
        let view = view(Capability::Translate);
        let stored = registry::load();
        assert_eq!(
            view.models.len(),
            catalog::entries(Capability::Translate).len()
                + stored
                    .endpoints
                    .iter()
                    .filter(|e| e.capability == Capability::Translate)
                    .count()
                + stored
                    .files
                    .iter()
                    .filter(|f| f.capability == Capability::Translate)
                    .count()
        );
        assert!(view.models.iter().all(|card| !card.id.is_empty()));
    }

    #[test]
    fn the_recognition_list_always_offers_the_system_engine() {
        let view = view(Capability::Ocr);
        let system = view
            .models
            .iter()
            .find(|card| card.runtime == Runtime::WindowsBuiltin);
        assert!(system.is_some(), "системный движок обязан быть в списке");
        assert!(!system.unwrap().removable, "системный движок не удаляется");
    }

    #[test]
    fn every_category_has_a_recommendation() {
        for capability in [
            Capability::Translate,
            Capability::Ocr,
            Capability::PageDetection,
        ] {
            let view = view(capability);
            assert!(
                view.models.iter().any(|card| card.is_recommended),
                "в категории {capability:?} нечего рекомендовать"
            );
            // И рекомендации не смешиваются: в списке одной категории нет
            // карточек другой.
            assert!(view.models.iter().all(|card| card.capability == capability));
        }
    }

    #[test]
    fn a_file_without_a_source_is_never_updated() {
        let error = update_model("translate/file/нет-такого", |_, _| {})
            .unwrap_err()
            .to_string();
        assert!(error.contains("не значится"), "{error}");
    }

    #[test]
    fn a_key_for_an_unknown_service_is_refused() {
        // Идентификатор приходит из окна, и записывать по нему что попало в
        // реестр нельзя: в списке встроенных служб «ollama» нет.
        let error = save_provider_key("ollama", Some("sk-1"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("среди встроенных"), "{error}");
    }

    #[test]
    fn an_unknown_identifier_is_refused_rather_than_ignored() {
        let error = forget("ничего-такого").unwrap_err().to_string();
        assert!(error.contains("не значится"), "{error}");
    }
}
