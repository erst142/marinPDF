//! Слой команд Tauri — единственное место, где ядро встречается с интерфейсом.
//!
//! Здесь намеренно нет никакой логики работы с PDF: команды только разбирают
//! параметры, вызывают функции из `ops` и возвращают результат. Благодаря этому
//! всё ядро остаётся обычной библиотекой на Rust, которую можно тестировать и
//! переиспользовать (например, в пакетном движке) без запуска приложения.
//!
//! ## Почему всё через `spawn_blocking`
//!
//! Сжатие сотни страниц или распознавание текста занимают секунды и минуты.
//! Выполнись они в потоке, который обслуживает вызовы из интерфейса, — окно
//! перестало бы перерисовываться, и Windows пометила бы приложение как «не
//! отвечает». Поэтому каждая тяжёлая команда уходит в пул фоновых потоков, а
//! интерфейс продолжает жить своей жизнью.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::error::{AppError, AppResult};
use crate::ops::{
    annotate, bates, batch, blank, convert_from, convert_to, crossref, diff, edit, explorer, forecast,
    forms, glossary, info,
    notify, ocr, office, optimize, organize, privacy, progress, search, secure, shell_job, shellext, tables,
    terms, translate, OpOutcome, SourceRef,
};
use crate::{ai, editor, nmt, opening, p2p, pageproto, pdfium_engine, picker, print, scan, share, update, util, wintheme};

// ---------------------------------------------------------------------------
// Общее состояние
// ---------------------------------------------------------------------------

/// Реестр запущенных заданий: нужен, чтобы их можно было остановить и ответить
/// на вопрос по ходу дела.
#[derive(Default)]
pub struct JobRegistry {
    flags: Mutex<HashMap<String, Arc<AtomicBool>>>,
    /// Каналы ответов на вопросы заданий, которые ждут решения.
    answers: Mutex<HashMap<String, std::sync::mpsc::Sender<batch::BatchAnswer>>>,
}

impl JobRegistry {
    fn register(&self, id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut map) = self.flags.lock() {
            map.insert(id.to_string(), flag.clone());
        }
        flag
    }

    /// Запоминает канал, по которому задание получит ответ на свой вопрос.
    fn watch(&self, id: &str, sender: std::sync::mpsc::Sender<batch::BatchAnswer>) {
        if let Ok(mut map) = self.answers.lock() {
            map.insert(id.to_string(), sender);
        }
    }

    /// Передаёт ответ заданию, которое ждёт решения по проблемному документу.
    fn answer(&self, id: &str, answer: batch::BatchAnswer) -> bool {
        match self.answers.lock() {
            Ok(map) => match map.get(id) {
                Some(sender) => sender.send(answer).is_ok(),
                None => false,
            },
            Err(_) => false,
        }
    }

    fn cancel(&self, id: &str) -> bool {
        match self.flags.lock() {
            Ok(map) => match map.get(id) {
                Some(flag) => {
                    flag.store(true, Ordering::Relaxed);
                    true
                }
                None => false,
            },
            Err(_) => false,
        }
    }

    fn release(&self, id: &str) {
        if let Ok(mut map) = self.flags.lock() {
            map.remove(id);
        }
        if let Ok(mut map) = self.answers.lock() {
            map.remove(id);
        }
    }
}

/// Выполняет тяжёлую работу в фоновом потоке.
async fn blocking<T, F>(task: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    // Паника внутри операции ловится здесь и превращается в обычную ошибку.
    //
    // Без этого одна чужая библиотека уводила за собой всё приложение: в
    // `tokenizers` стоит `.expect("Precompiled")`, и на модели Opus-MT с
    // пустой картой символов «Перевести» валило поток вместе с окном. Ядро
    // мы правим у себя, но `expect` в зависимостях будет всегда — а терять
    // из-за него открытые документы пользователь не должен.
    let guarded = move || match std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)) {
        Ok(result) => result,
        Err(payload) => {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "подробностей нет".to_string());
            Err(AppError::msg(format!(
                "Внутренний сбой операции: {detail}. Остальные документы не пострадали."
            )))
        }
    };

    tauri::async_runtime::spawn_blocking(guarded)
        .await
        .map_err(|e| AppError::msg(format!("Задача прервана: {e}")))?
}

// ---------------------------------------------------------------------------
// Ход работы
// ---------------------------------------------------------------------------

/// Событие хода работы: одно на все операции над страницами.
///
/// Отдельные события у каждой операции плодили бы каналы, которые никто не
/// перечисляет: различать их приходится по имени операции в полезной нагрузке.
const OP_PROGRESS: &str = "op://progress";

/// Общая обвязка долгой операции: отмена по номеру задания и ход работы
/// событием `op://progress`.
///
/// Устроена как `ocr_job`: задание регистрируется под номером, который прислал
/// интерфейс, по нему окно отличает свои события от чужих и просит остановиться
/// командой `op_cancel`. Флаг отмены уходит в операцию обычным наблюдателем —
/// ядро про Tauri не знает.
///
/// Приёмник хода ставится внутри фонового потока — там же, где живёт операция.
/// Приёмник живёт в потоке, и посторонний поток (пакетная обработка раскидывает
/// файлы по rayon) его не видит вовсе: там свой ход работы, по файлам и шагам.
///
/// `op` — имя операции, `unit` — чем меряется ход («страниц», «изображений»).
/// Интерфейс знает те же имена и по ним узнаёт, чей это ход.
async fn op_job<T, F>(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    job_id: Option<String>,
    op: &str,
    unit: &str,
    task: F,
) -> AppResult<T>
where
    T: Send + 'static,
    F: for<'a, 'b> FnOnce(&'a crate::ops::cancel::Watch<'b>) -> AppResult<T> + Send + 'static,
{
    let id = job_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let cancel = registry.register(&id);
    let emitter = app.clone();
    let op = op.to_string();
    let unit = unit.to_string();
    let id_for_task = id.clone();
    let result = blocking(move || {
        let scope = progress::Scope::new(Rc::new(move |step: progress::Step| {
            // Событие не дошло — операция всё равно продолжается: шкала
            // врёт, но работа не врёт.
            let _ = emitter.emit(
                OP_PROGRESS,
                progress::OpProgress::new(&op, &unit, step).with_job(&id_for_task),
            );
        }));
        let watch = crate::ops::cancel::Watch::new(&cancel);
        let result = task(&watch);
        // Приёмник снимается здесь, а не по `Drop` при выходе: так он не
        // переживёт операцию и не начнёт считать чужую работу.
        drop(scope);
        result
    })
    .await;
    registry.release(&id);
    result
}

fn path_of(value: &str) -> PathBuf {
    PathBuf::from(value)
}

fn optional_path(value: &Option<String>) -> Option<PathBuf> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Итоговый путь: явный, если задан, иначе выведенный из имени исходника.
fn output_for(explicit: &Option<String>, source: &Path, suffix: &str, ext: &str) -> AppResult<PathBuf> {
    util::resolve_output(explicit.clone(), source, suffix, ext)
}

// ---------------------------------------------------------------------------
// Сведения о приложении и окружении
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppEnvironment {
    pub version: String,
    pub pdfium: String,
    pub pdfium_ready: bool,
    pub external_tools: Vec<convert_to::ExternalTool>,
    pub office_engines: Vec<office::OfficeEngineInfo>,
    pub ocr: ocr::OcrEngineInfo,
    pub cpu_threads: usize,
    /// Имя учётной записи Windows — подпись под примечаниями рецензента,
    /// пока человек не задал свою.
    pub user_name: Option<String>,
}

/// Главное окно показано: закрыть загрузочное и открыть основное развёрнутым.
///
/// Зовёт интерфейс, когда он уже нарисован. До этого момента главное окно
/// скрыто, а человек видит загрузочное — так не бывает белой вспышки.
#[tauri::command]
pub async fn app_ready(app: AppHandle) -> AppResult<()> {
    if let Some(splash) = app.get_webview_window("splash") {
        let _ = splash.close();
    }
    if let Some(window) = app.get_webview_window("main") {
        // Разворачиваем до показа: иначе окно мелькнёт в своём размере и тут
        // же распахнётся.
        let _ = window.maximize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    Ok(())
}

#[tauri::command]
pub async fn app_environment() -> AppResult<AppEnvironment> {
    blocking(|| {
        // Опрос окружения ходит в реестр и запускает `reg.exe` полтора десятка
        // раз, поэтому живёт в фоновом потоке, а не в потоке интерфейса.
        let pdfium = pdfium_engine::version_info();
        let pdfium_ready = pdfium_engine::is_available();
        let external_tools = convert_to::external_tools();
        let office_engines = office::engines();
        let ocr = ocr::engine_info();
        Ok(AppEnvironment {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pdfium,
            pdfium_ready,
            external_tools,
            office_engines,
            ocr,
            cpu_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
            user_name: std::env::var("USERNAME").ok().filter(|name| !name.trim().is_empty()),
        })
    })
    .await
}

/// Оформление Windows: тема и цвет акцента.
///
/// Интерфейс спрашивает это, когда человек выбрал «как в Windows». Ответ
/// приходит один раз за настройку, а не на каждое перерисовывание: реестр
/// читать на каждый кадр незачем.
#[tauri::command]
pub async fn system_theme() -> AppResult<wintheme::SystemTheme> {
    blocking(|| Ok(wintheme::system_theme())).await
}

// ---------------------------------------------------------------------------
// Чтение документа
// ---------------------------------------------------------------------------

/// Сохраняет копию документа по указанному пути.
///
/// «Сохранить как» — единственная форма сохранения, которая здесь уместна:
/// операции над документом всегда создают новый файл и оригинал не трогают,
/// поэтому «сохранить поверх» нечего. Зато скопировать нужно часто — например,
/// когда открытый DjVu превратился в PDF во временном каталоге.
///
/// Копия идёт через временный файл: если что-то пойдёт не так на середине, у
/// человека останется прежний файл, а не обрезанный.
#[tauri::command]
pub async fn copy_document(source: String, target: String) -> AppResult<String> {
    blocking(move || {
        let from = path_of(&source);
        let to = path_of(&target);
        if !from.is_file() {
            return Err(AppError::msg(format!("Файл не найден: {source}")));
        }
        if from == to {
            return Ok(util::path_str(&to));
        }
        if let Some(parent) = to.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent)?;
            }
        }
        util::copy_atomic(&from, &to)?;
        Ok(util::path_str(&to))
    })
    .await
}

/// Список принтеров, установленных в системе.
#[tauri::command]
pub async fn list_printers() -> AppResult<Vec<print::PrinterInfo>> {
    blocking(print::list_printers).await
}

/// Какой лист выбран у принтера — предпросмотру нужны пропорции бумаги.
#[tauri::command]
pub async fn printer_paper(printer: String) -> AppResult<print::PaperInfo> {
    blocking(move || print::paper_of(&printer)).await
}

/// Полный перечень того, что умеет принтер: форматы, лотки, носители,
/// разрешения и признаки двусторонней печати, разбора пачки и цвета.
#[tauri::command]
pub async fn printer_capabilities(printer: String) -> AppResult<print::PrinterCapabilities> {
    blocking(move || print::capabilities_of(&printer)).await
}

/// Печатает документ на выбранном принтере с заданными настройками.
#[tauri::command]
pub async fn print_document(
    source: SourceRef,
    options: Option<print::PrintOptions>,
) -> AppResult<print::PrintReport> {
    blocking(move || print::print(&source, &options.unwrap_or_default())).await
}

/// Прогревает принтер: поднимает соединение с аппаратом заранее.
///
/// Открытие принтера на сети занимает секунды, и без прогрева человек
/// ждёт их, нажав «Печать». Здесь соединение поднимается заранее — в
/// фоне, пока он ещё смотрит на документ.
///
/// Команда возвращается сразу: сам прогрев идёт в отдельном потоке.
/// Ошибки не сообщаются: прогреть — значит ускорить, а не напечатать.
#[tauri::command]
pub fn warm_up_printer(printer: String) {
    print::warm_up(&printer);
}

/// Прогрет ли принтер: поднято ли с ним соединение.
///
/// `true` — печать начнётся сразу. `false` — соединение ещё поднимается
/// (или принтер недоступен).
#[tauri::command]
pub fn printer_warm(printer: String) -> bool {
    print::is_warm(&printer)
}

/// Окно свойств принтера — собственное окно драйвера, поверх нашего.
///
/// Главный поток: окно модально к главному окну, а владелец и модальный
/// цикл должны жить в одном потоке. Пока окно открыто, главный поток крутит
/// его цикл сообщений; события приложения `tao` за это время копит.
#[tauri::command]
pub async fn printer_properties(
    app: AppHandle,
    window: tauri::Window,
    printer: String,
    options: Option<print::PrintOptions>,
) -> AppResult<Option<print::PrinterSetup>> {
    let owner = window_handle(&window);
    let options = options.unwrap_or_default();
    on_main_thread(&app, move || print::printer_properties(&printer, owner, &options)).await
}

/// Стандартный диалог печати Windows; печатает выбранное наш же путь.
///
/// Раньше здесь документ отдавался глаголу `print` у файла, и когда для PDF
/// назначен сам marinPDF, печатать было некому. `None` — печатать не стали.
#[tauri::command]
pub async fn print_with_system_dialog(
    app: AppHandle,
    window: tauri::Window,
    source: SourceRef,
    page_count: u32,
) -> AppResult<Option<print::PrintReport>> {
    let owner = window_handle(&window);
    // `PrintDlgExW` требует COM в однопоточной квартире — это главный поток.
    let Some(options) = on_main_thread(&app, move || print::system_dialog(owner, page_count)).await?
    else {
        return Ok(None);
    };
    // Сама печать — не в главном потоке: она идёт секунды, а окно должно жить.
    blocking(move || print::print(&source, &options)).await.map(Some)
}

/// Выполняет операцию в главном потоке и ждёт ответа, не занимая поток
/// асинхронного исполнителя.
async fn on_main_thread<T, F>(app: &AppHandle, task: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> AppResult<T> + Send + 'static,
{
    let (sender, receiver) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
            .unwrap_or_else(|_| Err(AppError::msg("Операция в главном потоке упала")));
        let _ = sender.send(outcome);
    })
    .map_err(|e| AppError::msg(format!("Главный поток приложения недоступен: {e}")))?;
    blocking(move || {
        receiver
            .recv()
            .map_err(|_| AppError::msg("Главный поток не ответил"))?
    })
    .await
}

/// Отдаёт документ наружу: системное окно обмена, а если его нет — почта.
///
/// Два пути идут в разных потоках, и это не придирка к стилю.
/// `ShowShareUIForWindow` показывает панель над окном и шлёт запрос данных в
/// очередь сообщений **того потока, который её открыл**, — значит, только
/// главный. А `MAPISendMailW` с флагом диалога не возвращается, пока
/// пользователь не закроет письмо; в главном потоке это было бы наглухо
/// зависшее окно, поэтому почта уходит в фоновый поток.
///
/// Отправляется тот файл, что открыт **сейчас**: после правки «на месте» это
/// временная копия со всеми изменениями, и получатель увидит документ таким
/// же, каким его видит пользователь на экране.
#[tauri::command]
pub async fn share_document(
    app: AppHandle,
    window: tauri::Window,
    path: String,
    title: Option<String>,
) -> AppResult<share::ShareOutcome> {
    let handle = window_handle(&window);
    let file = path_of(&path);
    let subject = title
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| {
            file.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "Документ".to_string())
        });

    let (sender, receiver) = std::sync::mpsc::channel();
    let (main_file, main_subject) = (file.clone(), subject.clone());
    app.run_on_main_thread(move || {
        let _ = sender.send(share::system_share(&main_file, handle, &main_subject));
    })
    .map_err(|e| AppError::msg(format!("Главный поток приложения недоступен: {e}")))?;

    // Ждём недолго: панель открывается мгновенно, всё время ожидания — это
    // очередь событий главного потока.
    let system_error = match receiver.recv() {
        Ok(Ok(())) => {
            return Ok(share::ShareOutcome {
                method: share::ShareMethod::System,
                note: None,
            })
        }
        Ok(Err(error)) => error.to_string(),
        Err(_) => "главный поток не ответил".to_string(),
    };

    blocking(move || {
        share::mail_share(&file, handle, &subject)
            .map(|()| share::ShareOutcome {
                method: share::ShareMethod::Mail,
                note: Some(format!(
                    "Системное окно обмена недоступно ({system_error}), \
                     поэтому открыт почтовый клиент."
                )),
            })
            .map_err(|mail_error| {
                AppError::msg(format!(
                    "Поделиться документом не удалось. Системное окно обмена: {system_error}. \
                     Почта: {mail_error}"
                ))
            })
    })
    .await
}

#[tauri::command]
pub async fn document_info(source: SourceRef) -> AppResult<info::DocumentInfo> {
    blocking(move || info::document_info(&source.as_path(), source.password())).await
}

/// Признак текстового слоя по страницам.
///
/// Ленивый: объектная модель документа поднимается здесь, уже после того как
/// вкладка открыта и страницы нарисованы.
#[tauri::command]
pub async fn document_text_layer(source: SourceRef) -> AppResult<info::TextLayerReport> {
    blocking(move || info::document_text_layer(&source.as_path(), source.password())).await
}

/// Выдаёт протоколу `pdfpage://` пропуск к документу.
///
/// Всё, что рисуется на экране — лист в просмотрщике, эскиз в панели слева,
/// снимок области, — приходит теперь картинкой по адресу, а не base64-строкой
/// через IPC. В адресе стоит этот пропуск: он не выдаёт ни пути к файлу, ни
/// тем более пароля, и меняется при каждой выдаче, так что после правки «на
/// месте» браузеру неоткуда взять картинку прежнего состояния.
///
/// `owner` — вкладка интерфейса. Новый пропуск для той же вкладки гасит её
/// прежний: держать список выданных пропусков интерфейсу не нужно.
#[tauri::command]
pub fn grant_page_access(
    sources: State<'_, pageproto::Sources>,
    owner: String,
    source: SourceRef,
) -> String {
    sources.grant(&owner, source.as_path(), source.password.clone())
}

/// Меняет файл под уже выданным пропуском, сохраняя сам пропуск.
///
/// `pages` — страницы, которых коснулась правка: только их кэш и сбрасывается.
/// Пусто — правка могла тронуть любую страницу, и кэш сбрасывается весь.
/// `None` в ответе — пропуска у вкладки нет: интерфейс выдаст новый.
#[tauri::command]
pub fn repoint_page_access(
    sources: State<'_, pageproto::Sources>,
    owner: String,
    source: SourceRef,
    pages: Option<Vec<u32>>,
) -> Option<String> {
    sources.repoint(&owner, source.as_path(), source.password.clone(), pages)
}

/// Размер системного курсора Windows в точках — для своих курсоров.
#[tauri::command]
pub fn system_cursor_size() -> u32 {
    wintheme::system_cursor_size()
}

/// Забирает пропуск — вкладку закрыли.
#[tauri::command]
pub fn revoke_page_access(sources: State<'_, pageproto::Sources>, owner: String) {
    sources.revoke(&owner);
}

/// Какие страницы сейчас на экране.
///
/// Ядро рисует страницы по очереди, и очередь берёт задания по порядку
/// запросов браузера, а браузер просит картинки в порядке документа. На книге
/// это значило, что первым отрисовывался последний лист, а тот, что человек
/// видит, — последним: картинки доезжали снизу вверх, и лента дёргалась.
///
/// Интерфейс знает, что именно видно, — он и не рисует остальные листы. Он и
/// говорит об этом ядру, и очередь сначала разбирает видимые страницы.
#[tauri::command]
pub fn set_page_viewport(token: String, from: u32, to: u32) {
    pageproto::set_viewport(&token, from, to);
}

#[tauri::command]
pub async fn extract_text(source: SourceRef, pages: Option<Vec<u32>>) -> AppResult<String> {
    blocking(move || info::extract_text(&source.as_path(), source.password(), pages.as_deref())).await
}

/// Ищет по тексту документа и отдаёт найденные места.
///
/// Поиск идёт на потоке отрисовки: там документ уже открыт. Своим открытием
/// поиск ждал бы **замок движка** до тех пор, пока просмотрщик не отпустит
/// свой, — а просмотрщик держит документ открытым, пока в очередь приходят
/// картинки. Отсюда и была медлительность прежнего поиска.
///
/// `join` — номер поиска, который интерфейс продолжает. С ним поиск не
/// начинается заново, а продолжается с того места, где остановился: так
/// находки приходят по мере просмотра документа, и человек видит первые
/// совпадения сразу, а не после конца книги.
#[tauri::command]
pub async fn search_document(
    app: AppHandle,
    token: String,
    query: String,
    join: Option<u64>,
) -> AppResult<search::SearchResult> {
    blocking(move || pageproto::search(&app, &token, &query, join).map_err(AppError::msg)).await
}

#[tauri::command]
pub async fn document_outline(source: SourceRef) -> AppResult<Vec<info::OutlineNode>> {
    blocking(move || info::outline(&source.as_path(), source.password())).await
}

#[tauri::command]
pub async fn form_fields(source: SourceRef) -> AppResult<Vec<info::FormFieldInfo>> {
    blocking(move || info::form_fields(&source.as_path(), source.password())).await
}

/// Поля интерактивной формы с рамками, видом и параметрами — для заполнения
/// поверх страницы.
#[tauri::command]
pub async fn get_form_fields(source: SourceRef) -> AppResult<Vec<forms::FormFieldDto>> {
    blocking(move || forms::fields(&source)).await
}

/// Записывает значения полей и строит их внешний вид.
#[tauri::command]
pub async fn save_form_fields(
    source: SourceRef,
    values: Vec<forms::FormValue>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "заполнено", "pdf")?;
        forms::save(&source, &values, &target)
    })
    .await
}

/// Цели документа: заголовки таблиц, рисунков и приложений.
///
/// По ним просмотрщик показывает превью цели, не уводя читателя со страницы.
#[tauri::command]
pub async fn crossref_headings(source: SourceRef) -> AppResult<Vec<crossref::HeadingBox>> {
    blocking(move || {
        let headings = crossref::document_headings(&source.as_path(), source.password())?;
        Ok(headings.as_ref().clone())
    })
    .await
}

/// Глоссарий документа: сокращения и их расшифровки.
///
/// Расшифровки ищутся в самом тексте статьи, поэтому подсказка получается
/// из того же файла, который читают.
#[tauri::command]
pub async fn glossary(source: SourceRef) -> AppResult<Vec<glossary::GlossaryEntry>> {
    blocking(move || {
        let entries = glossary::document_glossary(&source.as_path(), source.password())?;
        Ok(entries.as_ref().clone())
    })
    .await
}

/// Обновить справочник сокращений Минздрава.
///
/// Справочник один раз скачивается и лежит в кэше; кнопка нужна, чтобы
/// обновить его после обновления на сайте. Возвращает число записей.
#[tauri::command]
pub async fn refresh_terms() -> AppResult<u32> {
    blocking(move || {
        let entries = terms::download()?;
        terms::store_cached(&entries)?;
        terms::invalidate();
        Ok(entries.len() as u32)
    })
    .await
}

// ---------------------------------------------------------------------------
// Организация
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn merge_documents(
    sources: Vec<SourceRef>,
    options: Option<organize::MergeOptions>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let first = sources
            .first()
            .ok_or_else(|| AppError::msg("Не выбрано ни одного файла"))?
            .as_path();
        let target = output_for(&output, &first, "объединено", "pdf")?;
        organize::merge(&sources, &target, &options.unwrap_or_default())
    })
    .await
}

#[tauri::command]
pub async fn split_document(
    source: SourceRef,
    mode: organize::SplitMode,
    output_dir: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || organize::split(&source, &mode, optional_path(&output_dir).as_deref())).await
}

#[tauri::command]
pub async fn extract_pages(
    source: SourceRef,
    pages: String,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "страницы", "pdf")?;
        organize::extract_pages(&source, &pages, &target)
    })
    .await
}

#[tauri::command]
pub async fn delete_pages(
    source: SourceRef,
    pages: String,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "без-страниц", "pdf")?;
        organize::delete_pages(&source, &pages, &target)
    })
    .await
}

/// Создаёт новый документ из пустых листов.
///
/// Файл ложится во временный каталог, а не рядом с чем-либо на диске: у нового
/// документа ещё нет своего места, и спрашивать имя до того, как пользователь
/// хоть что-то в нём сделал, — лишний шаг. Имя спросит «Сохранить».
#[tauri::command]
pub async fn new_document(options: Option<organize::BlankOptions>) -> AppResult<String> {
    blocking(move || {
        let dir = util::scratch_dir("new")?;
        let target = util::unique_path(&dir, "Новый документ", "pdf");
        organize::create_blank(&options.unwrap_or_default(), &target)?;
        Ok(util::path_str(&target))
    })
    .await
}

#[tauri::command]
pub async fn organize_pages(
    source: SourceRef,
    plan: Vec<organize::PagePlacement>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "перестроено", "pdf")?;
        organize::organize(&source, &plan, &target)
    })
    .await
}

/// Вставляет страницы другого PDF на место в документе.
///
/// `after` — номер страницы, за которой встанет блок; ноль — в самое начало.
/// Документ-получатель сохраняет закладки, поля форм и метаданные: от второго
/// файла берутся только страницы.
#[tauri::command]
pub async fn insert_pages(
    source: SourceRef,
    other: SourceRef,
    after: u32,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "вставлено", "pdf")?;
        organize::insert_pages(&source, &other, after, &target)
    })
    .await
}

#[tauri::command]
pub async fn rotate_pages(
    source: SourceRef,
    pages: Option<String>,
    angle: i64,
    mode: Option<organize::RotateMode>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "повёрнуто", "pdf")?;
        organize::rotate(
            &source,
            pages.as_deref().unwrap_or(""),
            angle,
            mode.unwrap_or_default(),
            &target,
        )
    })
    .await
}

/// Пустые страницы документа — номера и измерения, по которым их нашли.
#[tauri::command]
pub async fn detect_blank_pages(source: SourceRef) -> AppResult<Vec<blank::BlankPageInfo>> {
    blocking(move || blank::detect(&source)).await
}

/// Удаляет выбранные пустые страницы.
#[tauri::command]
pub async fn remove_blank_pages(
    source: SourceRef,
    pages: Vec<u32>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "без_пустых", "pdf")?;
        blank::remove(&source, &pages, &target)
    })
    .await
}

// ---------------------------------------------------------------------------
// Оптимизация
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn compress_document(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<optimize::CompressOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<optimize::CompressReport> {
    // Ход работы — событием `op://progress`: сжатие сотни сканов идёт
    // минутами, и без шкалы окно выглядит зависшим.
    op_job(app, registry, job_id, "compress", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "сжато", "pdf")?;
        optimize::compress_watched(&source, &options.unwrap_or_default(), &target, watch)
    })
    .await
}

/// Прогноз размера файла после сжатия: сколько примерно будет весить
/// результат при выбранных параметрах.
///
/// Считает ядро, а не интерфейс: клиент не знает ни числа пикселей картинок,
/// ни их разрешения на странице, а без этого прогноз был бы догадкой.
#[tauri::command]
pub async fn estimate_compressed_size(
    source: SourceRef,
    options: Option<optimize::CompressOptions>,
) -> AppResult<forecast::SizeForecast> {
    blocking(move || {
        forecast::estimate_size(&source, &options.unwrap_or_default())
    })
    .await
}

/// Сжатие до заданного размера: «влезть в 1 МБ».
#[tauri::command]
pub async fn compress_to_target_size(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: optimize::TargetCompressOptions,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<optimize::TargetCompressReport> {
    op_job(app, registry, job_id, "compress", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "сжато", "pdf")?;
        optimize::compress_to_target_size_watched(&source, &options, &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn repair_document(
    source: SourceRef,
    output: Option<String>,
) -> AppResult<optimize::RepairReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "восстановлено", "pdf")?;
        optimize::repair(&source, &target)
    })
    .await
}

// ---------------------------------------------------------------------------
// Редактирование
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn add_watermark(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: edit::WatermarkOptions,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<OpOutcome> {
    op_job(app, registry, job_id, "watermark", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "знак", "pdf")?;
        edit::watermark_watched(&source, &options, &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn add_page_numbers(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<edit::PageNumberOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<OpOutcome> {
    op_job(app, registry, job_id, "page-numbers", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "нумерация", "pdf")?;
        edit::add_page_numbers_watched(&source, &options.unwrap_or_default(), &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn crop_document(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: edit::CropOptions,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<OpOutcome> {
    op_job(app, registry, job_id, "crop", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "обрезано", "pdf")?;
        edit::crop_watched(&source, &options, &target, watch)
    })
    .await
}

/// Ищет рамку содержимого на страницах — для автоматической обрезки полей.
///
/// Отдельной командой, а не флагом внутри `crop_document`: рамку сначала
/// показывают пользователю поверх страницы, и только потом, по его кнопке,
/// применяют. Обрезка вслепую — не то, что можно доверить кнопке.
#[tauri::command]
pub async fn detect_content_box(
    source: SourceRef,
    pages: Option<String>,
    options: Option<edit::AutoCropOptions>,
) -> AppResult<Vec<edit::ContentBox>> {
    blocking(move || {
        edit::detect_content(&source, pages.as_deref(), &options.unwrap_or_default())
    })
    .await
}

#[tauri::command]
pub async fn apply_stamps(
    source: SourceRef,
    stamps: edit::StampSet,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "правки", "pdf")?;
        edit::apply_stamps(&source, &stamps, &target)
    })
    .await
}

#[tauri::command]
pub async fn apply_bates(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    sources: Vec<SourceRef>,
    options: Option<bates::BatesOptions>,
    job_id: Option<String>,
) -> AppResult<bates::BatesReport> {
    op_job(app, registry, job_id, "bates", "страниц", move |watch| {
        bates::apply_watched(&sources, &options.unwrap_or_default(), watch)
    })
    .await
}

// ---------------------------------------------------------------------------
// Защита
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn protect_document(
    source: SourceRef,
    options: secure::ProtectOptions,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "защищено", "pdf")?;
        secure::protect(&source, &options, &target)
    })
    .await
}

#[tauri::command]
pub async fn unlock_document(
    source: SourceRef,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "без-защиты", "pdf")?;
        secure::unlock(&source, &target)
    })
    .await
}

/// Снимает ограничения владельца (печать, копирование, правка), оставляя
/// документ открытым для всех. Пароль владельца при этом не нужен — см.
/// пояснение в `secure::remove_restrictions`.
#[tauri::command]
pub async fn remove_restrictions(
    source: SourceRef,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "без-ограничений", "pdf")?;
        secure::remove_restrictions(&source, &target)
    })
    .await
}

#[tauri::command]
pub async fn inspect_protection(source: SourceRef) -> AppResult<secure::ProtectionInfo> {
    blocking(move || secure::inspect(&source.as_path(), source.password())).await
}

// ---------------------------------------------------------------------------
// Приватность
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn pii_presets() -> Vec<privacy::PresetInfo> {
    privacy::available_presets()
}

#[tauri::command]
pub async fn scan_sensitive(
    source: SourceRef,
    options: privacy::RedactOptions,
) -> AppResult<privacy::RedactScan> {
    blocking(move || privacy::scan(&source, &options)).await
}

#[tauri::command]
pub async fn redact_document(
    source: SourceRef,
    options: privacy::RedactOptions,
    output: Option<String>,
) -> AppResult<privacy::RedactReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "анонимно", "pdf")?;
        privacy::redact(&source, &options, &target)
    })
    .await
}

#[tauri::command]
pub async fn privacy_audit(source: SourceRef) -> AppResult<privacy::PrivacyAudit> {
    blocking(move || privacy::audit(&source)).await
}

#[tauri::command]
pub async fn shred_metadata(
    source: SourceRef,
    options: Option<privacy::ShredderOptions>,
    output: Option<String>,
) -> AppResult<privacy::ShredderReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "очищено", "pdf")?;
        privacy::shred_metadata(&source, &options.unwrap_or_default(), &target)
    })
    .await
}

// ---------------------------------------------------------------------------
// Конвертация в PDF
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn images_to_pdf(
    inputs: Vec<String>,
    options: Option<convert_to::ImagesToPdfOptions>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let first = inputs
            .first()
            .ok_or_else(|| AppError::msg("Не выбрано ни одного изображения"))?;
        let target = output_for(&output, &path_of(first), "альбом", "pdf")?;
        convert_to::images_to_pdf(&inputs, &options.unwrap_or_default(), &target)
    })
    .await
}

/// Перечень офисных пакетов в системе — для экрана внешних модулей.
#[tauri::command]
pub async fn office_engines() -> AppResult<Vec<office::OfficeEngineInfo>> {
    blocking(|| Ok(office::engines())).await
}

#[tauri::command]
pub async fn office_to_pdf(
    input: String,
    output: Option<String>,
    engine: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let source = path_of(&input);
        let target = output_for(&output, &source, "", "pdf")?;
        convert_to::office_to_pdf(
            &source,
            &target,
            office::OfficeEngineId::parse(engine.as_deref()),
        )
    })
    .await
}

/// Путь к исполняемому файлу программы.
///
/// Именно он записывается в реестр: пункт меню зовёт программу по этому пути.
fn program_path() -> AppResult<PathBuf> {
    std::env::current_exe().map_err(|error| {
        AppError::msg(format!(
            "Не удалось определить путь к программе: {error}. Переустановите marinPDF \
             и попробуйте снова."
        ))
    })
}

/// Зарегистрирован ли пункт контекстного меню проводника.
///
/// Возвращает истину, только если ветки есть **и** указывают на текущую
/// программу: после переноса папки глагол остался, а звать ему больше нечего.
#[tauri::command]
pub async fn get_explorer_context_menu_status() -> AppResult<bool> {
    blocking(|| explorer::status(&program_path()?)).await
}

/// Включает или выключает пункт контекстного меню проводника.
///
/// Включение всегда переписывает путь к программе: так переезд в другую
/// папку лечится повторным щелчком по выключателю.
///
/// Выбор человека запоминается: при следующем запуске умолчание не должно
/// включить пункты обратно, если он их выключил.
#[tauri::command]
pub async fn set_explorer_context_menu(enabled: bool) -> AppResult<()> {
    blocking(move || {
        let written = if enabled {
            explorer::install(&program_path()?)
        } else {
            explorer::uninstall()
        };
        // Выбор запоминаем только после удачной записи: иначе умолчание при
        // следующем запуске решило бы за человека.
        written.and_then(|()| explorer::remember(enabled))
    })
    .await
}

/// Окно прогресса подписалось на ход работы — можно начинать.
///
/// Задание из проводника не начинается сразу: окно должно появиться и
/// подписаться на событие, иначе первые шаги — а это первый файл — уедут в
/// пустоту, и человек увидит окно без движения.
///
/// В обычном запуске задания нет — команда ничего не делает.
#[tauri::command]
pub async fn shell_progress_ready(
    app: AppHandle,
    state: State<'_, shell_job::Pending>,
) -> AppResult<()> {
    let Some(job) = state.take() else {
        return Ok(());
    };
    perform_shell_job(&app, job);
    Ok(())
}

/// Выполнить задание из проводника: ход работы — в окно прогресса.
///
/// Работа идёт своим потоком: окно должно жить и показывать ход, а само
/// ждёт сигнала от страницы. Итог — по состоянию:
///
/// * успех — окно показывает «Готово» и закрывается само;
/// * ошибка — окно остаётся с текстом, закрыть его надо кнопкой;
/// * окна нет вовсе (не открылось) — о результате говорит системное
///   сообщение.
pub fn perform_shell_job(app: &AppHandle, job: shell_job::Job) {
    let handle = app.clone();
    std::thread::spawn(move || {
        let outcome = shell_job::run(&job, |step| {
            let _ = handle.emit("app://shell-progress", step);
        });
        let code = if outcome.ok { 0 } else { 1 };
        shell_job::EXIT_CODE.store(code, std::sync::atomic::Ordering::Relaxed);

        // По настройке результат открывается в приложении: человек жмёт
        // пункт в проводнике и ждёт не только файл рядом с исходником, но и
        // его открытый. Ошибка открытия — не ошибка работы: файл-то готов.
        if outcome.ok && shell_job::open_after() {
            shell_job::open_in_app(&outcome.files);
        }

        match handle.get_webview_window("progress") {
            Some(window) if outcome.ok => {
                // Окно показывает «Готово» и закрывается само: результат всё
                // равно лежит рядом с исходником, а процессу незачем висеть.
                std::thread::sleep(std::time::Duration::from_millis(1800));
                let _ = window.close();
            }
            Some(_) => {
                // При неудаче окно остаётся с текстом ошибки — его читают. Но
                // если человек ушёл, процесс не должен жить вечно: сторож
                // закрывает окно через минуту.
                let handle = handle.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(60));
                    if let Some(window) = handle.get_webview_window("progress") {
                        let _ = window.close();
                    }
                });
            }
            None => {
                // Окна нет — сообщаем системным сообщением: иначе работа
                // пройдёт, а человек ничего не узнает.
                notify::report(&outcome.message, code != 0, code);
            }
        }
    });
}

/// Открывать ли готовый файл в приложении после конвертации или объединения
/// из проводника.
///
/// Настройку хранит ядро, а не окно: задание из проводника выполняет отдельный
/// запуск программы, и в нём настроек интерфейса нет.
#[tauri::command]
pub async fn shell_job_open_after() -> AppResult<bool> {
    blocking(|| Ok(shell_job::open_after())).await
}

/// Включает или выключает открытие результата после конвертации.
#[tauri::command]
pub async fn set_shell_job_open_after(open: bool) -> AppResult<()> {
    blocking(move || shell_job::set_open_after(open)).await
}

/// Стоит ли пакет расширения оболочки для нового меню Проводника.
///
/// В отличие от классического меню, новое меню Windows 11 живёт пакетами
/// MSIX: там нужен установленный пакет, а не ветка в реестре.
#[tauri::command]
pub async fn get_modern_context_menu_status() -> AppResult<bool> {
    blocking(shellext::status).await
}

/// Включает или выключает пункт в новом меню Проводника Windows 11.
///
/// Включение ставит пакет MSIX с расширением оболочки; выключение снимает
/// его. Ошибка Windows переводится в понятный человеку текст: какую
/// настройку включить.
///
/// Включение идёт в повышенном процессе: служба развёртывания Windows
/// признаёт подпись издателя, только если сертификат доверен для всего
/// компьютера, — а это права администратора. Человек увидит окно UAC.
#[tauri::command]
pub async fn set_modern_context_menu(enabled: bool) -> AppResult<()> {
    blocking(move || {
        if enabled {
            shellext::install_elevated()
        } else {
            shellext::uninstall()
        }
    })
    .await
}

#[tauri::command]
pub async fn html_to_pdf(
    input: String,
    options: Option<convert_to::HtmlToPdfOptions>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        // Для адреса в сети имя файла берём из последнего сегмента пути.
        let hint = if input.starts_with("http") {
            PathBuf::from(
                input
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("страница"),
            )
        } else {
            path_of(&input)
        };
        let target = output_for(&output, &hint, "", "pdf")?;
        convert_to::html_to_pdf(&input, &options.unwrap_or_default(), &target)
    })
    .await
}

#[tauri::command]
pub async fn djvu_to_pdf(
    input: String,
    quality: Option<u32>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let source = path_of(&input);
        let target = output_for(&output, &source, "", "pdf")?;
        let mut options = convert_to::DjvuToPdfOptions::default();
        if let Some(quality) = quality {
            options.quality = quality.clamp(25, 100) as u8;
        }
        convert_to::djvu_to_pdf(&source, &target, &options)
    })
    .await
}

#[tauri::command]
pub async fn text_to_pdf(
    text: String,
    options: Option<convert_to::TextToPdfOptions>,
    output: String,
) -> AppResult<OpOutcome> {
    blocking(move || {
        convert_to::text_to_pdf(&text, &options.unwrap_or_default(), &path_of(&output))
    })
    .await
}

/// Приводит любой поддерживаемый файл к PDF и отдаёт путь к нему.
/// Через эту команду интерфейс открывает DjVu и офисные документы.
#[tauri::command]
pub async fn open_as_pdf(app: AppHandle, input: String, engine: Option<String>) -> AppResult<OpenedPdf> {
    blocking(move || {
        // Ход работы — для DjVu: книга в сотни листов преобразуется не мигом,
        // и окно показывает «12 из 300», а не крутящийся значок.
        let source = input.clone();
        let report = move |done: u32, total: u32| {
            let _ = app.emit("convert://progress", &ConvertProgress { source: source.clone(), done, total });
        };
        let converted = convert_to::ensure_pdf_watched(
            &path_of(&input),
            None,
            office::OfficeEngineId::parse(engine.as_deref()),
            &report,
        )?;
        Ok(OpenedPdf {
            path: util::path_str(&converted.path),
            external: converted.external,
            notes: converted.notes,
        })
    })
    .await
}

/// Результат превращения файла в PDF.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenedPdf {
    /// Путь к готовому PDF.
    pub path: String,
    /// На что исходный файл ссылался вовне.
    ///
    /// У книг это картинки по чужим адресам: те, что уже лежат в кэше, в
    /// PDF попали, остальные — нет. Интерфейс спрашивает человека, тянуть ли
    /// их, и только потом сеть трогается.
    pub external: Vec<crate::book::external::External>,
    /// Замечания к разбору: что пришлось починить или потерять.
    ///
    /// У книг разбор идёт с оговорками, и человек должен знать о них до
    /// того, как откроет документ.
    pub notes: Vec<String>,
}

/// Ход преобразования при открытии: событие `convert://progress`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertProgress {
    /// Какой файл преобразуется — путь, как его прислал интерфейс.
    pub source: String,
    pub done: u32,
    pub total: u32,
}

#[tauri::command]
pub fn classify_file(input: String) -> convert_to::SourceKind {
    convert_to::classify(&path_of(&input))
}

// ---------------------------------------------------------------------------
// Внешние ресурсы книги
// ---------------------------------------------------------------------------

/// Внешние ресурсы книги: на что она ссылается вовне.
///
/// Список собирается при разборе книги, сеть не трогается. Интерфейс
/// показывает его человеку и спрашивает, тянуть ли эти картинки.
#[tauri::command]
pub async fn book_external_resources(input: String) -> AppResult<Vec<crate::book::external::External>> {
    blocking(move || crate::book::external_resources(&path_of(&input))).await
}

/// Скачивает внешние ресурсы книги — по согласию человека.
///
/// Адреса проверяются на входе: книга пришла из чужого файла и не должна
/// уводить приложение внутрь машины (см. `book::external`).
#[tauri::command]
pub async fn book_fetch_external(input: String) -> AppResult<crate::book::external::Fetched> {
    blocking(move || crate::book::fetch_external(&path_of(&input))).await
}

/// Состояние кэша собранных книг.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCacheInfo {
    /// Сколько готовых книг лежит в кэше.
    pub files: u32,
    /// Сколько места они занимают, байт.
    pub bytes: u64,
    /// Где лежит кэш.
    pub dir: String,
}

/// Кэш собранных книг: сколько места он занимает и где лежит.
///
/// Кэш ускоряет повторное открытие книги: собранный PDF лежит на диске под
/// отпечатком файла, и книга не собирается заново.
#[tauri::command]
pub async fn book_cache_info() -> AppResult<BookCacheInfo> {
    let stats = crate::book::cache::stats();
    Ok(BookCacheInfo {
        files: stats.files,
        bytes: stats.bytes,
        dir: crate::util::path_str(&crate::book::cache::dir()),
    })
}

/// Очищает кэш собранных книг.
#[tauri::command]
pub async fn book_cache_clear() -> AppResult<BookCacheInfo> {
    let (stats, _freed) = crate::book::cache::clear_report()?;
    Ok(BookCacheInfo {
        files: stats.files,
        bytes: stats.bytes,
        dir: crate::util::path_str(&crate::book::cache::dir()),
    })
}

// ---------------------------------------------------------------------------
// Конвертация из PDF
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn pdf_to_images(
    source: SourceRef,
    options: Option<convert_from::ToImagesOptions>,
    output_dir: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        convert_from::to_images(
            &source,
            &options.unwrap_or_default(),
            optional_path(&output_dir).as_deref(),
        )
    })
    .await
}

#[tauri::command]
pub async fn pdf_to_text(
    source: SourceRef,
    options: Option<convert_from::ToTextOptions>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "", "txt")?;
        convert_from::to_text(&source, &options.unwrap_or_default(), &target)
    })
    .await
}

#[tauri::command]
pub async fn pdf_to_markdown(
    source: SourceRef,
    pages: Option<String>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "", "md")?;
        convert_from::to_markdown(&source, &pages, &target)
    })
    .await
}

#[tauri::command]
pub async fn pdf_to_docx(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<convert_from::ToDocxOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<OpOutcome> {
    op_job(app, registry, job_id, "docx", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "", "docx")?;
        convert_from::to_docx_watched(&source, &options.unwrap_or_default(), &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn pdf_to_xlsx(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<convert_from::ToXlsxOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<OpOutcome> {
    op_job(app, registry, job_id, "xlsx", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "", "xlsx")?;
        convert_from::to_xlsx_watched(&source, &options.unwrap_or_default(), &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn pdf_to_pptx(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<convert_from::ToPptxOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<OpOutcome> {
    op_job(app, registry, job_id, "pptx", "страниц", move |watch| {
        let target = output_for(&output, &source.as_path(), "", "pptx")?;
        convert_from::to_pptx_watched(&source, &options.unwrap_or_default(), &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn pdf_to_pdfa(
    source: SourceRef,
    output: Option<String>,
) -> AppResult<convert_from::PdfaReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "pdfa", "pdf")?;
        convert_from::to_pdfa(&source, &target)
    })
    .await
}

// ---------------------------------------------------------------------------
// Таблицы
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn extract_tables(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<tables::TableOptions>,
    job_id: Option<String>,
) -> AppResult<Vec<tables::ExtractedTable>> {
    op_job(app, registry, job_id, "tables", "страниц", move |watch| {
        tables::extract_watched(&source, &options.unwrap_or_default(), watch)
    })
    .await
}

#[tauri::command]
pub async fn export_tables(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<tables::TableOptions>,
    format: Option<tables::TableFormat>,
    output_dir: Option<String>,
    excel: Option<bool>,
    job_id: Option<String>,
) -> AppResult<tables::TableExportReport> {
    op_job(app, registry, job_id, "tables", "страниц", move |watch| {
        tables::export_watched(
            &source,
            &options.unwrap_or_default(),
            format.unwrap_or_default(),
            optional_path(&output_dir).as_deref(),
            excel.unwrap_or(true),
            watch,
        )
    })
    .await
}

// ---------------------------------------------------------------------------
// Сравнение
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn compare_documents(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    old: SourceRef,
    new: SourceRef,
    options: Option<diff::DiffOptions>,
    job_id: Option<String>,
) -> AppResult<diff::DiffReport> {
    op_job(app, registry, job_id, "compare", "страниц", move |watch| {
        let options = options.unwrap_or(diff::DiffOptions {
            visual: true,
            dpi: 110,
            pixel_threshold: 28,
            ignore_case: false,
            ignore_whitespace: true,
            build_overlay: true,
        });
        diff::compare_watched(&old, &new, &options, watch)
    })
    .await
}

// ---------------------------------------------------------------------------
// Распознавание текста
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn ocr_engine_info() -> ocr::OcrEngineInfo {
    ocr::engine_info()
}

/// Ход распознавания для шкалы в окне: событие `ocr://progress`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrJobProgress {
    pub job_id: String,
    pub done: u32,
    pub total: u32,
    pub page: Option<u32>,
}

/// Распознавание с шкалой и отменой: общая обвязка трёх команд.
///
/// Задание регистрируется под номером, который прислал интерфейс: по нему
/// окно отличает свои события от чужих и просит остановиться.
async fn ocr_job<T, F>(app: AppHandle, registry: State<'_, JobRegistry>, job_id: Option<String>, task: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&ocr::OcrWatch) -> AppResult<T> + Send + 'static,
{
    let id = job_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let cancel = registry.register(&id);
    let id_for_task = id.clone();
    let result = blocking(move || {
        let report = move |progress: ocr::OcrProgress| {
            let _ = app.emit(
                "ocr://progress",
                &OcrJobProgress {
                    job_id: id_for_task.clone(),
                    done: progress.done,
                    total: progress.total,
                    page: progress.page,
                },
            );
        };
        task(&ocr::OcrWatch { cancel: &*cancel, progress: &report })
    })
    .await;
    registry.release(&id);
    result
}

#[tauri::command]
pub async fn ocr_extract_text(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<ocr::OcrOptions>,
    job_id: Option<String>,
) -> AppResult<ocr::OcrReport> {
    ocr_job(app, registry, job_id, move |watch| {
        ocr::extract_text_watched(&source, &options.unwrap_or_default(), watch)
    })
    .await
}

#[tauri::command]
pub async fn ocr_make_searchable(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<ocr::OcrOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<ocr::OcrReport> {
    ocr_job(app, registry, job_id, move |watch| {
        let target = output_for(&output, &source.as_path(), "распознано", "pdf")?;
        ocr::make_searchable_watched(&source, &options.unwrap_or_default(), &target, watch)
    })
    .await
}

#[tauri::command]
pub async fn ocr_images_to_pdf(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    images: Vec<String>,
    options: Option<ocr::OcrOptions>,
    output: String,
    job_id: Option<String>,
) -> AppResult<ocr::OcrReport> {
    ocr_job(app, registry, job_id, move |watch| {
        ocr::images_to_searchable_pdf(&images, &options.unwrap_or_default(), &path_of(&output), watch)
    })
    .await
}

#[tauri::command]
pub fn ocr_cancel(registry: State<'_, JobRegistry>, job_id: String) -> bool {
    registry.cancel(&job_id)
}

/// Остановить долгую операцию по номеру задания: общая команда для всех
/// операций, которые идут через `op_job`.
#[tauri::command]
pub fn op_cancel(registry: State<'_, JobRegistry>, job_id: String) -> bool {
    registry.cancel(&job_id)
}

// ---------------------------------------------------------------------------
// Разметка
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn apply_markup(
    source: SourceRef,
    items: Vec<annotate::MarkupItem>,
    output: Option<String>,
) -> AppResult<annotate::MarkupReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "разметка", "pdf")?;
        annotate::apply(&source, &items, &target)
    })
    .await
}

/// Снять записанную разметку: убирает потоки содержимого с метками.
///
/// Возвращает, сколько элементов снято. Цензурирование снять нельзя — текст
/// под плашкой уже удалён из документа, и вернуть его нечем.
#[tauri::command]
pub async fn remove_markup(
    source: SourceRef,
    marks: Vec<annotate::MarkupMark>,
    output: Option<String>,
) -> AppResult<u32> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "разметка", "pdf")?;
        Ok(annotate::remove(&source, &marks, &target)? as u32)
    })
    .await
}

// ---------------------------------------------------------------------------
// Шрифты
// ---------------------------------------------------------------------------

/// Установленные гарнитуры с кириллицей, которые можно внедрить в PDF.
#[tauri::command]
pub async fn system_fonts() -> AppResult<Vec<crate::textfont::SystemFontFamily>> {
    blocking(|| Ok(crate::textfont::system_families())).await
}

// ---------------------------------------------------------------------------
// Пипетка
// ---------------------------------------------------------------------------

/// Взять цвет с экрана: ждёт щелчка по нужному пикселю.
///
/// Отдаёт `#rrggbb`, если человек выбрал цвет, и `None`, если отменил выбор
/// клавишей `Esc`. Своя пипетка, а не `EyeDropper` браузера: в WebView2 тот
/// API не умеет показывать свою панель (см. `picker`).
#[tauri::command]
pub async fn pick_screen_color() -> AppResult<Option<String>> {
    blocking(|| picker::pick().map_err(AppError::msg)).await
}

/// Цвет под курсором прямо сейчас — для подсказки, пока пипетка включена.
#[tauri::command]
pub async fn screen_color_under_cursor() -> AppResult<Option<String>> {
    blocking(|| Ok(picker::color_under_cursor())).await
}

// ---------------------------------------------------------------------------
// Редактор
// ---------------------------------------------------------------------------

/// Картинки страницы: имена ресурсов, размеры и места на листе.
#[tauri::command]
pub async fn editor_list_images(source: SourceRef, page: u32) -> AppResult<Vec<editor::image::PageImage>> {
    blocking(move || editor::image::list(&source, page)).await
}

#[tauri::command]
pub async fn editor_replace_image(
    source: SourceRef,
    request: editor::image::ImageReplacement,
    output: Option<String>,
) -> AppResult<editor::image::ReplaceReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "картинка", "pdf")?;
        editor::image::replace(&source, &request, &target)
    })
    .await
}

#[tauri::command]
pub async fn editor_add_annotations(
    source: SourceRef,
    annotations: editor::annot::AnnotationSet,
    output: Option<String>,
) -> AppResult<editor::annot::AnnotationReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "аннотации", "pdf")?;
        editor::annot::add(&source, &annotations, &target)
    })
    .await
}

/// Поток содержимого страницы, распакованный, строкой в Latin-1.
#[tauri::command]
pub async fn editor_read_content(source: SourceRef, page: u32) -> AppResult<editor::content::PageContent> {
    blocking(move || editor::content::read(&source, page)).await
}

#[tauri::command]
pub async fn editor_write_content(
    source: SourceRef,
    page: u32,
    text: String,
    output: Option<String>,
) -> AppResult<editor::content::ContentReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "содержимое", "pdf")?;
        editor::content::write(&source, page, &text, &target)
    })
    .await
}

/// Показы текста на странице: что написано, где, каким шрифтом.
#[tauri::command]
pub async fn editor_list_text(source: SourceRef, page: u32) -> AppResult<Vec<editor::text::TextRun>> {
    blocking(move || editor::text::list(&source, page)).await
}

/// Заменяет текст одного показа — шрифтом документа, а если не выйдет, своим.
#[tauri::command]
pub async fn editor_replace_text(
    source: SourceRef,
    edit: editor::text::TextEdit,
    output: Option<String>,
) -> AppResult<editor::text::TextEditReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "текст", "pdf")?;
        editor::text::replace(&source, &edit, &target)
    })
    .await
}

/// Строки и абзацы страницы: показы, собранные группировкой текстового слоя.
#[tauri::command]
pub async fn editor_list_lines(source: SourceRef, page: u32) -> AppResult<editor::lines::PageLines> {
    blocking(move || editor::lines::list(&source, page)).await
}

/// Заменяет текст строки: правятся только показы, в которые попала разница,
/// остальные показы строки сдвигаются на разницу ширин.
#[tauri::command]
pub async fn editor_replace_line(
    source: SourceRef,
    edit: editor::lines::LineEdit,
    output: Option<String>,
) -> AppResult<editor::lines::LineEditReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "текст", "pdf")?;
        editor::lines::replace(&source, &edit, &target)
    })
    .await
}

/// Ищет текст в документе и меняет его: страница 0 — весь документ.
///
/// Замена идёт по строкам: шрифт документа, разрядка и разбивка на строки
/// сохраняются, меняется только сам текст.
#[tauri::command]
pub async fn editor_replace_all_text(
    source: SourceRef,
    request: editor::lines::TextReplace,
    output: Option<String>,
) -> AppResult<editor::lines::TextReplaceReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "текст", "pdf")?;
        editor::lines::replace_all(&source, &request, &target)
    })
    .await
}

/// Абзацные рамки страницы: абзацы колонок, ячейки таблиц, строки плашек и
/// отдельные строки — с границами колонок, выравниванием и оформлением.
#[tauri::command]
pub async fn editor_list_frames(source: SourceRef, page: u32) -> AppResult<crate::ops::layout::PageFrames> {
    blocking(move || editor::lines::list_frames(&source, page)).await
}

/// Распознаёт текст в рамке блока: шрифт блока прочесть нельзя, а картинка
/// страницы читается всегда.
///
/// Прямоугольник — в координатах интерфейса: пункты от левого верхнего угла
/// видимого листа.
#[tauri::command]
pub async fn editor_recognize_frame_text(
    source: SourceRef,
    page: u32,
    rect: crate::editor::ViewRect,
    options: Option<ocr::OcrOptions>,
) -> AppResult<ocr::RegionText> {
    let region = crate::ops::BoxRect {
        x: rect.left,
        y: rect.top,
        width: rect.width,
        height: rect.height,
    };
    let options = options.unwrap_or_default();
    blocking(move || {
        ocr::recognize_region(&source.as_path(), source.password(), page, region, &options)
    })
    .await
}

/// Модель разметки абзацев: лежит ли файл там, где его ждут.
///
/// Пока файла нет, рамки собирает геометрия — и это не ошибка, а обычный
/// режим. Окно настроек показывает, где файл должен лежать.
#[tauri::command]
pub fn layout_model_status() -> crate::ops::layout_ai::LayoutModelStatus {
    crate::ops::layout_ai::status()
}

/// Записывает правку рамки: старый текст снимается, новый верстается в новую
/// рамку, а блоки ниже сдвигаются на разницу высот. Пустой `frame` — новая
/// рамка поверх страницы («Добавить текст»).
#[tauri::command]
pub async fn editor_commit_text_frame(
    source: SourceRef,
    edit: crate::ops::typeset::TextFrameEdit,
    output: Option<String>,
) -> AppResult<crate::ops::typeset::TextFrameReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "текст", "pdf")?;
        crate::ops::typeset::commit(&source, &edit, &target)
    })
    .await
}

/// Новая картинка в рамке на листе.
#[tauri::command]
pub async fn editor_insert_image(
    source: SourceRef,
    request: editor::image::ImageInsertion,
    output: Option<String>,
) -> AppResult<editor::image::InsertReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "картинка", "pdf")?;
        editor::image::insert(&source, &request, &target)
    })
    .await
}

/// Снять картинку со страницы.
#[tauri::command]
pub async fn editor_remove_image(
    source: SourceRef,
    request: editor::image::ImageRemoval,
    output: Option<String>,
) -> AppResult<editor::image::RemoveReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "без картинки", "pdf")?;
        editor::image::remove(&source, &request, &target)
    })
    .await
}

/// Положение, стороны, поворот и отражение одного места картинки.
#[tauri::command]
pub async fn editor_transform_image(
    source: SourceRef,
    request: editor::image::ImageTransform,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "картинка", "pdf")?;
        editor::image::transform(&source, &request, &target)
    })
    .await
}

/// Сохранить картинку страницы в файл.
#[tauri::command]
pub async fn editor_extract_image(
    source: SourceRef,
    request: editor::image::ImageExtraction,
) -> AppResult<editor::image::ExtractReport> {
    blocking(move || editor::image::extract(&source, &request)).await
}

// ---------------------------------------------------------------------------
// Рецензирование
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn review_list(source: SourceRef) -> AppResult<Vec<editor::review::ReviewThread>> {
    blocking(move || editor::review::list(&source)).await
}

#[tauri::command]
pub async fn review_add(
    source: SourceRef,
    mark: editor::review::ReviewMark,
    output: Option<String>,
) -> AppResult<editor::review::ReviewReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "рецензия", "pdf")?;
        editor::review::add(&source, &mark, &target)
    })
    .await
}

#[tauri::command]
pub async fn review_reply(
    source: SourceRef,
    request: editor::review::ReviewReply,
    output: Option<String>,
) -> AppResult<editor::review::ReviewReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "рецензия", "pdf")?;
        editor::review::reply(&source, &request, &target)
    })
    .await
}

#[tauri::command]
pub async fn review_set_state(
    source: SourceRef,
    request: editor::review::ReviewStateChange,
    output: Option<String>,
) -> AppResult<editor::review::ReviewReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "рецензия", "pdf")?;
        editor::review::state(&source, &request, &target)
    })
    .await
}

#[tauri::command]
pub async fn review_edit(
    source: SourceRef,
    request: editor::review::ReviewEdit,
    output: Option<String>,
) -> AppResult<editor::review::ReviewReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "рецензия", "pdf")?;
        editor::review::edit(&source, &request, &target)
    })
    .await
}

#[tauri::command]
pub async fn review_delete(
    source: SourceRef,
    request: editor::review::ReviewRemoval,
    output: Option<String>,
) -> AppResult<editor::review::ReviewReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "рецензия", "pdf")?;
        editor::review::delete(&source, &request, &target)
    })
    .await
}

/// Убрать разом выполненные правки или все.
#[tauri::command]
pub async fn review_clear(
    source: SourceRef,
    request: editor::review::ReviewClear,
    output: Option<String>,
) -> AppResult<editor::review::ReviewClearReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "рецензия", "pdf")?;
        editor::review::clear(&source, &request, &target)
    })
    .await
}

/// Блок текста с переносом по словам; остаток — на новые листы.
#[tauri::command]
pub async fn editor_insert_text(
    source: SourceRef,
    flow: editor::flow::TextFlow,
    output: Option<String>,
) -> AppResult<editor::flow::FlowReport> {
    blocking(move || {
        let target = output_for(&output, &source.as_path(), "текст", "pdf")?;
        editor::flow::insert(&source, &flow, &target)
    })
    .await
}

// ---------------------------------------------------------------------------
// Гиперссылки
// ---------------------------------------------------------------------------

/// Ссылка на выделенный текст: несколько рамок на одной странице, одна цель.
#[tauri::command]
pub async fn add_link_rects(
    source: SourceRef,
    page: u32,
    rects: Vec<crate::ops::annotate::MarkupRect>,
    target: crate::ops::links::LinkTarget,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let path = output_for(&output, &source.as_path(), "ссылка", "pdf")?;
        crate::ops::links::add_link_rects(&source, page, &rects, &target, &path)
    })
    .await
}

#[tauri::command]
pub async fn add_link(
    source: SourceRef,
    page: u32,
    rect: crate::ops::annotate::MarkupRect,
    target: crate::ops::links::LinkTarget,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let path = output_for(&output, &source.as_path(), "ссылка", "pdf")?;
        crate::ops::links::add_link(&source, page, rect, &target, &path)
    })
    .await
}

#[tauri::command]
pub async fn remove_link(
    source: SourceRef,
    page: u32,
    rect: crate::ops::annotate::MarkupRect,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let path = output_for(&output, &source.as_path(), "без ссылки", "pdf")?;
        crate::ops::links::remove_link(&source, page, rect, &path)
    })
    .await
}

#[tauri::command]
pub async fn autolink(
    source: SourceRef,
    output: Option<String>,
) -> AppResult<crate::ops::links::AutolinkReport> {
    blocking(move || {
        let path = output_for(&output, &source.as_path(), "ссылки", "pdf")?;
        crate::ops::links::autolink(&source, &path)
    })
    .await
}

// ---------------------------------------------------------------------------
// QR-коды
// ---------------------------------------------------------------------------

/// Ищет QR-коды в области листа.
///
/// Область — прямоугольник в пунктах от левого верхнего угла видимой
/// страницы: та же система координат, в которой нарисован прямоугольник на
/// листе. Ответ — рамки кодов в долях листа и то, что в них зашито.
#[tauri::command]
pub async fn qr_region_codes(
    source: SourceRef,
    page: u32,
    rect: crate::ops::BoxRect,
) -> AppResult<Vec<crate::ops::qr::QrHit>> {
    blocking(move || {
        crate::ops::qr::region_codes(&source.as_path(), source.password(), page, rect)
    })
    .await
}

/// Ставит ссылки по контуру найденных QR-кодов.
#[tauri::command]
pub async fn qr_save_links(
    source: SourceRef,
    items: Vec<crate::ops::links::LinkItem>,
    output: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        let path = output_for(&output, &source.as_path(), "ссылки", "pdf")?;
        crate::ops::links::add_links(&source, &items, &path)
    })
    .await
}

/// Открывает ссылку из документа в браузере или почтовой программе.
///
/// Схема проверяется здесь, в ядре, а не в окне: ссылку пишет автор чужого
/// документа, и `file:///…/программа.exe` по щелчку — это запуск чужого кода.
#[tauri::command]
pub fn open_link(uri: String) -> AppResult<()> {
    if !crate::ops::links::is_safe_uri(&uri) {
        return Err(AppError::msg(format!(
            "Эту ссылку открывать небезопасно: «{}». Открываются только адреса http, https и mailto",
            uri.chars().take(120).collect::<String>()
        )));
    }
    tauri_plugin_opener::open_url(uri.trim(), None::<&str>)
        .map_err(|e| AppError::msg(format!("Не удалось открыть ссылку: {e}")))
}

// ---------------------------------------------------------------------------
// Перевод
// ---------------------------------------------------------------------------

/// Что установлено: локальные модели и список облачных служб.
#[tauri::command]
pub async fn translator_status() -> AppResult<translate::TranslatorStatus> {
    blocking(|| Ok(translate::status())).await
}

#[tauri::command]
pub async fn translate_text(
    text: String,
    config: Option<translate::TranslationConfig>,
) -> AppResult<translate::TranslationResult> {
    blocking(move || {
        let config = config.unwrap_or_default();
        let result = translate::translate_text(&text, &config);
        // Одиночный перевод — законченное задание: модель с локального
        // сервера выгружается сразу, успехом кончилось или нет.
        translate::release_model(&config);
        result
    })
    .await
}

/// Ход загрузки модели — уходит в интерфейс событием.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDownloadProgress {
    pub source: String,
    pub target: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
}

#[tauri::command]
pub async fn download_translation_model(
    app: AppHandle,
    source: String,
    target: String,
) -> AppResult<Vec<nmt::ModelStatus>> {
    let language = (source.clone(), target.clone());
    blocking(move || {
        // Событий много (по одному на каждые 256 КБ), поэтому шлём их не чаще
        // одного на процент: интерфейс всё равно не перерисовывается быстрее.
        let mut last_percent = u64::MAX;
        nmt::download(&language.0, &language.1, |done, total| {
            let percent = if total == 0 { 0 } else { done * 100 / total };
            if percent == last_percent {
                return;
            }
            last_percent = percent;
            let _ = app.emit(
                "translate://model-progress",
                &ModelDownloadProgress {
                    source: language.0.clone(),
                    target: language.1.clone(),
                    done_bytes: done,
                    total_bytes: total,
                },
            );
        })?;
        Ok(nmt::statuses())
    })
    .await
}

#[tauri::command]
pub async fn remove_translation_model(
    source: String,
    target: String,
) -> AppResult<Vec<nmt::ModelStatus>> {
    blocking(move || {
        nmt::remove(&source, &target)?;
        Ok(nmt::statuses())
    })
    .await
}

// ---------------------------------------------------------------------------
// Менеджер моделей
// ---------------------------------------------------------------------------

/// Настройки ИИ: мастер-выключатель и место счёта.
///
/// Значение отдаётся отдельно от окна менеджера: переключатель нужен и
/// когда окно не открыто, — перевод, распознавание и поиск границ должны
/// знать о нём сами.
#[tauri::command]
pub async fn ai_settings() -> AppResult<ai::AiSettings> {
    blocking(move || Ok(ai::settings())).await
}

/// Записывает настройки ИИ и отдаёт то, что записалось.
#[tauri::command]
pub async fn ai_set_settings(settings: ai::AiSettings) -> AppResult<ai::AiSettings> {
    blocking(move || ai::set_settings(settings)).await
}

/// Окно менеджера: профиль машины плюс список моделей одной способности.
#[tauri::command]
pub async fn ai_manager_view(capability: ai::catalog::Capability) -> AppResult<ai::ManagerView> {
    blocking(move || Ok(ai::view(capability))).await
}

/// Ход загрузки модели.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiDownloadProgress {
    pub id: String,
    pub done_bytes: u64,
    pub total_bytes: u64,
}

/// Как часто сообщать о ходе загрузки — общее правило живёт в загрузчике.
#[tauri::command]
pub async fn ai_install_model(
    app: AppHandle,
    id: String,
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        let mut ticker = ai::download::Ticker::new();
        let tag = id.clone();
        ai::install(&id, |done, total| {
            if !ticker.changed(done, total) {
                return;
            }
            let _ = app.emit(
                "ai://download-progress",
                &AiDownloadProgress {
                    id: tag.clone(),
                    done_bytes: done,
                    total_bytes: total,
                },
            );
        })?;
        Ok(ai::view(capability))
    })
    .await
}

#[tauri::command]
pub async fn ai_forget_model(
    id: String,
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        ai::forget(&id)?;
        Ok(ai::view(capability))
    })
    .await
}

/// Регистрирует файл модели, на который указал пользователь.
///
/// Диалог выбора файла открывает интерфейс — сюда приходит уже путь.
#[tauri::command]
pub async fn ai_import_model_file(
    path: String,
    update_url: Option<String>,
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        ai::registry::import_file(std::path::Path::new(&path), update_url.as_deref())?;
        Ok(ai::view(capability))
    })
    .await
}

/// Спрашивает источники обновлений своих моделей.
#[tauri::command]
pub async fn ai_check_updates(
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        ai::check_updates(capability)?;
        Ok(ai::view(capability))
    })
    .await
}

/// Забирает новые веса своей модели.
#[tauri::command]
pub async fn ai_update_model(
    app: AppHandle,
    id: String,
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        let mut ticker = ai::download::Ticker::new();
        let tag = id.clone();
        ai::update_model(&id, |done, total| {
            if !ticker.changed(done, total) {
                return;
            }
            let _ = app.emit(
                "ai://download-progress",
                &AiDownloadProgress {
                    id: tag.clone(),
                    done_bytes: done,
                    total_bytes: total,
                },
            );
        })?;
        Ok(ai::view(capability))
    })
    .await
}

#[tauri::command]
pub async fn ai_save_endpoint(
    endpoint: ai::registry::EndpointInput,
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        ai::registry::save_endpoint(endpoint)?;
        Ok(ai::view(capability))
    })
    .await
}

#[tauri::command]
pub async fn ai_test_endpoint(id: String) -> AppResult<ai::EndpointCheck> {
    blocking(move || Ok(ai::test_endpoint(&id))).await
}

/// Проверяет службу из окна подключения, не сохраняя её.
#[tauri::command]
pub async fn ai_test_connection(endpoint: ai::registry::EndpointInput) -> AppResult<ai::EndpointCheck> {
    blocking(move || Ok(ai::test_connection(&endpoint))).await
}

/// Служба для правки в окне подключения — всё, кроме ключа.
#[tauri::command]
pub async fn ai_get_endpoint(id: String) -> AppResult<Option<ai::registry::EndpointPublic>> {
    blocking(move || Ok(ai::registry::endpoint(&id).map(|endpoint| endpoint.public()))).await
}

/// Сохраняет ключ встроенного облачного переводчика.
///
/// Ключ уходит в ядро один раз, шифруется DPAPI и обратно в окно не
/// возвращается — там остаётся только признак «ключ задан». Пустой ключ
/// означает «забыть».
#[tauri::command]
pub async fn ai_save_provider_key(
    provider: String,
    key: Option<String>,
    capability: ai::catalog::Capability,
) -> AppResult<ai::ManagerView> {
    blocking(move || {
        ai::save_provider_key(&provider, key.as_deref())?;
        Ok(ai::view(capability))
    })
    .await
}

/// Итог смены папки моделей: что переехало и обновлённое окно.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStorageChange {
    pub relocation: ai::storage::Relocation,
    pub view: ai::ManagerView,
}

/// Выбирает папку моделей и переносит туда уже скачанное.
///
/// Пустой путь — вернуться к папке по умолчанию. Диалог выбора открывает
/// интерфейс, сюда приходит готовый путь.
#[tauri::command]
pub async fn ai_set_models_dir(
    path: Option<String>,
    capability: ai::catalog::Capability,
) -> AppResult<AiStorageChange> {
    blocking(move || {
        let relocation = ai::storage::set_models_dir(path.as_deref())?;
        Ok(AiStorageChange {
            relocation,
            view: ai::view(capability),
        })
    })
    .await
}

/// Ищет запущенные локальные серверы моделей.
#[tauri::command]
pub async fn ai_probe_local_servers() -> AppResult<Vec<ai::DiscoveredServer>> {
    blocking(|| Ok(ai::probe_local_servers())).await
}

/// Ход перевода документа.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationProgress {
    pub job_id: String,
    pub phase: translate::TranslationPhase,
    pub done: u32,
    pub total: u32,
    /// Страница, на которой идёт перевод: 0 — страница неизвестна.
    pub page: u32,
    /// Кто переводит: движок и модель.
    pub engine: Option<String>,
}

/// Локальные модели перевода для направления — что выбрать и кто сработает.
///
/// Отдельная команда, а не поле в настройках: список зависит от скачанных
/// моделей и меняется, когда человек что-то скачивает.
#[tauri::command]
pub async fn translate_local_engines(
    source: String,
    target: String,
) -> AppResult<Vec<nmt::LocalEngine>> {
    blocking(move || Ok(nmt::engines(&source, &target))).await
}

#[tauri::command]
pub async fn translate_document(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    source: SourceRef,
    options: Option<translate::DocumentTranslationOptions>,
    output: Option<String>,
    job_id: Option<String>,
) -> AppResult<translate::DocumentTranslationReport> {
    let id = job_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let cancel = registry.register(&id);
    let id_for_task = id.clone();

    let result = blocking(move || {
        let target = output_for(&output, &source.as_path(), "перевод", "pdf")?;
        let emitter = app.clone();
        translate::translate_document(
            &source,
            &options.unwrap_or_default(),
            &target,
            &cancel,
            &move |step: translate::Progress| {
                let _ = emitter.emit(
                    "translate://progress",
                    &TranslationProgress {
                        job_id: id_for_task.clone(),
                        phase: step.phase,
                        done: step.done,
                        total: step.total,
                        page: step.page,
                        engine: step.engine,
                    },
                );
            },
        )
    })
    .await;

    registry.release(&id);
    result
}

#[tauri::command]
pub fn translate_cancel(registry: State<'_, JobRegistry>, job_id: String) -> bool {
    registry.cancel(&job_id)
}

// ---------------------------------------------------------------------------
// Пакетная обработка
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn batch_run(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    job: batch::BatchJob,
    job_id: Option<String>,
) -> AppResult<batch::BatchReport> {
    let id = job_id.unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let cancel = registry.register(&id);
    // Вопрос по ходу дела уходит событием, а ответ приходит командой
    // `batch_answer`: канал связывает их, пока задание ждёт решения.
    let (answers, inbox) = std::sync::mpsc::channel();
    registry.watch(&id, answers);
    let id_for_task = id.clone();

    let result = blocking(move || {
        let emitter = app.clone();
        let asker = app.clone();
        let stopped = cancel.clone();
        // Приёмник один на задание, а вопросы приходят с разных потоков пула —
        // поэтому он под мьютексом.
        let inbox = std::sync::Mutex::new(inbox);
        batch::run(
            &job,
            &id_for_task,
            cancel,
            move |progress| {
                // Событие уходит в интерфейс; неудача отправки не должна ронять
                // обработку — окно могли просто закрыть.
                let _ = emitter.emit("batch://progress", &progress);
            },
            move |question| {
                // Ответ, присланный без вопроса (кнопку нажали дважды), не
                // должен отвечать на следующий вопрос сам собой.
                while inbox
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .try_recv()
                    .is_ok()
                {}
                if asker.emit("batch://question", &question).is_err() {
                    // Окна нет — отвечать некому, и ждать дальше бессмысленно.
                    return batch::BatchAnswer::Stop;
                }
                loop {
                    let received = inbox
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .recv_timeout(std::time::Duration::from_millis(200));
                    match received {
                        Ok(answer) => return answer,
                        // Отмена задания снимает вопрос: ждать ответа больше не нужно.
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            if stopped.load(Ordering::Relaxed) {
                                return batch::BatchAnswer::Stop;
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                            return batch::BatchAnswer::Stop;
                        }
                    }
                }
            },
        )
    })
    .await;

    registry.release(&id);
    result
}

/// Ответ на вопрос по ходу дела: пропустить проблемный документ, обработать
/// вместо него другой файл или остановить задание.
#[tauri::command]
pub fn batch_answer(
    registry: State<'_, JobRegistry>,
    job_id: String,
    answer: batch::BatchAnswer,
) -> bool {
    registry.answer(&job_id, answer)
}

#[tauri::command]
pub fn batch_cancel(registry: State<'_, JobRegistry>, job_id: String) -> bool {
    registry.cancel(&job_id)
}

#[tauri::command]
pub async fn collect_pdf_files(dir: String, recursive: Option<bool>) -> AppResult<Vec<String>> {
    blocking(move || {
        let files = organize::collect_pdfs(&path_of(&dir), recursive.unwrap_or(false))?;
        Ok(files.iter().map(|p| util::path_str(p)).collect())
    })
    .await
}

// ---------------------------------------------------------------------------
// Обновление с GitHub
// ---------------------------------------------------------------------------

/// Спрашивает GitHub о последнем релизе: есть ли обновление и что в нём.
///
/// Запрос идёт из ядра, а не из интерфейса: политика безопасности окна
/// (`connect-src`) наружу не пускает.
#[tauri::command]
pub async fn app_update_check() -> AppResult<update::UpdateInfo> {
    update::check().await
}

/// Скачивает установщик обновления и отдаёт путь к файлу.
#[tauri::command]
pub async fn app_update_download() -> AppResult<String> {
    let url = update::installer_url().await?;
    let path = update::download(&url).await?;
    Ok(util::path_str(&path))
}

/// Готовит установку: программа закроется, установщик запустится сам.
///
/// Установщик переписывает файлы программы, а программа их держит, пока
/// работает. Поэтому запускает его помощник — он ждёт, пока программа
/// закроется. Отменить подготовку можно командой `app_update_cancel`.
#[tauri::command]
pub async fn app_update_install(path: String) -> AppResult<()> {
    update::install(&PathBuf::from(path))
}

/// Отменяет подготовленную установку: установщик не запустится.
#[tauri::command]
pub async fn app_update_cancel() -> AppResult<()> {
    update::cancel();
    Ok(())
}

// ---------------------------------------------------------------------------
// Прямая передача
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    pub files: Vec<String>,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[tauri::command]
pub fn p2p_send(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    request: SendRequest,
) -> AppResult<p2p::SendTicket> {
    let id = request
        .session_id
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let cancel = registry.register(&id);

    let files: Vec<PathBuf> = request.files.iter().map(PathBuf::from).collect();
    let progress_app = app.clone();
    let finish_app = app.clone();
    let finish_id = id.clone();

    let handle = p2p::start_send(
        files,
        cancel,
        move |progress| {
            let _ = progress_app.emit("p2p://progress", &progress);
        },
        move |result| {
            // Задание отпускаем здесь: до этого запись жила в реестре вечно,
            // а реестр общий у всех передач.
            if let Some(registry) = finish_app.try_state::<JobRegistry>() {
                registry.release(&finish_id);
            }
            match result {
                Ok(done) => {
                    let _ = finish_app.emit(
                        "p2p://finished",
                        &serde_json::json!({ "sessionId": finish_id, "ok": true, "result": done }),
                    );
                }
                Err(error) => {
                    let _ = finish_app.emit(
                        "p2p://finished",
                        &serde_json::json!({
                            "sessionId": finish_id,
                            "ok": false,
                            "error": error.to_string()
                        }),
                    );
                }
            };
        },
    )?;

    Ok(handle.ticket)
}

#[tauri::command]
pub fn p2p_cancel(registry: State<'_, JobRegistry>, session_id: String) -> bool {
    registry.cancel(&session_id)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiveRequest {
    pub code: String,
    pub output_dir: String,
    #[serde(default)]
    pub direct_address: Option<String>,
    #[serde(default)]
    pub session_id: Option<String>,
}

#[tauri::command]
pub async fn p2p_receive(
    app: AppHandle,
    registry: State<'_, JobRegistry>,
    request: ReceiveRequest,
) -> AppResult<p2p::TransferResult> {
    let id = request
        .session_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let cancel = registry.register(&id);

    let result = blocking(move || {
        p2p::receive(
            &request.code,
            Path::new(&request.output_dir),
            request.direct_address.as_deref(),
            cancel,
            move |progress| {
                let _ = app.emit("p2p://progress", &progress);
            },
        )
    })
    .await;

    registry.release(&id);
    result
}

// ---------------------------------------------------------------------------
// Оцифровка документов
// ---------------------------------------------------------------------------

/// Дескриптор главного окна — нужен диалогам WIA, чтобы они открывались поверх
/// приложения, а не потерялись за ним.
///
/// На платформах без Windows функция возвращает ноль, и драйвер всё равно
/// откажет с внятным сообщением.
#[allow(unused_variables)]
fn window_handle(window: &tauri::Window) -> isize {
    #[cfg(windows)]
    {
        window.hwnd().map(|h| h.0 as isize).unwrap_or(0)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Опрашивает обе ветви сканирования — WIA и TWAIN — и отдаёт общий список.
#[tauri::command]
pub async fn scanner_support(window: tauri::Window) -> AppResult<scan::ScannerSupport> {
    let handle = window_handle(&window);
    blocking(move || Ok(scan::support(handle))).await
}

/// Спрашивает устройство, что оно умеет: разрешения, цветность, податчик.
#[tauri::command]
pub async fn scanner_capabilities(
    window: tauri::Window,
    device_id: Option<String>,
) -> AppResult<scan::ScannerCapabilities> {
    let handle = window_handle(&window);
    blocking(move || scan::capabilities(device_id.as_deref(), handle)).await
}

#[tauri::command]
pub async fn scanner_select_device(
    window: tauri::Window,
    backend: Option<scan::Backend>,
) -> AppResult<Option<String>> {
    let handle = window_handle(&window);
    let backend = backend.unwrap_or(scan::Backend::Wia);
    blocking(move || scan::select_device(backend, handle)).await
}

/// Идентификатор задания сканирования в реестре отмены.
///
/// Он один на всё приложение намеренно: сканер — устройство единоличное, и
/// два задания одновременно к нему всё равно не пустить.
const SCAN_JOB: &str = "scan";

/// Сканирует по заданию, сообщая о ходе работы событием `scan://progress`.
#[tauri::command]
pub async fn scan_start(
    app: AppHandle,
    window: tauri::Window,
    jobs: State<'_, JobRegistry>,
    request: scan::ScanRequest,
) -> AppResult<scan::ScanReport> {
    let handle = window_handle(&window);
    let cancel = jobs.register(SCAN_JOB);

    let emitter = app.clone();
    let progress: scan::Progress = Arc::new(move |update: scan::ScanProgress| {
        let _ = emitter.emit("scan://progress", &update);
    });

    let outcome = blocking(move || scan::scan(&request, handle, progress, cancel)).await;
    jobs.release(SCAN_JOB);
    outcome
}

/// Просит остановить сканирование.
///
/// Останавливаемся не сразу: прервать передачу можно только между листами или
/// изнутри обратного вызова драйвера. Насильно завершать поток нельзя — служба
/// получения изображений останется в разобранном состоянии до перезапуска.
#[tauri::command]
pub async fn scan_cancel(jobs: State<'_, JobRegistry>) -> AppResult<bool> {
    Ok(jobs.cancel(SCAN_JOB))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub files: Vec<String>,
    pub folder: String,
}

/// Запускает сканирование штатным диалогом Windows.
///
/// Диалог модальный и рисует собственное окно, поэтому выполняется в фоновом
/// потоке: иначе на время сканирования замерло бы всё приложение.
#[tauri::command]
pub async fn scan_documents(
    window: tauri::Window,
    device_id: Option<String>,
    output_dir: Option<String>,
) -> AppResult<ScanResult> {
    let handle = window_handle(&window);
    blocking(move || {
        let folder = match optional_path(&output_dir) {
            Some(dir) => dir,
            // Без явной папки складываем во временную: снимки всё равно пойдут
            // в обработку, а итог пользователь сохранит сам.
            None => util::scratch_dir("scan")?,
        };
        let files = scan::scan_to_folder(
            device_id.as_deref().filter(|s| !s.is_empty()),
            &folder,
            "Скан",
            handle,
        )?;
        Ok(ScanResult {
            files: files.iter().map(|p| util::path_str(p)).collect(),
            folder: util::path_str(&folder),
        })
    })
    .await
}

/// Разбирает снимок: ищет углы листа и оценивает пригодность для распознавания.
#[tauri::command]
pub async fn analyse_scan(
    path: String,
    preview_side: Option<u32>,
    mode: Option<scan::detect::DetectMode>,
) -> AppResult<scan::session::PageAnalysis> {
    // Режим приходит из окна, а не хранится здесь: он меняется человеком в
    // настройках сканера и обязан действовать со следующего же снимка, без
    // перезапуска. Пустое значение — «Умный», как и `Default`.
    let mode = mode.unwrap_or_default();
    blocking(move || {
        scan::session::analyse(&path_of(&path), preview_side.unwrap_or(900), mode)
    })
    .await
}

/// Определяет, на сколько четвертей оборота повёрнут лист.
///
/// Вынесено из разбора снимка отдельной командой намеренно: второй шаг здесь
/// — распознавание, и платить за него на каждой странице, когда автовращение
/// выключено, незачем.
#[tauri::command]
pub async fn detect_scan_orientation(path: String) -> AppResult<scan::orient::Orientation> {
    blocking(move || scan::orient::detect_for_path(&path_of(&path))).await
}

/// Увеличенная копия снимка для лупы и зума в редакторе границ.
#[tauri::command]
pub async fn scan_zoom_image(path: String, max_side: Option<u32>) -> AppResult<String> {
    blocking(move || scan::session::zoom_image(&path_of(&path), max_side.unwrap_or(2400))).await
}

/// Снимок с фильтром в геометрии редактора границ — для шторки сравнения.
///
/// Параметры фильтра приходят те же, что и в предпросмотр: шторка «до / после»
/// обязана показывать ровно тот результат, который уедет в документ, — иначе
/// человек сравнивает две разные обработки.
#[tauri::command]
pub async fn scan_filtered_frame(
    path: String,
    filter: scan::enhance::ScanFilter,
    quad: Option<scan::geometry::Quad>,
    max_side: Option<u32>,
    options: Option<scan::session::ProcessOptions>,
) -> AppResult<scan::session::FilteredFrame> {
    blocking(move || {
        scan::session::filtered_frame(
            &path_of(&path),
            filter,
            quad,
            max_side.unwrap_or(1600),
            options,
        )
    })
    .await
}

/// Притягивает угол, поставленный вручную, к ближайшему краю листа.
#[tauri::command]
pub async fn snap_scan_corner(
    source: String,
    point: scan::geometry::Point,
    radius: Option<u32>,
) -> AppResult<scan::geometry::Point> {
    blocking(move || scan::session::snap_corner(&path_of(&source), point, radius)).await
}

#[tauri::command]
pub async fn preview_scan_page(
    page: scan::session::ScanPage,
    options: Option<scan::session::ProcessOptions>,
    max_side: Option<u32>,
) -> AppResult<scan::session::PagePreview> {
    blocking(move || {
        scan::session::preview(
            &page,
            &options.unwrap_or_default(),
            max_side.unwrap_or(700),
        )
    })
    .await
}

#[tauri::command]
pub async fn export_scan_pdf(
    pages: Vec<scan::session::ScanPage>,
    options: Option<scan::session::ExportOptions>,
    output: String,
) -> AppResult<OpOutcome> {
    blocking(move || {
        scan::session::export_pdf(&pages, &options.unwrap_or_default(), &path_of(&output))
    })
    .await
}

#[tauri::command]
pub async fn export_scan_images(
    pages: Vec<scan::session::ScanPage>,
    options: Option<scan::session::ExportOptions>,
    output_dir: String,
    format: Option<String>,
) -> AppResult<OpOutcome> {
    blocking(move || {
        scan::session::export_images(
            &pages,
            &options.unwrap_or_default(),
            &path_of(&output_dir),
            format.as_deref().unwrap_or("jpeg"),
        )
    })
    .await
}

// ---------------------------------------------------------------------------
// Работа с файловой системой
// ---------------------------------------------------------------------------

/// Файлы, которые ядро ждёт, чтобы открыть их.
///
/// Кладут их сюда из двух мест: аргументы запуска (`marinpdf.exe файл.pdf`) и
/// вторая копия приложения — плагин «один экземпляр» отдаёт ей свои
/// аргументы, когда Windows открывает несколько файлов разом.
///
/// Отдаёт очередь целиком и очищает её: забрать — значит открыть.
///
/// Забирает интерфейс сам, когда готов, а не по событию: файлы могут прийти
/// раньше, чем интерфейс на событие подпишется (программа грузится секунды),
/// и событие ушло бы в пустоту вместе с файлом. Очередь этот момент
/// переживает.
#[tauri::command]
pub fn take_open_files() -> Vec<String> {
    opening::take()
}

/// Показывает файл в проводнике.
///
/// ## Почему здесь нет `explorer.exe /select,…`
///
/// Так было — и так не работало. `Command::arg` на Windows берёт аргумент в
/// кавычки, если внутри есть пробел, и командная строка получается вида
/// `explorer.exe "/select,C:\Мои файлы\стр_01.png"`. Проводник разбирает её как
/// **один** неизвестный ему параметр: ключа `/select` он в такой строке уже не
/// видит. Ошибки при этом нет, код возврата нулевой — окно просто открывается
/// не то: проводник показывает каталог по умолчанию, «Документы». Снаружи это
/// выглядит так, будто приложение сохранило файл не туда, куда просили.
///
/// Кавычки проводнику нужны вокруг **пути**, а не вокруг всего ключа, и собрать
/// такую строку через `Command` нельзя: он экранирует по своим правилам и о
/// требованиях explorer не знает. Поэтому командной строки здесь больше нет —
/// `reveal_item_in_dir` из уже подключённого `tauri-plugin-opener` дёргает
/// системный API напрямую (`SHOpenFolderAndSelectItems` на Windows, Finder на
/// macOS, файловый менеджер через DBus на Linux). Пробелы, кириллица и прочее
/// экранирование перестают существовать как класс задач, а три ветки `cfg`
/// схлопываются в одну строку.
#[tauri::command]
pub fn reveal_in_explorer(path: String) -> AppResult<()> {
    let target = path_of(&path);
    if !target.exists() {
        return Err(AppError::msg("Файл не найден"));
    }
    tauri_plugin_opener::reveal_item_in_dir(&target)
        .map_err(|e| AppError::msg(format!("Не удалось показать файл в проводнике: {e}")))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStat {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub exists: bool,
    pub kind: convert_to::SourceKind,
}

#[tauri::command]
pub fn file_stat(path: String) -> FileStat {
    let target = path_of(&path);
    FileStat {
        name: target
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        size_bytes: util::file_size(&target),
        exists: target.exists(),
        kind: convert_to::classify(&target),
        path,
    }
}

/// Предлагаемое имя для результата — интерфейс подставляет его в диалог
/// сохранения, чтобы пользователь не придумывал имя сам.
///
/// Исходник во временной папке (черновик правки, снимок сканера) даёт
/// предложение в папке «Документы», а не рядом с собой — почему, у
/// `util::suggest_output_path`.
#[tauri::command]
pub fn suggest_output(app: AppHandle, source: String, suffix: String, extension: String) -> String {
    use tauri::Manager as _;
    let documents = app.path().document_dir().ok();
    util::path_str(&util::suggest_output_path(&path_of(&source), &suffix, &extension, documents.as_deref()))
}

/// Вкладка встала на этот файл: лежит ли он во временной папке приложения.
///
/// Так интерфейс узнаёт документ, у которого нет своего места на диске, хотя
/// открыт он как обычный файл: скан, записанный туда, куда указывал диалог,
/// или черновик, открытый из проводника. Такой документ закрывается с
/// вопросом, а «Сохранить» спрашивает имя. Где временная папка, знает ядро, а
/// не интерфейс: строкой путь не сравнить — короткие имена 8.3, `..`, точки
/// соединения.
///
/// Это не справка: временному файлу ответ заодно продлевает срок — его сутки
/// считаются с последнего открытия, а не с создания (`util::claim_scratch`).
/// Поэтому зовут при открытии и после записи.
#[tauri::command]
pub async fn claim_scratch_file(path: String) -> AppResult<bool> {
    blocking(move || Ok(util::claim_scratch(&path_of(&path)))).await
}

/// Свежий путь во временном каталоге — под правку открытого документа.
///
/// Операции над страницами (поворот, удаление, перестановка) всегда пишут
/// новый файл: `lopdf` пересобирает документ целиком, и писать поверх
/// открытого оригинала нельзя — он ещё нужен как источник. Поэтому результат
/// ложится сюда, а пользователь потом решает, сохранять его на место
/// оригинала или отдельно.
///
/// Класть черновики рядом с оригиналом нельзя: пользователь правит страницы
/// десятками, и его папка за минуту зарастала бы файлами «…-повёрнуто (3).pdf».
#[tauri::command]
pub fn scratch_document(name: String, extension: String) -> AppResult<String> {
    let dir = util::scratch_dir("edit")?;
    let stem = util::sanitize_file_stem(&name);
    let stem = if stem.is_empty() { "документ".to_string() } else { stem };
    let ext = extension.trim_start_matches('.');
    let ext = if ext.is_empty() { "pdf" } else { ext };
    Ok(util::path_str(&dir.join(format!("{stem}.{ext}"))))
}

/// Удаляет черновики, которые документу больше не нужны: выпали из истории
/// правок, остались после «Сохранить» или закрытия вкладки.
///
/// Интерфейс шлёт всё подряд, включая путь к файлу пользователя, — ядро само
/// удаляет только то, что лежит в его временной папке (`util::discard_drafts`).
#[tauri::command]
pub async fn discard_drafts(paths: Vec<String>) -> AppResult<usize> {
    blocking(move || {
        let paths: Vec<PathBuf> = paths.iter().map(|path| path_of(path)).collect();
        Ok(util::discard_drafts(&paths))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Задание, зарегистрированное в реестре, останавливается через реестр, а
    /// после `release` его флага больше нет.
    #[test]
    fn зарегистрированное_задание_отменяется_и_освобождается() {
        let registry = JobRegistry::default();
        let flag = registry.register("задание-1");
        assert!(!flag.load(Ordering::Relaxed), "новое задание не остановлено");

        assert!(registry.cancel("задание-1"), "задание не найдено");
        assert!(flag.load(Ordering::Relaxed), "флаг не взведён");

        registry.release("задание-1");
        assert!(
            !registry.cancel("задание-1"),
            "после release флага в реестре нет"
        );
        assert!(registry.flags.lock().expect("замок").is_empty());
    }

    /// Ход работы несёт номер задания: по нему панель отличает свой ход от
    /// чужого, как у распознавания.
    #[test]
    fn ход_работы_несёт_номер_задания() {
        let progress = progress::OpProgress::new(
            "compress",
            "страниц",
            progress::Step::Page {
                done: 1,
                total: 3,
                page: 1,
            },
        )
        .with_job("задание-1");
        let json = serde_json::to_value(&progress).expect("сериализация");
        assert_eq!(json["jobId"], "задание-1");
        assert_eq!(json["op"], "compress");
        assert_eq!(json["page"], 1);
    }
}
