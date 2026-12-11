//! Протокол `pdfpage://` — страницы документа приходят в браузер картинками.
//!
//! ## Зачем он понадобился
//!
//! Растр страницы раньше возвращала обычная команда: ядро кодировало PNG в
//! base64, складывало в JSON и отдавало через IPC строкой, а фронтенд ставил
//! эту строку в `<img src="data:image/png;base64,…">`. Дорога длинная, и вся
//! она — через память.
//!
//! Посчитано на упаковщике (синтетический лист A4, замеры в
//! `scratchpad/pngbench`): PNG страницы в 300 dpi — единицы мегабайт, base64
//! от него на треть больше, а в куче браузера эта строка лежит в UTF-16, то
//! есть **вдвое** от base64. На каждую страницу выходило четыре-пять копий
//! одного и того же растра: буфер PDFium, PNG, base64-строка в Rust, она же в
//! JS, и наконец разобранная картинка во внутреннем кэше браузера. Кэш
//! просмотрщика держал двадцать четыре такие строки.
//!
//! Здесь байты идут коротко: ядро отдаёт PNG как есть, WebView2 кладёт его в
//! свой кэш картинок, а в куче JS остаётся строка адреса. Ни base64, ни JSON,
//! ни разбора на стороне интерфейса.
//!
//! ## Адреса
//!
//! ```text
//! pdfpage://localhost/page/<пропуск>/<номер>?dpi=150
//! pdfpage://localhost/thumb/<пропуск>/<номер>?max=200
//! pdfpage://localhost/region/<пропуск>/<номер>?x=&y=&w=&h=[&dpi=]
//! ```
//!
//! На Windows тот же адрес выглядит как `http://pdfpage.localhost/…`:
//! WebView2 не умеет нестандартные схемы, и `wry` подменяет их таким видом
//! (`custom_protocol_workaround.rs`). Обработчику приходит уже приведённый
//! обратно адрес, поэтому здесь разницы нет, а вот интерфейсу собирать адрес
//! руками нельзя — он берёт начало у `convertFileSrc`.
//!
//! ## Пропуск вместо пути
//!
//! В адресе стоит не путь к файлу, а разовый пропуск. Причин две.
//!
//! Первая — пароль. Документ может быть зашифрован, и гнать пароль в адресе
//! картинки нельзя ни под каким видом.
//!
//! Вторая — кэш. Пропуск новый на каждую выдачу, а правка «на месте» выдачу
//! повторяет. Значит после поворота, обрезки или цензуры **все** адреса
//! страниц меняются сами собой, и показать старую картинку браузеру просто
//! неоткуда. Возиться со счётчиками версий и заголовками `ETag` не приходится.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, Runtime, UriSchemeContext, UriSchemeResponder};

use crate::error::{AppError, AppResult};
use crate::ops::tables::{ExtractedTable, TableOptions};
use crate::ops::{info, search, BoxRect};
use crate::pdfium_engine;

/// Имя схемы. Должно совпадать с тем, что стоит в `img-src` политики
/// безопасности (`tauri.conf.json`) и в `api/pages.ts`.
pub const SCHEME: &str = "pdfpage";

/// Потолок кэша готовых картинок.
///
/// Кэш лежит здесь, а не в браузере, и это осознанный выбор — см. `no-store`
/// в [`reply`].
const CACHE_BUDGET: usize = 64 * 1024 * 1024;

/// Сколько страниц одного документа держим в кэше.
///
/// Общий потолок в 64 МБ — это потолок на все документы сразу, а открытых
/// вкладок бывает несколько: одна тяжёлая книга вытесняла бы картинки
/// соседней. Поэтому у каждого документа своя очередь страниц, и всё, что
/// старше последних, уходит.
const DOCUMENT_PAGES: usize = 200;

/// Потолок кэша текстовых слоёв.
const TEXT_BUDGET: usize = 32 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Реестр документов
// ---------------------------------------------------------------------------

/// Документ, к которому выдан пропуск.
struct Entry {
    path: PathBuf,
    password: Option<String>,
}

/// Кто какой пропуск держит.
///
/// Владелец — это вкладка интерфейса (`doc.id`). Выдавая владельцу новый
/// пропуск, старый гасим здесь же: интерфейсу не приходится помнить прошлый
/// и отзывать его отдельным вызовом, а значит нет и случая, когда он забыл.
#[derive(Default)]
pub struct Sources {
    inner: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    by_token: HashMap<String, Arc<Entry>>,
    by_owner: HashMap<String, String>,
}

impl Sources {
    /// Выдаёт владельцу пропуск к документу, отзывая его предыдущий.
    pub fn grant(&self, owner: &str, path: PathBuf, password: Option<String>) -> String {
        let token = uuid::Uuid::new_v4().simple().to_string();
        let stale = {
            let Ok(mut registry) = self.inner.lock() else {
                return token;
            };
            let previous = registry.by_owner.insert(owner.to_string(), token.clone());
            let entry = previous
                .as_ref()
                .and_then(|old| registry.by_token.remove(old));
            registry
                .by_token
                .insert(token.clone(), Arc::new(Entry { path, password }));
            match (previous, entry) {
                (Some(old), Some(entry)) => Some((old, entry)),
                _ => None,
            }
        };
        if let Some((old, entry)) = &stale {
            cache().forget(old);
            page_cache().forget(old);
            forget_viewport(old);
            forget_search(old);
            self.release_document(&entry.path);
        }
        token
    }

    /// Меняет файл под уже выданным пропуском — сам пропуск остаётся прежним.
    ///
    /// Правка «на месте» пишет новый файл, и раньше это означало новый пропуск,
    /// а с ним — новые адреса **всех** страниц: просмотрщик заново растеризовывал
    /// каждый видимый лист, эскиз и текстовый слой. Сама запись в файл занимает
    /// десятки миллисекунд, а перерисовка — секунды.
    ///
    /// Теперь пропуск не меняется, и адреса страниц, которых правка не касалась,
    /// остаются прежними: их картинки лежат в кэше и приходят сразу. Из кэша
    /// выбрасываются только перечисленные страницы (пусто — все), а интерфейс
    /// меняет им номер в адресе, чтобы браузер не показал прежнюю картинку.
    ///
    /// `None` — пропуска у владельца нет вовсе: тогда вызывающий выдаёт новый.
    pub fn repoint(
        &self,
        owner: &str,
        path: PathBuf,
        password: Option<String>,
        pages: Option<Vec<u32>>,
    ) -> Option<String> {
        let (token, previous) = {
            let mut registry = self.inner.lock().ok()?;
            let token = registry.by_owner.get(owner)?.clone();
            let previous = registry
                .by_token
                .insert(token.clone(), Arc::new(Entry { path, password }))?;
            (token, previous)
        };
        match pages {
            Some(pages) if !pages.is_empty() => {
                cache().forget_pages(&token, &pages);
                page_cache().forget_pages(&token, &pages);
            }
            _ => {
                cache().forget(&token);
                page_cache().forget(&token);
            }
        }
        // Находки поиска посчитаны по прежнему файлу.
        forget_search(&token);
        // Разобранный прежний файл больше никем не держится — освобождаем память.
        self.release_document(&previous.path);
        Some(token)
    }

    /// Забирает пропуск — вкладку закрыли.
    pub fn revoke(&self, owner: &str) {
        let stale = {
            let Ok(mut registry) = self.inner.lock() else {
                return;
            };
            let previous = registry.by_owner.remove(owner);
            let entry = previous
                .as_ref()
                .and_then(|old| registry.by_token.remove(old));
            match (previous, entry) {
                (Some(old), Some(entry)) => Some((old, entry)),
                _ => None,
            }
        };
        if let Some((old, entry)) = &stale {
            cache().forget(old);
            page_cache().forget(old);
            forget_viewport(old);
            forget_search(old);
            // Вкладку закрыли — разобранный документ больше не нужен.
            self.release_document(&entry.path);
        }
    }

    /// Выбрасывает разобранный документ из кэша, если его больше никто не держит.
    ///
    /// Одна и та же книга может быть открыта в двух вкладках: пока хоть одна
    /// жива, разобранная копия остаётся в кэше.
    fn release_document(&self, path: &Path) {
        let held = self
            .inner
            .lock()
            .map(|registry| registry.by_token.values().any(|entry| entry.path == path))
            .unwrap_or(true);
        if !held {
            crate::doccache::release(path);
        }
    }

    fn lookup(&self, token: &str) -> Option<Arc<Entry>> {
        self.inner.lock().ok()?.by_token.get(token).cloned()
    }
}

// ---------------------------------------------------------------------------
// Кэш готовых картинок
// ---------------------------------------------------------------------------

/// Готовая картинка вместе с тем, что о ней надо сообщить заголовками.
#[derive(Clone)]
struct Shot {
    bytes: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    dpi: u32,
}

impl Shot {
    fn weight(&self) -> usize {
        self.bytes.len()
    }
}

#[derive(Default)]
struct Cache {
    inner: Mutex<CacheInner>,
}

#[derive(Default)]
struct CacheInner {
    /// Порядок появления — по нему вытесняем.
    order: VecDeque<String>,
    items: HashMap<String, Shot>,
    total: usize,
    /// Страницы каждого документа: по ним вытесняется всё, что старше
    /// последних [`DOCUMENT_PAGES`].
    pages: HashMap<String, DocumentPages>,
}

/// Страницы одного документа в кэше.
#[derive(Default)]
struct DocumentPages {
    /// Страницы в порядке первого появления.
    order: VecDeque<u32>,
    /// Ключи каждой страницы: у листа их несколько — картинка, эскиз, снимок.
    keys: HashMap<u32, Vec<String>>,
}

/// Документ и страница из ключа кэша: «{token}/page/{page}/{dpi}».
fn parts(key: &str) -> (&str, u32) {
    let mut pieces = key.split('/');
    let document = pieces.next().unwrap_or("");
    let _kind = pieces.next();
    let page = pieces.next().and_then(|page| page.parse().ok()).unwrap_or(0);
    (document, page)
}

impl Cache {
    fn get(&self, key: &str) -> Option<Shot> {
        self.inner.lock().ok()?.items.get(key).cloned()
    }

    fn put(&self, key: String, shot: Shot) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        // Одна картинка крупнее всего бюджета кэш бы опустошила и всё равно не
        // поместилась — такую просто не берём.
        if shot.weight() > CACHE_BUDGET {
            return;
        }
        if let Some(previous) = inner.items.insert(key.clone(), shot.clone()) {
            inner.total -= previous.weight();
            inner.order.retain(|item| item != &key);
        }
        inner.total += shot.weight();
        inner.order.push_back(key.clone());

        // Своя очередь документа: всё, что старше последних страниц, уходит.
        let (document, page) = parts(&key);
        let mut evicted: Vec<String> = Vec::new();
        {
            let pages = inner.pages.entry(document.to_string()).or_default();
            let is_new = !pages.keys.contains_key(&page);
            pages.keys.entry(page).or_default().push(key);
            if is_new {
                pages.order.push_back(page);
            }
            while pages.order.len() > DOCUMENT_PAGES {
                let Some(oldest) = pages.order.pop_front() else {
                    break;
                };
                if let Some(keys) = pages.keys.remove(&oldest) {
                    evicted.extend(keys);
                }
            }
        }
        for key in evicted {
            if let Some(dropped) = inner.items.remove(&key) {
                inner.total -= dropped.weight();
            }
            inner.order.retain(|item| item != &key);
        }

        while inner.total > CACHE_BUDGET {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(dropped) = inner.items.remove(&oldest) {
                inner.total -= dropped.weight();
            }
        }
    }

    /// Выбрасывает всё, что относится к отозванному пропуску.
    fn forget(&self, token: &str) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let prefix = format!("{token}/");
        let doomed: Vec<String> = inner
            .items
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect();
        for key in doomed {
            if let Some(dropped) = inner.items.remove(&key) {
                inner.total -= dropped.weight();
            }
            inner.order.retain(|item| item != &key);
        }
        inner.pages.remove(token);
    }

    /// Выбрасывает картинки перечисленных страниц: файл под пропуском сменился,
    /// и эти страницы в нём уже другие. Остальные страницы остаются в кэше —
    /// правка их не трогала, и перерисовывать их незачем.
    fn forget_pages(&self, token: &str, pages: &[u32]) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let doomed: Vec<String> = inner
            .items
            .keys()
            .filter(|key| {
                let (document, page) = parts(key);
                document == token && pages.contains(&page)
            })
            .cloned()
            .collect();
        for key in doomed {
            if let Some(dropped) = inner.items.remove(&key) {
                inner.total -= dropped.weight();
            }
            inner.order.retain(|item| item != &key);
        }
        if let Some(document) = inner.pages.get_mut(token) {
            for page in pages {
                document.keys.remove(page);
                document.order.retain(|item| item != page);
            }
        }
    }
}

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::default)
}

// ---------------------------------------------------------------------------
// Кэш текстовых слоёв
// ---------------------------------------------------------------------------

/// Текстовый слой страницы: слова с координатами.
///
/// Слой — это несколько килобайт JSON, а браузер просит его заново при
/// каждом изменении зума и при каждом движении мыши по листу. Раньше слой
/// каждый раз перечитывался из PDFium: на книге в четыре тысячи страниц это
/// десятки тысяч выборок текста, и зум «подтормаживал».
/// Кэш текстовых слоёв.
///
/// Слой — это несколько килобайт JSON, а браузер просит его заново при
/// каждом изменении зума и при каждом движении мыши по листу. Раньше слой
/// каждый раз перечитывался из PDFium: на книге в четыре тысячи страниц это
/// десятки тысяч выборок текста, и зум «подтормаживал».
///
/// Ключ — «{token}/kind/{page}».
#[derive(Default)]
struct PageCache {
    inner: Mutex<PageCacheInner>,
}

#[derive(Default)]
struct PageCacheInner {
    /// Слои по ключу «{token}/{kind}/{page}».
    items: HashMap<String, Arc<String>>,
    /// Порядок появления — по нему вытесняем.
    order: VecDeque<String>,
    total: usize,
    /// Страницы по документам: у каждого документа своя очередь.
    pages: HashMap<String, VecDeque<u32>>,
}

impl PageCache {
    /// Готовый слой страницы.
    fn get(&self, token: &str, kind: &str, page: u32) -> Option<Arc<String>> {
        let key = format!("{token}/{kind}/{page}");
        self.inner.lock().ok()?.items.get(&key).cloned()
    }

    /// Кладёт слой в кэш.
    fn put(&self, token: &str, kind: &str, page: u32, json: Arc<String>) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let key = format!("{token}/{kind}/{page}");
        if let Some(previous) = inner.items.insert(key.clone(), json.clone()) {
            inner.total -= previous.len();
            inner.order.retain(|item| item != &key);
        }
        inner.total += json.len();
        inner.order.push_back(key.clone());

        // Своя очередь документа: слой дальних страниц больше не нужен.
        let mut evicted: Vec<u32> = Vec::new();
        {
            let queue = inner.pages.entry(token.to_string()).or_default();
            if !queue.contains(&page) {
                queue.push_back(page);
            }
            while queue.len() > DOCUMENT_PAGES {
                let Some(oldest) = queue.pop_front() else {
                    break;
                };
                evicted.push(oldest);
            }
        }
        for page in evicted {
            let key = format!("{token}/{kind}/{page}");
            if let Some(previous) = inner.items.remove(&key) {
                inner.total -= previous.len();
            }
            inner.order.retain(|item| item != &key);
        }

        while inner.total > TEXT_BUDGET {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(previous) = inner.items.remove(&oldest) {
                inner.total -= previous.len();
            }
        }
    }

    /// Забывает документ: его пропуск отозван.
    fn forget(&self, token: &str) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let prefix = format!("{token}/");
        let doomed: Vec<String> = inner
            .items
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect();
        for key in doomed {
            if let Some(previous) = inner.items.remove(&key) {
                inner.total -= previous.len();
            }
            inner.order.retain(|item| item != &key);
        }
        inner.pages.remove(token);
    }

    /// Забывает слои перечисленных страниц: файл под пропуском сменился, и
    /// слова на этих страницах могут стоять уже иначе.
    fn forget_pages(&self, token: &str, pages: &[u32]) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        for page in pages {
            let key = format!("{token}/text/{page}");
            if let Some(previous) = inner.items.remove(&key) {
                inner.total -= previous.len();
            }
            inner.order.retain(|item| item != &key);
            if let Some(queue) = inner.pages.get_mut(token) {
                queue.retain(|item| item != page);
            }
        }
    }
}

fn page_cache() -> &'static PageCache {
    static PAGE: OnceLock<PageCache> = OnceLock::new();
    PAGE.get_or_init(PageCache::default)
}

// ---------------------------------------------------------------------------
// Очередь отрисовки
// ---------------------------------------------------------------------------

/// Задание очереди: что нарисовать и кому отдать ответ.
///
/// Не замыкание, а структура: потоку отрисовки нужно знать, из какого
/// документа рисовать. Соседние страницы одной книги открываются **один
/// раз**, а не по разу на картинку: открытие файла стоит дороже, чем сама
/// отрисовка (замер — `columns_probe::open_versus_render`).
///
/// Признак «дошла ли очередь до задания» больше не нужен: отказ оформляет
/// сам поток, когда очередь переполнена.
struct Job {
    /// Документ, из которого рисуем.
    entry: Arc<Entry>,
    /// Что именно рисуем.
    task: Task,
    /// Пропуск документа: по нему очередь узнаёт, что сейчас на экране.
    token: String,
    /// Номер страницы: по нему очередь решает, что рисовать первым.
    page: u32,
    /// Ключ кэша; у снимка области его нет — он разовый.
    key: Option<String>,
    /// Ответ: картинка или отказ.
    respond: Box<dyn FnOnce(Reply) + Send + 'static>,
}

impl Job {
    /// Отказ: очередь переполнена.
    ///
    /// Ответ нужен в любом случае: без него WebView2 будет ждать картинку
    /// вечно, и страница останется пустой до конца просмотра.
    fn decline(self) {
        (self.respond)(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "Очередь отрисовки переполнена",
        ));
    }
}

/// Сколько запросов держим в ожидании.
///
/// Всё, что не поместилось, получает отказ — см. [`Queue::push`].
///
/// Потолок считается от книги: на книжном листе страницы мельче, и в окно
/// их входит втрое больше, чем у листа A4. При потолке в 32 запроса очередь
/// переполнялась уже на открытой книге, и лучшие страницы — те, что человек
/// видит, — получали отказ и оставались пустыми до конца просмотра.
const QUEUE_DEPTH: usize = 128;

/// Сколько документ лежит открытым после последней картинки.
///
/// Очередь пустеет мгновенно, а следующая порция приходит через мгновение
/// же: открыть документ на книге в четыре тысячи страниц стоит дорого —
/// движок строит индекс страниц заново, и на последних страницах это сотня
/// с лишним миллисекунд на каждое открытие.
///
/// Дольше нельзя: пока документ открыт, он держит замок движка, и печать или
/// распознавание в это время не войдут.
const DOCUMENT_IDLE: std::time::Duration = std::time::Duration::from_millis(500);

/// Какие страницы сейчас на экране: по пропуску.
///
/// Знание приходит из интерфейса: он и так знает, что видно, иначе он сам
/// не рисует эти листы. Без него очередь решает по порядку запросов, а
/// браузер просит картинки в порядке документа, — и на книге первым
/// отрисовывался бы последний лист, а тот, что человек видит, — последним.
static VIEWPORT: OnceLock<Mutex<HashMap<String, (u32, u32)>>> = OnceLock::new();

fn viewport() -> &'static Mutex<HashMap<String, (u32, u32)>> {
    VIEWPORT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Запоминает видимый диапазон страниц документа.
pub fn set_viewport(token: &str, from: u32, to: u32) {
    let Ok(mut map) = viewport().lock() else {
        return;
    };
    if from == 0 || to < from {
        map.remove(token);
        return;
    }
    map.insert(token.to_string(), (from, to));
}

/// Забывает документ: его пропуск отозван.
pub fn forget_viewport(token: &str) {
    let Ok(mut map) = viewport().lock() else {
        return;
    };
    map.remove(token);
}

/// Видимый диапазон документа, если его знают.
fn viewport_of(token: &str) -> Option<(u32, u32)> {
    viewport().lock().ok()?.get(token).copied()
}

/// Выбирает следующее задание из очереди.
///
/// Сначала — то, что человек видит сейчас, и внутри этого диапазона — с
/// начала: браузер просит картинки в порядке документа, и верхний лист на
/// экране приходит в очередь первым. Всё, что вне диапазона, — это запас
/// впереди и хвост от быстрой прокрутки; такой хвост разбирается с конца,
/// как и раньше: он уже не нужен.
fn pick(pending: &mut VecDeque<Job>, range: Option<(u32, u32)>) -> Option<Job> {
    if let Some((from, to)) = range {
        if let Some(index) = pending.iter().position(|job| job.page >= from && job.page <= to) {
            return pending.remove(index);
        }
    }
    pending.pop_back()
}

/// Очередь отрисовки: один поток и порядок «последний пришёл — первый ушёл».
///
/// Поток один, потому что PDFium однопоточен: любые два запроса всё равно
/// встали бы в очередь на его замке (см. `pdfium_engine`). Отдельный поток
/// вместо пула блокирующих задач нужен по другой причине — обработчик
/// протокола WebView2 зовёт **в потоке окна**, и рисовать прямо там значило бы
/// подвесить интерфейс на всё время растеризации. А пул `spawn_blocking` при
/// быстрой прокрутке развёл бы десятки потоков, каждый из которых только и
/// делал бы, что ждал один и тот же замок.
///
/// А вот порядок — не общепринятый, и на то есть причина. Браузер просит
/// картинку, когда страница подъезжает к окну, но **не отменяет** запрос,
/// когда она уезжает: обработчику об этом узнать неоткуда. При быстром
/// пролистывании набегает хвост запросов на страницы, которых на экране уже
/// нет, и при честной очереди человек ждал бы, пока разгребётся весь хвост,
/// глядя на пустые листы. Разбирая очередь с конца, мы рисуем сначала то, на
/// что человек смотрит сейчас; отставшее подтянется следом.
struct Queue {
    pending: Arc<Mutex<VecDeque<Job>>>,
    arrived: Arc<Condvar>,
}

impl Queue {
    fn push(&self, job: Job) {
        let Ok(mut pending) = self.pending.lock() else {
            job.decline();
            return;
        };
        // Потолок нужен из-за тех же неотменяемых запросов: без него хвост
        // растёт быстрее, чем разгребается. Выбрасываем самое старое — оно же
        // и самое ненужное: при разборе с конца всё, что видно на экране,
        // стоит ближе к концу.
        let mut declined: Vec<Job> = Vec::new();
        while pending.len() >= QUEUE_DEPTH {
            if let Some(stale) = pending.pop_front() {
                declined.push(stale);
            }
        }
        pending.push_back(job);
        self.arrived.notify_one();
        drop(pending);

        // Отказ оформляем за замком: ответ собирается мгновенно, но держать
        // на нём очередь незачем.
        for stale in declined {
            stale.decline();
        }
    }
}

fn queue() -> &'static Queue {
    static QUEUE: OnceLock<Queue> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let pending: Arc<Mutex<VecDeque<Job>>> = Arc::new(Mutex::new(VecDeque::new()));
        let arrived = Arc::new(Condvar::new());

        let (theirs, wake) = (pending.clone(), arrived.clone());
        std::thread::Builder::new()
            .name("marinpdf-pages".into())
            .spawn(move || {
                // Документ держим между заданиями, пока очередь не пуста:
                // соседние страницы одной книги открывались заново каждая, а
                // открытие стоит дороже отрисовки.
                let mut open: Option<OpenDocument> = None;
                loop {
                    let job = {
                        let Ok(mut waiting) = theirs.lock() else { return };
                        loop {
                            // Видимый диапазон — по документу, которому
                            // принадлежит очередь. Задание в очереди одно и то
                            // же: это страницы одного открытого документа.
                            let range = waiting
                                .back()
                                .and_then(|job| viewport_of(&job.token));
                            if let Some(job) = pick(&mut waiting, range) {
                                break job;
                            }
                            // Очередь пуста, но документ закрываем не сразу:
                            // следующая порция картинок придёт через мгновение
                            // же, а открыть документ на книге в четыре тысячи
                            // страниц дорого — движок строит индекс страниц
                            // заново, и на последних страницах это сотня с
                            // лишним миллисекунд.
                            let Ok((next, waited)) =
                                wake.wait_timeout(waiting, DOCUMENT_IDLE)
                            else {
                                return;
                            };
                            waiting = next;
                            // Никто не пришёл — документ закрываем: он держит
                            // замок движка, а тот нужен остальным (извлечению
                            // текста, печати, шредеру).
                            if waited.timed_out() {
                                open = None;
                            }
                        }
                    };
                    let Job {
                        entry,
                        task,
                        key,
                        token,
                        respond,
                        ..
                    } = job;

                    // Поиск идёт здесь же, на потоке отрисовки: документ здесь
                    // уже открыт, а своё открытие поиск ждал бы — до тех пор,
                    // пока просмотрщик не отпустит свой.
                    if let Task::Search { state } = &task {
                        let state = state.clone();
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            search_step(&mut open, &entry, &state)
                        }));
                        let more = match outcome {
                            Ok(more) => more,
                            Err(_) => {
                                let mut guard = state.data();
                                guard.failed = Some("Внутренний сбой поиска".to_string());
                                guard.done = true;
                                guard.version += 1;
                                drop(guard);
                                state.signal.notify_all();
                                false
                            }
                        };
                        if more {
                            // Задание возвращается в очередь: между порциями
                            // просмотрщик успевает нарисовать видимые страницы.
                            queue().push(Job {
                                entry,
                                task: Task::Search { state },
                                token,
                                page: 0,
                                key: None,
                                respond,
                            });
                        }
                        continue;
                    }

                    // Разбор таблиц — тоже здесь, на потоке отрисовки: тот
                    // же открытый документ и тот же замок движка.
                    if let Task::Tables { state } = &task {
                        let state = state.clone();
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            tables_step(&mut open, &entry, &state)
                        }));
                        let more = match outcome {
                            Ok(more) => more,
                            Err(_) => {
                                let mut guard = state.data();
                                guard.error = Some("Внутренний сбой разбора таблиц".to_string());
                                guard.finished = true;
                                guard.version += 1;
                                drop(guard);
                                state.signal.notify_all();
                                false
                            }
                        };
                        if more {
                            // Задание возвращается в очередь: между порциями
                            // просмотрщик успевает нарисовать видимые страницы.
                            queue().push(Job {
                                entry,
                                task: Task::Tables { state },
                                token,
                                page: 0,
                                key: None,
                                respond,
                            });
                        }
                        continue;
                    }

                    // Поток обязан пережить сбой в отрисовке: умри он — протокол
                    // замолчит целиком, и документ останется на экране пустым.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        // Паника чужой библиотеки не должна оставить запрос
                        // без ответа: без него WebView2 будет ждать картинку
                        // вечно, и страница так и останется пустой.
                        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            draw(&mut open, &entry, &task, &token)
                        }));
                        match drawn {
                            Ok(Ok(Rendered::Image(rgb, dpi))) => {
                                // Упаковка — в пул: она не связана с PDFium и
                                // идёт параллельно с растеризацией следующей
                                // страницы.
                                let packed = EncodeJob {
                                    rgb,
                                    dpi,
                                    key,
                                    respond,
                                };
                                if let Err(returned) = encoder().jobs.send(packed) {
                                    // Пул закрыт — отвечаем отказом, иначе
                                    // браузер будет ждать картинку вечно.
                                    let packed = returned.0;
                                    (packed.respond)(fail(
                                        StatusCode::INTERNAL_SERVER_ERROR,
                                        "Упаковка страницы недоступна",
                                    ));
                                }
                            }
                            Ok(Ok(Rendered::Text(json))) => {
                                (respond)(reply(StatusCode::OK)
                                    .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                                    .body(json.into_bytes())
                                    .unwrap_or_else(|_| Response::new(Vec::new())));
                            }
                            Ok(Err(error)) => (respond)(fail(StatusCode::INTERNAL_SERVER_ERROR, error)),
                            Err(_) => (respond)(fail(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "Внутренний сбой отрисовки страницы",
                            )),
                        }
                    }));
                }
            })
            .expect("поток отрисовки страниц");

        Queue { pending, arrived }
    })
}

// ---------------------------------------------------------------------------
// Разбор запроса
// ---------------------------------------------------------------------------

/// Что у нас просят.
enum Task {
    Page { page: u32, dpi: u32 },
    Thumb { page: u32, max: u32 },
    /// Снимок области — единственный, у кого разрешение выбирает ядро.
    Region { page: u32, region: BoxRect, dpi: Option<u32> },
    /// Текстовый слой страницы: слова с координатами для выделения мышью.
    ///
    /// Раньше слой брали отдельной командой, и та открывала документ заново на
    /// каждую страницу. На книге в четыре тысячи страниц это стоило 15 мс у
    /// первой страницы и 149 мс у последней, а заодно занимало замок движка —
    /// картинки в это время не рисовались. Здесь слой берётся у того же
    /// открытого документа, что и картинки.
    Text { page: u32 },
    /// Поиск по тексту документа.
    ///
    /// Идёт на этом же потоке — по той же причине, что и слой: документ здесь
    /// уже открыт, а второй открытый документ ждал бы **замок движка** до
    /// тех пор, пока просмотрщик не отпустит свой. Отдельная команда поиска
    /// потому и медлила: она стояла в очереди за тем же замком.
    Search { state: Arc<SearchState> },
    /// Разбор таблиц: постранично, с остановкой по требованию.
    ///
    /// Идёт на этом же потоке — по той же причине, что и поиск: документ
    /// здесь уже открыт, а свой открытый документ ждал бы **замок движка**
    /// до тех пор, пока просмотрщик не отпустит свой, а потом забрал бы его
    /// надолго — и просмотрщик в это время не рисовал бы ничего.
    Tables { state: Arc<TablesState> },
}

impl Task {
    /// Ключ кэша.
    ///
    /// У области он есть: снимок по рамке разовый, а вот видимая область
    /// просматрирщика запрашивается снова и снова — при возврате на прежний
    /// кусок листа, при перерисовке, при смене размера окна. Без ключа
    /// каждое такое обращение означало бы новую растеризацию, а область на
    /// большом зуме весит мегабайты.
    fn key(&self, token: &str) -> Option<String> {
        match self {
            Task::Page { page, dpi } => Some(format!("{token}/page/{page}/{dpi}")),
            Task::Thumb { page, max } => Some(format!("{token}/thumb/{page}/{max}")),
            Task::Region {
                page,
                region,
                dpi,
            } => Some(format!(
                "{token}/region/{page}/{}/{}/{}/{}/{}",
                region.x.round() as i64,
                region.y.round() as i64,
                region.width.round() as i64,
                region.height.round() as i64,
                dpi.unwrap_or(0),
            )),
            Task::Text { .. } | Task::Search { .. } | Task::Tables { .. } => None,
        }
    }
}

/// Значение параметра запроса.
fn param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn number<T: std::str::FromStr>(query: &str, key: &str) -> Option<T> {
    param(query, key)?.parse().ok()
}

/// Разбирает путь и параметры. Возвращает пропуск и задание.
fn parse(request: &Request<Vec<u8>>) -> Result<(String, Task), &'static str> {
    let path = request.uri().path().trim_matches('/').to_string();
    let query = request.uri().query().unwrap_or("").to_string();

    let mut parts = path.split('/');
    let kind = parts.next().unwrap_or("");
    let token = parts.next().unwrap_or("");
    let page: u32 = parts
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or("номер страницы не разобран")?;
    if token.is_empty() || parts.next().is_some() {
        return Err("адрес не похож на страницу документа");
    }

    let task = match kind {
        "page" => {
            // Интерфейс считает разрешение сам (`dpiFor`), но щипок на
            // тачпаде оперирует масштабом — пусть придёт хоть так, хоть так.
            let dpi = number::<u32>(&query, "dpi")
                .or_else(|| number::<f32>(&query, "zoom").map(|zoom| (96.0 * zoom).round() as u32))
                .unwrap_or(150);
            Task::Page {
                page,
                dpi: dpi.clamp(24, 900),
            }
        }
        "thumb" => Task::Thumb {
            page,
            max: number::<u32>(&query, "max").unwrap_or(200).clamp(32, 4096),
        },
        "region" => Task::Region {
            page,
            region: BoxRect {
                x: number(&query, "x").ok_or("рамка снимка не разобрана")?,
                y: number(&query, "y").ok_or("рамка снимка не разобрана")?,
                width: number(&query, "w").ok_or("рамка снимка не разобрана")?,
                height: number(&query, "h").ok_or("рамка снимка не разобрана")?,
            },
            dpi: number(&query, "dpi"),
        },
        "text" => Task::Text { page },
        _ => return Err("неизвестный вид запроса"),
    };

    Ok((token.to_string(), task))
}

// ---------------------------------------------------------------------------
// Поиск по документу
// ---------------------------------------------------------------------------

/// На сколько миллисекунд длится одна порция поиска.
///
/// Порция короткая: между ними просмотрщик успевает нарисовать видимые
/// страницы. Слишком длинная порция — и человек смотрит на пустой лист, пока
/// идёт поиск; слишком короткая — и поиск распадается на слишком много
/// заданий.
const SEARCH_PORTION_MS: u64 = 40;

/// Сколько ждём первую порцию поиска.
///
/// Первая порция — это первые найденные совпадения: человек видит их почти
/// сразу, а документ тем временем досматривается.
const SEARCH_FIRST_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Сколько ждём следующую порцию, когда поиск уже идёт.
///
/// Ждём недолго: интерфейс не должен замирать, пока просмотрщик рисует
/// страницы. Не дождались — вернёмся и спросим ещё раз.
const SEARCH_NEXT_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Как часто обновлять находки, пока документ просматривается.
///
/// Порции отрабатывают за десятки миллисекунд, а список находок с каждым
/// разом длиннее: отвечать на каждую порцию — значит гонять его по
/// интерфейсу десятки раз в секунду. Раз в полторы сотни миллисекунд — глаз
/// не отличает, а трафик втрое меньше.
const SEARCH_REPORT_MS: std::time::Duration = std::time::Duration::from_millis(150);

/// Состояние поиска: что ищем, где остановились и что уже нашли.
///
/// Живёт между порциями: документ читают по страницам, и между ними
/// просмотрщик должен успеть нарисовать видимые страницы — иначе человек
/// смотрел бы на замерший лист, пока идёт поиск.
///
/// Данные и сигнал разнесены: ждать порции должны и поток отрисовки, и
/// интерфейс, а сами данные живут под своим замком.
struct SearchState {
    data: Mutex<SearchData>,
    /// Просыпается тот, кто ждёт следующей порции.
    signal: std::sync::Condvar,
}

/// Данные поиска — под замком [`SearchState::data`].
struct SearchData {
    /// Номер поиска: им отличаем свой от чужого, когда тот заменил его.
    id: u64,
    /// Запрос как его набрал человек.
    query: String,
    /// Страница, с которой продолжать.
    next_page: u32,
    /// Сколько страниц в документе.
    total_pages: u32,
    /// Найденные совпадения.
    hits: Vec<search::SearchHit>,
    /// Сколько совпадений отдаём.
    limit: usize,
    /// Когда поиск начался — по этому считаем время.
    started: std::time::Instant,
    /// Запрос устарел: человек напечатал новое, и это больше не нужно.
    ///
    /// Поиск идёт на потоке отрисовки, а тот один на всех: пока идёт старый
    /// запрос, новый ждёт его конца. Поэтому старый останавливается на
    /// границе порции — через десятки миллисекунд.
    cancelled: bool,
    /// Документ просмотрен целиком.
    done: bool,
    /// Поиск оборвался.
    failed: Option<String>,
    /// Сколько порций отработало: по этому ждущий понимает, что есть новое.
    version: u64,
}

impl SearchState {
    fn new(id: u64, query: &str) -> Self {
        SearchState {
            data: Mutex::new(SearchData {
                id,
                query: query.to_string(),
                next_page: 1,
                total_pages: 0,
                hits: Vec::new(),
                limit: search::HIT_LIMIT,
                started: std::time::Instant::now(),
                cancelled: false,
                done: false,
                failed: None,
                version: 0,
            }),
            signal: std::sync::Condvar::new(),
        }
    }

    /// Данные под замком: даже при сбое замок берётся — иначе поиск встанет.
    fn data(&self) -> std::sync::MutexGuard<'_, SearchData> {
        self.data.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Ждёт следующей порции и отдаёт, что нашли на сейчас.
    ///
    /// Ждать долго нельзя: пока идёт ожидание, просмотрщик рисует страницы,
    /// и порция может задержаться. Не дождались — отдаём что есть и
    /// спрашиваем снова.
    ///
    /// `min_wait` — сколько ждать **как минимум**: порции отрабатывают за
    /// десятки миллисекунд, и отвечать на каждую — значит гонять по
    /// интерфейсу весь список находок десятки раз в секунду. Для первой
    /// порции ожидание нулевое: первые находки человек должен увидеть сразу.
    fn wait(
        &self,
        timeout: std::time::Duration,
        min_wait: std::time::Duration,
    ) -> Result<search::SearchResult, String> {
        let mut guard = self.data();
        let seen = guard.version;
        let started = std::time::Instant::now();
        let deadline = started + timeout;
        loop {
            let moved = guard.version != seen;
            if moved && started.elapsed() >= min_wait {
                break;
            }
            if guard.done || guard.failed.is_some() || guard.cancelled {
                break;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let (next, _) = self
                .signal
                .wait_timeout(guard, left)
                .unwrap_or_else(|error| error.into_inner());
            guard = next;
        }
        if let Some(message) = guard.failed.clone() {
            return Err(message);
        }
        Ok(snapshot(&guard))
    }
}

/// Снимок состояния: что нашли на сейчас.
fn snapshot(data: &SearchData) -> search::SearchResult {
    let elapsed = data.started.elapsed().as_millis() as u64;
    search::finish(
        data.hits.clone(),
        elapsed,
        data.limit,
        data.id,
        data.done || data.cancelled,
    )
}

/// Пустой результат: поиска уже нет — отвечать нечем.
fn empty_result() -> search::SearchResult {
    search::finish(Vec::new(), 0, search::HIT_LIMIT, 0, true)
}

/// Поиски по документам — по пропуску документа.
///
/// Один на документ: новый запрос отменяет прежний, а не ждёт его. Рядом с
/// состоянием лежит номер поиска — по нему видно, чей это поиск, и не надо
/// брать замок состояния, чтобы его убрать.
///
/// Закончившийся поиск остаётся в списке: интерфейс забирает его итог
/// последним запросом. Следующий поиск по тому же документу заменит его.
fn searches() -> &'static Mutex<HashMap<String, (u64, Arc<SearchState>)>> {
    static SEARCHES: OnceLock<Mutex<HashMap<String, (u64, Arc<SearchState>)>>> = OnceLock::new();
    SEARCHES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Забывает поиск закрытого документа: держать его находки незачем.
fn forget_search(token: &str) {
    cancel_search(token);
    if let Ok(mut running) = searches().lock() {
        running.remove(token);
    }
}

/// Останавливает идущий поиск по документу.
///
/// Запрос сбросили или документ закрыли: дочитывать книгу незачем, а поиск
/// идёт на потоке отрисовки и мешает рисовать страницы. Останавливается он на
/// границе порции — через десятки миллисекунд.
fn cancel_search(token: &str) {
    let state = {
        let Ok(running) = searches().lock() else {
            return;
        };
        running.get(token).map(|(_, state)| state.clone())
    };
    let Some(state) = state else {
        return;
    };
    let mut guard = state.data();
    guard.cancelled = true;
    guard.done = true;
    drop(guard);
    state.signal.notify_all();
}

/// Ищет идущий поиск по документу и номеру.
///
/// Номер нужен, чтобы отличить свой поиск от чужого: когда человек напечатал
/// новое, прежний поиск заменён, и запрос по его номеру должен вернуть пустое
/// — интерфейс такой ответ отбросит как устаревший.
fn join_search(token: &str, id: u64) -> Option<Arc<SearchState>> {
    let running = searches().lock().ok()?;
    running
        .get(token)
        .filter(|(current, _)| *current == id)
        .map(|(_, state)| state.clone())
}

/// Номер очередного поиска.
fn next_search_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Ищет по документу и отдаёт, что нашёл на сейчас.
///
/// Поиск идёт на потоке отрисовки — там, где документ уже открыт. Своим
/// открытием он ждал бы **замок движка** до тех пор, пока просмотрщик не
/// отпустит свой: открытый документ держит замок на весь срок жизни, а
/// просмотрщик держит его открытым, пока в очередь приходят картинки.
///
/// `join` — номер поиска, который интерфейс продолжает. С ним поиск не
/// начинается заново, а продолжается: человек получает совпадения по мере
/// того, как документ просматривается, и видит первые находки сразу, а не
/// после конца книги.
pub fn search<R: Runtime>(
    app: &tauri::AppHandle<R>,
    token: &str,
    query: &str,
    join: Option<u64>,
) -> Result<search::SearchResult, String> {
    let Some(entry) = app
        .try_state::<Sources>()
        .and_then(|sources| sources.lookup(token))
    else {
        return Err("Документ закрыт".to_string());
    };

    // Запрос сброшен: прежний поиск больше не нужен, и документ дочитывать
    // незачем.
    if query.trim().is_empty() {
        cancel_search(token);
        return Ok(empty_result());
    }

    // Продолжение: тот же поиск, порция за порцией.
    if let Some(id) = join {
        let Some(state) = join_search(token, id) else {
            // Поиск успели заменить другим — ответ устарел, и интерфейс его
            // отбросит. Отдаём пустое.
            return Ok(empty_result());
        };
        return state.wait(SEARCH_NEXT_WAIT, SEARCH_REPORT_MS);
    }

    let id = next_search_id();
    let state = Arc::new(SearchState::new(id, query));

    // Прежний запрос по этому документу больше не нужен: человек напечатал
    // новое, а поиск идёт на одном потоке — и новый стал бы ждать конца
    // старого.
    //
    // Замок списка идущих отпускаем **до** того, как берём замок прежнего
    // состояния: иначе два потока могут встать друг на друга.
    let previous = {
        let Ok(mut running) = searches().lock() else {
            return Err("Поиск недоступен".to_string());
        };
        running
            .insert(token.to_string(), (id, state.clone()))
            .map(|(_, previous)| previous)
    };
    if let Some(previous) = previous {
        let mut guard = previous.data();
        guard.cancelled = true;
        guard.done = true;
        drop(guard);
        previous.signal.notify_all();
    }

    let refused = state.clone();
    queue().push(Job {
        entry,
        task: Task::Search {
            state: state.clone(),
        },
        token: token.to_string(),
        // Ноль — вне видимого диапазона: очередь сперва отдаёт то, что человек
        // видит, и только потом — поиск.
        page: 0,
        key: None,
        respond: Box::new(move |_| {
            // Задание отклонили (очередь переполнена) — поиск не начнётся, и
            // интерфейс ждал бы ответа вечно.
            let mut guard = refused.data();
            guard.failed = Some("Очередь просмотра переполнена".to_string());
            guard.done = true;
            drop(guard);
            refused.signal.notify_all();
        }),
    });

    state.wait(SEARCH_FIRST_WAIT, std::time::Duration::ZERO)
}

/// Шаг поиска: сканирует порцию страниц и говорит, есть ли что ещё.
///
/// Возвращает `true`, когда документ ещё не просмотрен до конца: тогда
/// задание возвращается в очередь и поиск продолжается — но между порциями
/// просмотрщик успевает нарисовать видимые страницы.
fn search_step(
    open: &mut Option<OpenDocument>,
    entry: &Entry,
    state: &Arc<SearchState>,
) -> bool {
    let mut guard = state.data();
    // Запрос устарел: человек напечатал новое. Молча останавливаемся — ответ
    // всё равно никто не посмотрит.
    if guard.cancelled {
        guard.done = true;
        guard.version += 1;
        drop(guard);
        state.signal.notify_all();
        return false;
    }
    let doc = match open_document(open, entry) {
        Ok(doc) => doc,
        Err(error) => {
            guard.failed = Some(error.to_string());
            guard.done = true;
            guard.version += 1;
            drop(guard);
            state.signal.notify_all();
            return false;
        }
    };
    if guard.total_pages == 0 {
        guard.total_pages = doc.pages().len() as u32;
    }
    let from = guard.next_page;
    let to = guard.total_pages + 1;
    let limit = guard.limit;
    let query = guard.query.clone();
    let mut hits = std::mem::take(&mut guard.hits);

    let scanned = search::scan(
        &doc,
        &entry.path,
        entry.password.as_deref(),
        &query,
        from,
        to,
        limit,
        // Порция короткая: между ними просмотрщик успевает нарисовать видимые
        // страницы. Документ на четыре тысячи страниц иначе искался бы одним
        // куском, и лист на экране стоял бы пустым.
        SEARCH_PORTION_MS,
        &mut hits,
    );
    let more = match scanned {
        Ok(next) => {
            guard.hits = hits;
            guard.next_page = next;
            // Документ просмотрен не весь — поиск продолжается следующей
            // порцией. Но если совпадений уже столько, сколько мы отдаём, то
            // продолжать незачем: иначе порция шла бы вхолостую, а документ
            // так и не показался бы.
            let more = next <= guard.total_pages && guard.hits.len() < limit;
            if !more {
                guard.done = true;
            }
            more
        }
        Err(error) => {
            guard.hits = hits;
            guard.failed = Some(error.to_string());
            guard.done = true;
            false
        }
    };
    // Порция отработала — ждущий просыпается и забирает находки.
    guard.version += 1;
    drop(guard);
    state.signal.notify_all();
    more
}

// ---------------------------------------------------------------------------
// Разбор таблиц
// ---------------------------------------------------------------------------

/// Сколько страниц разбирать за одну порцию.
///
/// Порция нужна, чтобы просмотрщик успевал нарисовать видимые страницы:
/// разбор идёт на этом же потоке, и без порции лист на экране стоял бы
/// пустым до конца разбора.
const TABLES_PORTION_MS: u64 = 60;

/// Как долго ждать ответа потока отрисовки.
///
/// Ждать приходится и по делу: разбор порциями идёт медленно. Но и ждать
/// вечно нельзя — пора проверить, не попросил ли человек остановку.
const TABLES_WAIT: std::time::Duration = std::time::Duration::from_millis(200);

/// Состояние разбора таблиц.
///
/// Данные и сигнал разнесены: ждать порции должны и поток отрисовки, и
/// поток операции, а сами данные живут под своим замком.
struct TablesState {
    data: Mutex<TablesData>,
    /// Просыпается тот, кто ждёт следующей порции.
    signal: Condvar,
}

/// Данные разбора — под замком [`TablesState::data`].
struct TablesData {
    /// Параметры разбора.
    options: TableOptions,
    /// Найденные таблицы.
    tables: Vec<ExtractedTable>,
    /// Страницы к разбору.
    pending: Vec<u32>,
    /// С какой страницы продолжать.
    next: usize,
    /// Сколько страниц разобрано.
    done: u32,
    /// Сколько страниц к разбору.
    total: u32,
    /// Последняя разобранная страница — для хода работы.
    last_page: u32,
    /// Разбор сорвался.
    error: Option<String>,
    /// Остановка по просьбе человека.
    cancelled: bool,
    /// Разбор закончен.
    finished: bool,
    /// Сколько раз изменились данные: по этому ждущий понимает, что есть
    /// новое.
    version: u64,
}

impl TablesState {
    fn new(options: TableOptions) -> Self {
        TablesState {
            data: Mutex::new(TablesData {
                options,
                tables: Vec::new(),
                pending: Vec::new(),
                next: 0,
                done: 0,
                total: 0,
                last_page: 0,
                error: None,
                cancelled: false,
                finished: false,
                version: 0,
            }),
            signal: Condvar::new(),
        }
    }

    /// Данные под замком: даже при сбое замок берётся — иначе разбор встанет.
    fn data(&self) -> std::sync::MutexGuard<'_, TablesData> {
        self.data.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Ждёт разбора и отдаёт найденные таблицы.
    fn wait(&self, watch: crate::ops::cancel::Watch) -> AppResult<Vec<ExtractedTable>> {
        let mut guard = self.data();
        let mut seen = 0u64;
        loop {
            if guard.version != seen {
                seen = guard.version;
                if guard.done > 0 {
                    // Ход работы сообщает поток операции: приёмник стоит
                    // на нём, а не на потоке отрисовки.
                    crate::ops::progress::page(guard.done, guard.total, guard.last_page);
                }
            }
            if let Some(error) = guard.error.clone() {
                return Err(AppError::msg(error));
            }
            if watch.cancelled() {
                // Говорим потоку отрисовки, чтобы он бросил работу.
                guard.cancelled = true;
                guard.version += 1;
                drop(guard);
                self.signal.notify_all();
                return Err(AppError::Cancelled);
            }
            if guard.finished {
                return Ok(guard.tables.clone());
            }
            let (next, _) = self
                .signal
                .wait_timeout(guard, TABLES_WAIT)
                .unwrap_or_else(|error| error.into_inner());
            guard = next;
        }
    }
}

/// Шаг разбора таблиц: берёт порцию страниц и говорит, есть ли что ещё.
///
/// Возвращает `true`, когда страницы ещё остались: тогда задание возвращается
/// в очередь, и просмотрщик успевает нарисовать видимые страницы.
fn tables_step(
    open: &mut Option<OpenDocument>,
    entry: &Entry,
    state: &Arc<TablesState>,
) -> bool {
    let mut guard = state.data();
    if guard.cancelled {
        guard.finished = true;
        guard.version += 1;
        drop(guard);
        state.signal.notify_all();
        return false;
    }
    let doc = match open_document(open, entry) {
        Ok(doc) => doc,
        Err(error) => {
            guard.error = Some(error.to_string());
            guard.finished = true;
            guard.version += 1;
            drop(guard);
            state.signal.notify_all();
            return false;
        }
    };
    // Первый раз: считаем страницы к разбору.
    if guard.total == 0 {
        let total = doc.pages().len() as u32;
        let spec = guard.options.pages.clone().unwrap_or_default();
        match crate::util::parse_page_ranges(&spec, total) {
            Ok(targets) => {
                guard.total = targets.len() as u32;
                guard.pending = targets;
            }
            Err(error) => {
                guard.error = Some(error.to_string());
                guard.finished = true;
                guard.version += 1;
                drop(guard);
                state.signal.notify_all();
                return false;
            }
        }
    }

    let deadline = std::time::Instant::now()
        + std::time::Duration::from_millis(TABLES_PORTION_MS);
    while guard.next < guard.pending.len() {
        if std::time::Instant::now() >= deadline {
            // Порция кончилась: очередь достаётся просмотрщику.
            break;
        }
        let number = guard.pending[guard.next];
        guard.next += 1;
        if let Ok(page) = doc.pages().get((number - 1) as i32) {
            if let Ok(lines) = info::page_text_lines(&page) {
                let found = crate::ops::tables::extract_page(number, &page, &lines, &guard.options);
                guard.tables.extend(found);
            }
        }
        guard.done += 1;
        guard.last_page = number;
        guard.version += 1;
        state.signal.notify_all();
    }

    let more = guard.next < guard.pending.len();
    if !more {
        guard.finished = true;
    }
    guard.version += 1;
    drop(guard);
    state.signal.notify_all();
    more
}

/// Разбор таблиц — на потоке отрисовки.
///
/// Документ открыт там же, где рисуются страницы. Свой открытый документ
/// ждал бы **замок движка** до тех пор, пока просмотрщик не отпустит свой,
/// а потом забрал бы его надолго — и просмотрщик в это время не рисовал бы
/// ничего.
pub fn tables(
    path: &Path,
    password: Option<&str>,
    options: TableOptions,
    watch: crate::ops::cancel::Watch,
) -> AppResult<Vec<ExtractedTable>> {
    let state = Arc::new(TablesState::new(options));
    let entry = Arc::new(Entry {
        path: path.to_path_buf(),
        password: password.map(|value| value.to_string()),
    });
    let refused = state.clone();
    queue().push(Job {
        entry,
        task: Task::Tables {
            state: state.clone(),
        },
        // Пропуска у этого задания нет: документ не на экране, и в очереди
        // ему не место.
        token: String::new(),
        page: 0,
        key: None,
        respond: Box::new(move |_| {
            // Задание отклонили (очередь переполнена) — разбора не будет, и
            // ожидающий ждал бы ответа вечно.
            let mut guard = refused.data();
            guard.error = Some("Очередь просмотра переполнена".to_string());
            guard.finished = true;
            guard.version += 1;
            drop(guard);
            refused.signal.notify_all();
        }),
    });
    state.wait(watch)
}

// ---------------------------------------------------------------------------
// Отрисовка
// ---------------------------------------------------------------------------

/// Документ, открытый потоком отрисовки.
///
/// Держится между заданиями, пока очередь не пуста. Документ в `PDFium`
/// занимает **замок движка на весь срок жизни**: пока он открыт, ни
/// извлечение текста, ни печать, ни шредер в PDFium не войдут. Поэтому
/// очередь, опустев, документ закрывает — и замок достаётся остальным.
struct OpenDocument {
    path: PathBuf,
    password: Option<String>,
    document: pdfium_engine::Document,
}

impl OpenDocument {
    fn matches(&self, entry: &Entry) -> bool {
        same_document(&self.path, self.password.as_deref(), entry)
    }
}

/// Тот же ли документ: путь и пароль.
///
/// Путь и пароль — это всё, что нужно: содержимое файла может измениться
/// (правка «на месте» пишет новый файл, и путь у него другой), а вот тот же
/// путь с тем же паролем — это заведомо тот же документ.
fn same_document(path: &std::path::Path, password: Option<&str>, entry: &Entry) -> bool {
    path == entry.path && password == entry.password.as_deref()
}

/// Документ для задания: уже открытый, если тот же самый, иначе новый.
///
/// Смена документа закрывает прежний: файл на месте изменился, и страницы
/// старого открытия уже не того.
fn open_document<'a>(
    open: &'a mut Option<OpenDocument>,
    entry: &Entry,
) -> AppResult<&'a mut pdfium_engine::Document> {
    let same = open
        .as_ref()
        .map(|cached| cached.matches(entry))
        .unwrap_or(false);
    if !same {
        *open = Some(OpenDocument {
            path: entry.path.clone(),
            password: entry.password.clone(),
            document: pdfium_engine::open(&entry.path, entry.password.as_deref())?,
        });
    }
    Ok(&mut open.as_mut().expect("документ только что открыт").document)
}

fn draw(
    open: &mut Option<OpenDocument>,
    entry: &Entry,
    task: &Task,
    token: &str,
) -> AppResult<Rendered> {
    let rendered = match task {
        Task::Page { page, dpi } => {
            // Документ уже открыт — или открываем его сейчас, и следующая
            // страница того же документа достанется уже открытой.
            let image = {
                let doc = open_document(open, entry)?;
                ensure_page(doc, *page)?;
                let sheet = doc.pages().get((*page - 1) as i32)?;
                info::render_page_image(&sheet, *dpi)?
            };
            // Альфа-канал выбрасывается на входе в пул: PDFium заливает лист
            // белым до отрисовки (`do_clear_bitmap_before_rendering` при
            // `PdfColor::WHITE` — это его умолчание), так что четвёртый канал —
            // сплошные единицы: четверть байтов ни за что. На замерах это
            // 15–25 % и объёма, и времени упаковки, а сам перевод RGBA → RGB
            // стоит 2 мс на листе в 150 dpi и 12 мс на 300.
            Rendered::Image(image.to_rgb8(), *dpi)
        }
        Task::Thumb { page, max } => {
            let image = {
                let doc = open_document(open, entry)?;
                ensure_page(doc, *page)?;
                let sheet = doc.pages().get((*page - 1) as i32)?;
                info::render_thumbnail_image(&sheet, *max)?
            };
            Rendered::Image(image.to_rgb8(), 0)
        }
        Task::Region { page, region, dpi } => {
            // Область рисуется по уже открытому документу.
            //
            // Раньше здесь было второе открытие файла — и оно стояло в очереди
            // за **замком движка**, который держал документ просмотрщика. Пока
            // открытие не завершалось, не рисовалось ничего: ни обычные
            // страницы, ни снимок. Теперь и то и другое берётся у одного
            // документа.
            let (image, dpi) = {
                let doc = open_document(open, entry)?;
                ensure_page(doc, *page)?;
                let sheet = doc.pages().get((*page - 1) as i32)?;
                info::render_page_region_of(&sheet, *region, *dpi)?
            };
            Rendered::Image(image.to_rgb8(), dpi)
        }
        Task::Text { page } => {
            // Слой берётся у уже открытого документа: отдельное открытие
            // стоило на книге дороже самой выборки текста.
            //
            // И кэшируется: слой не меняется от зума, а браузер просит его
            // заново при каждой смене масштаба и при каждом движении мыши.
            if let Some(cached) = page_cache().get(token, "text", *page) {
                return Ok(Rendered::Text(cached.to_string()));
            }
            let json = {
                let doc = open_document(open, entry)?;
                ensure_page(doc, *page)?;
                // Источник файла — ради заливок и таблиц по ним: PDFium поток
                // содержимого не отдаёт, и без файла страница с таблицей
                // читается как обычные колонки текста.
                let source = info::ContentSource {
                    path: &entry.path,
                    password: entry.password.as_deref(),
                };
                let layer = info::page_text_layer_from(&**doc, *page, Some(source))?;
                serde_json::to_string(&layer).map_err(|error| AppError::msg(error.to_string()))?
            };
            page_cache().put(token, "text", *page, Arc::new(json.clone()));
            Rendered::Text(json)
        }
        // Поиск обрабатывается до отрисовки — он отвечает по своему каналу и
        // картинок не рисует. Сюда он не попадает.
        Task::Search { .. } => {
            return Err(AppError::msg("Поиск не рисует"));
        }
        // С разбором таблиц — то же самое.
        Task::Tables { .. } => {
            return Err(AppError::msg("Разбор таблиц не рисует"));
        }
    };

    Ok(rendered)
}

/// Что получилось у задания.
enum Rendered {
    /// Растр страницы — его упакует пул.
    Image(image::RgbImage, u32),
    /// Текстовый слой — его отдаём как есть.
    Text(String),
}

// ---------------------------------------------------------------------------
// Упаковка картинок
// ---------------------------------------------------------------------------

/// Задание упаковщику: готовый растр и кому отдать ответ.
struct EncodeJob {
    /// Растр в RGB.
    rgb: image::RgbImage,
    /// Разрешение — для заголовков ответа.
    dpi: u32,
    /// Ключ кэша; у снимка области его нет — он разовый.
    key: Option<String>,
    /// Ответ: картинка или отказ.
    respond: Box<dyn FnOnce(Reply) + Send + 'static>,
}

/// Пул потоков упаковки.
///
/// Растеризация и упаковка — две разные работы, и в одном потоке они идут
/// по очереди: PDFium рисует страницу, потом страница жмётся в PNG, и всё
/// это время очередь стоит. На книге, где листов сотни, такая пауза и есть
/// «рывки»: человек листает, а картинки доходят пачками.
///
/// Упаковка от PDFium не зависит, поэтому она уходит в отдельные потоки и
/// идёт параллельно с растеризацией следующей страницы. Растеризация же
/// остаётся в своём потоке: PDFium однопоточен, и второй поток всё равно
/// встал бы в очередь на его замке.
struct Encoder {
    jobs: std::sync::mpsc::Sender<EncodeJob>,
}

fn encoder() -> &'static Encoder {
    static ENCODER: OnceLock<Encoder> = OnceLock::new();
    ENCODER.get_or_init(|| {
        let (sender, receiver) = std::sync::mpsc::channel::<EncodeJob>();
        let receiver = Arc::new(Mutex::new(receiver));
        // Потоков — по числу ядер, но не больше четырёх: страниц на экране
        // десятки, а лишние потоки только делят кэш и время.
        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(2)
            .clamp(1, 4);
        for index in 0..workers {
            let receiver = receiver.clone();
            std::thread::Builder::new()
                .name(format!("marinpdf-png-{index}"))
                .spawn(move || {
                    loop {
                        // Приём задания под замком: получатель у канала один на
                        // всех, иначе двое забрали бы одно и то же.
                        let job = {
                            let Ok(guard) = receiver.lock() else { return };
                            guard.recv()
                        };
                        let Ok(job) = job else { return };
                        let EncodeJob {
                            rgb,
                            dpi,
                            key,
                            respond,
                        } = job;
                        let (width, height) = (rgb.width(), rgb.height());
                        let packed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            encode(&rgb)
                        }));
                        let response = match packed {
                            Ok(Ok(bytes)) => {
                                let shot = Shot {
                                    bytes: Arc::new(bytes),
                                    width,
                                    height,
                                    dpi,
                                };
                                if let Some(key) = key {
                                    cache().put(key, shot.clone());
                                }
                                picture(&shot)
                            }
                            Ok(Err(error)) => fail(StatusCode::INTERNAL_SERVER_ERROR, error),
                            Err(_) => fail(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "Внутренний сбой упаковки страницы",
                            ),
                        };
                        (respond)(response);
                    }
                })
                .expect("поток упаковки картинок");
        }
        Encoder { jobs: sender }
    })
}

/// Номер страницы приходит из адреса, то есть снаружи: проверяем.
fn ensure_page(doc: &pdfium_engine::Document, number: u32) -> AppResult<()> {
    let total = doc.pages().len() as u32;
    if number == 0 || number > total {
        return Err(AppError::msg(format!(
            "Страница {number} отсутствует (всего {total})"
        )));
    }
    Ok(())
}

/// Упаковывает растр в PNG.
///
/// Растр приходит уже в RGB: альфа-канал отброшен ещё при растеризации —
/// см. [`draw`].
fn encode(rgb: &image::RgbImage) -> AppResult<Vec<u8>> {
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// Ответы
// ---------------------------------------------------------------------------

type Reply = Response<Vec<u8>>;

fn reply(status: StatusCode) -> tauri::http::response::Builder {
    Response::builder()
        .status(status)
        // Картинку в `<img>` браузер взял бы и без этого заголовка: тег грузит
        // чужие источники без спроса. А вот снимок области интерфейс забирает
        // через `fetch` — и там правило общее: без `Access-Control-Allow-Origin`
        // ответ до кода не доходит вовсе. Страница приложения и этот протокол
        // живут на разных источниках всегда, хоть в разработке, хоть в сборке.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        // Браузеру кэшировать запрещаем намеренно — кэш держим у себя, выше.
        //
        // Дело не в памяти: свой кэш и меньше, и ограничен явно. Дело в том,
        // что кэш WebView2 живёт на диске, в папке профиля, и переживает
        // закрытие приложения. Программа, которая умеет вымарывать из
        // документа фамилии, не должна оставлять в этой папке картинки того
        // же документа **до** вымарывания.
        .header(header::CACHE_CONTROL, "no-store")
}

fn fail(status: StatusCode, text: impl std::fmt::Display) -> Reply {
    reply(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(text.to_string().into_bytes())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

fn picture(shot: &Shot) -> Reply {
    reply(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .header(header::CONTENT_LENGTH, shot.bytes.len())
        // Размеры и разрешение нужны снимку области: их показывают в
        // уведомлении, а выбирает их ядро. Через `fetch` заголовок виден
        // только по явному разрешению — отсюда `Expose-Headers`.
        .header("X-Page-Width", shot.width)
        .header("X-Page-Height", shot.height)
        .header("X-Page-Dpi", shot.dpi)
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "X-Page-Width, X-Page-Height, X-Page-Dpi",
        )
        .body(shot.bytes.as_ref().clone())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

// ---------------------------------------------------------------------------
// Обработчик
// ---------------------------------------------------------------------------

/// Точка входа протокола. Зовётся в потоке окна — тяжёлое отсюда уходит в
/// очередь, а обратно ответ подаёт `responder` уже из своего потока.
pub fn handle<R: Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    if request.method() == tauri::http::Method::OPTIONS {
        responder.respond(
            reply(StatusCode::NO_CONTENT)
                .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS")
                .body(Vec::new())
                .unwrap_or_else(|_| Response::new(Vec::new())),
        );
        return;
    }

    let (token, task) = match parse(&request) {
        Ok(parsed) => parsed,
        Err(reason) => {
            responder.respond(fail(StatusCode::BAD_REQUEST, reason));
            return;
        }
    };

    // `try_state`, а не `state`: второй при незарегистрированном состоянии
    // паникует, а мы в потоке окна — паника здесь унесла бы интерфейс.
    let entry = ctx
        .app_handle()
        .try_state::<Sources>()
        .and_then(|sources| sources.lookup(&token));
    let Some(entry) = entry else {
        // Пропуск отозвали, пока картинка ехала. Обычное дело при правке «на
        // месте»: браузер догружает старый адрес, а интерфейс уже показывает
        // новый.
        responder.respond(fail(StatusCode::NOT_FOUND, "Пропуск недействителен"));
        return;
    };

    let key = task.key(&token);
    if let Some(cached) = key.as_deref().and_then(|key| cache().get(key)) {
        responder.respond(picture(&cached));
        return;
    }

    let page = match &task {
        Task::Page { page, .. }
        | Task::Thumb { page, .. }
        | Task::Region { page, .. }
        | Task::Text { page } => *page,
        // Поиск и разбор таблиц в очередь не попадают: они идут мимо
        // протокола, отдельными заданиями из команд.
        Task::Search { .. } | Task::Tables { .. } => 0,
    };

    let job = Job {
        entry,
        task,
        token: token.clone(),
        page,
        key,
        respond: Box::new(move |response| responder.respond(response)),
    };

    queue().push(job);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(uri: &str) -> Request<Vec<u8>> {
        Request::builder().uri(uri).body(Vec::new()).unwrap()
    }

    /// Задание для проверки порядка.
    fn job_for(page: u32) -> Job {
        Job {
            entry: Arc::new(Entry {
                path: PathBuf::from("книга.pdf"),
                password: None,
            }),
            task: Task::Page { page, dpi: 96 },
            token: "пропуск".into(),
            page,
            key: None,
            respond: Box::new(|_| {}),
        }
    }

    /// Без знания о видимых страницах очередь разбирается с конца: так
    /// отставший хвост от быстрой прокрутки не мешает тому, на что человек
    /// смотрит сейчас.
    #[test]
    fn очередь_берёт_новые_задания_раньше_старых() {
        let mut pending = VecDeque::new();
        for page in [1u32, 2, 3] {
            pending.push_back(job_for(page));
        }
        assert_eq!(pick(&mut pending, None).expect("задание").page, 3);
        assert_eq!(pick(&mut pending, None).expect("задание").page, 2);
    }

    /// С видимым диапазоном — сначала он, и по порядку сверху: браузер просит
    /// картинки в порядке документа, и верхний лист на экране приходит в
    /// очередь первым. Без этого первым доезжал последний лист, а видимый —
    /// последним: на книге картинки появлялись снизу вверх.
    #[test]
    fn очередь_берёт_видимые_страницы_первыми() {
        let mut pending = VecDeque::new();
        for page in [1u32, 2, 3, 7, 8] {
            pending.push_back(job_for(page));
        }
        assert_eq!(pick(&mut pending, Some((2, 3))).expect("задание").page, 2);
        assert_eq!(pick(&mut pending, Some((2, 3))).expect("задание").page, 3);
        // Вне диапазона — с конца, как и без него.
        assert_eq!(pick(&mut pending, Some((2, 3))).expect("задание").page, 8);
    }

    /// Видимый диапазон живёт по пропуску и забывается вместе с ним.
    #[test]
    fn видимый_диапазон_помнит_и_забывает() {
        let token = "пропуск-видимости";
        set_viewport(token, 4, 9);
        assert_eq!(viewport_of(token), Some((4, 9)));
        forget_viewport(token);
        assert_eq!(viewport_of(token), None);
    }

    /// Бессмысленный диапазон не запоминается: очередь без него работает как
    /// прежде, а не берёт пустые страницы.
    #[test]
    fn пустой_видимый_диапазон_не_запоминается() {
        let token = "пропуск-пустой";
        set_viewport(token, 0, 5);
        assert_eq!(viewport_of(token), None);
        set_viewport(token, 7, 3);
        assert_eq!(viewport_of(token), None);
    }

    /// Текстовый слой приходит по тому же протоколу и по тому же пропуску.
    #[test]
    fn адрес_текстового_слоя_разбирается() {
        let (token, task) = parse(&request("pdfpage://localhost/text/abc123/7")).unwrap();
        assert_eq!(token, "abc123");
        match task {
            Task::Text { page } => assert_eq!(page, 7),
            _ => panic!("ожидался текстовый слой"),
        }
    }

    #[test]
    fn a_page_address_carries_the_pass_and_the_resolution() {
        let (token, task) = parse(&request("pdfpage://localhost/page/abc123/7?dpi=220")).unwrap();
        assert_eq!(token, "abc123");
        match task {
            Task::Page { page, dpi } => {
                assert_eq!(page, 7);
                assert_eq!(dpi, 220);
            }
            _ => panic!("ожидалась страница"),
        }
    }

    /// Масштаб — запасной вход для тех, кто считает не в точках на дюйм.
    #[test]
    fn a_zoom_turns_into_a_resolution() {
        let (_, task) = parse(&request("pdfpage://localhost/page/t/1?zoom=1.5")).unwrap();
        match task {
            Task::Page { dpi, .. } => assert_eq!(dpi, 144),
            _ => panic!("ожидалась страница"),
        }
    }

    /// Область страницы разбирается и получает ключ кэша.
    ///
    /// Ключ нужен по делу: видимую область просматрирщик запрашивает снова и
    /// снова — при возврате на прежний кусок листа, при перерисовке, при смене
    /// размера окна, — а без ключа каждое такое обращение означало бы новую
    /// растеризацию области, а она на большом зуме весит мегабайты.
    #[test]
    fn a_region_carries_its_own_cache_key() {
        let (token, task) = parse(&request(
            "pdfpage://localhost/region/abc123/7?x=10&y=20&w=100&h=50&dpi=600",
        ))
        .unwrap();
        assert_eq!(token, "abc123");
        match &task {
            Task::Region {
                page, region, dpi,
            } => {
                assert_eq!(*page, 7);
                assert_eq!(region.x, 10.0);
                assert_eq!(region.y, 20.0);
                assert_eq!(region.width, 100.0);
                assert_eq!(region.height, 50.0);
                assert_eq!(*dpi, Some(600));
            }
            _ => panic!("ожидалась область"),
        }
        let key = task.key(&token).expect("у области есть ключ");
        assert!(key.starts_with("abc123/region/7/"), "ключ: {key}");
        assert!(key.ends_with("/600"), "в ключе должно быть разрешение: {key}");

        // Та же область — тот же ключ: повторный запрос не должен рисоваться
        // заново.
        let (_, same) = parse(&request(
            "pdfpage://localhost/region/abc123/7?x=10&y=20&w=100&h=50&dpi=600",
        ))
        .unwrap();
        assert_eq!(same.key(&token), Some(key.clone()));

        // Другая область — другой ключ.
        let (_, other) = parse(&request(
            "pdfpage://localhost/region/abc123/7?x=11&y=20&w=100&h=50&dpi=600",
        ))
        .unwrap();
        assert_ne!(other.key(&token), Some(key));
    }

    /// Открытый документ переиспользуется только для того же файла.
    ///
    /// Ошибка здесь стоила бы страниц чужой книги: правка «на месте» пишет
    /// новый файл, и его адрес в ленте другой — а старый документ в кэше
    /// ещё жив.
    #[test]
    fn only_the_same_document_is_taken_from_the_cache() {
        let entry = Entry {
            path: PathBuf::from("книга.pdf"),
            password: Some("пароль".into()),
        };
        assert!(same_document(
            std::path::Path::new("книга.pdf"),
            Some("пароль"),
            &entry
        ));
        // Другой путь — другой документ.
        assert!(!same_document(
            std::path::Path::new("другая.pdf"),
            Some("пароль"),
            &entry
        ));
        // Тот же путь, но другой пароль — тоже другой: зашифрованный файл
        // с чужим паролем не откроется.
        assert!(!same_document(
            std::path::Path::new("книга.pdf"),
            Some("чужой"),
            &entry
        ));
        assert!(!same_document(std::path::Path::new("книга.pdf"), None, &entry));
    }

    /// Предел на разрешение стоит в разборе, а не в отрисовке: адрес приходит
    /// из браузера, и просить в нём можно что угодно.
    #[test]
    fn an_absurd_resolution_is_clamped() {
        let (_, task) = parse(&request("pdfpage://localhost/page/t/1?dpi=100000")).unwrap();
        match task {
            Task::Page { dpi, .. } => assert_eq!(dpi, 900),
            _ => panic!("ожидалась страница"),
        }
    }

    #[test]
    fn a_thumbnail_address_carries_its_size() {
        let (_, task) = parse(&request("pdfpage://localhost/thumb/t/3?max=320")).unwrap();
        match task {
            Task::Thumb { page, max } => {
                assert_eq!(page, 3);
                assert_eq!(max, 320);
            }
            _ => panic!("ожидалась миниатюра"),
        }
    }

    #[test]
    fn a_region_needs_its_whole_frame() {
        assert!(parse(&request("pdfpage://localhost/region/t/1?x=10&y=20")).is_err());
        let (_, task) =
            parse(&request("pdfpage://localhost/region/t/1?x=10&y=20&w=30&h=40")).unwrap();
        match task {
            Task::Region { region, dpi, .. } => {
                assert_eq!(region.width, 30.0);
                assert_eq!(dpi, None);
            }
            _ => panic!("ожидался снимок области"),
        }
    }

    #[test]
    fn a_strange_address_is_refused() {
        assert!(parse(&request("pdfpage://localhost/page/t")).is_err());
        assert!(parse(&request("pdfpage://localhost/page/t/1/extra")).is_err());
        assert!(parse(&request("pdfpage://localhost/what/t/1")).is_err());
        assert!(parse(&request("pdfpage://localhost/page//1")).is_err());
    }

    /// Новая выдача гасит прежнюю: старый адрес после правки «на месте»
    /// обязан перестать работать, иначе браузер покажет документ до правки.
    #[test]
    fn a_new_grant_revokes_the_previous_one() {
        let sources = Sources::default();
        let first = sources.grant("doc-1", PathBuf::from("a.pdf"), None);
        let second = sources.grant("doc-1", PathBuf::from("b.pdf"), None);

        assert!(sources.lookup(&first).is_none());
        assert_eq!(
            sources.lookup(&second).map(|entry| entry.path.clone()),
            Some(PathBuf::from("b.pdf"))
        );

        sources.revoke("doc-1");
        assert!(sources.lookup(&second).is_none());
    }

    /// Соседняя вкладка своего пропуска не теряет.
    #[test]
    fn owners_do_not_step_on_each_other() {
        let sources = Sources::default();
        let mine = sources.grant("doc-1", PathBuf::from("a.pdf"), None);
        let theirs = sources.grant("doc-2", PathBuf::from("b.pdf"), None);
        sources.revoke("doc-2");

        assert!(sources.lookup(&mine).is_some());
        assert!(sources.lookup(&theirs).is_none());
    }

    #[test]
    fn the_cache_evicts_the_oldest_when_it_is_full() {
        let cache = Cache::default();
        let shot = |size: usize| Shot {
            bytes: Arc::new(vec![0u8; size]),
            width: 1,
            height: 1,
            dpi: 96,
        };
        let big = CACHE_BUDGET / 2 + 1;
        cache.put("t/page/1/150".into(), shot(big));
        cache.put("t/page/2/150".into(), shot(big));

        assert!(cache.get("t/page/1/150").is_none());
        assert!(cache.get("t/page/2/150").is_some());
    }

    /// Отзыв пропуска обязан вымести и картинки: иначе следующий документ,
    /// случайно получивший тот же ключ, увидел бы чужие страницы.
    #[test]
    fn revoking_a_pass_clears_its_pictures() {
        let cache = Cache::default();
        let shot = Shot {
            bytes: Arc::new(vec![0u8; 16]),
            width: 1,
            height: 1,
            dpi: 96,
        };
        cache.put("alpha/page/1/150".into(), shot.clone());
        cache.put("beta/page/1/150".into(), shot);
        cache.forget("alpha");

        assert!(cache.get("alpha/page/1/150").is_none());
        assert!(cache.get("beta/page/1/150").is_some());
    }

    /// Ожидание отпускает поток, когда порция отработала, и отдаёт находки.
    ///
    /// Это и есть «живой поиск»: интерфейс ждёт следующую порцию и получает
    /// совпадения по мере того, как документ просматривается, — а не после
    /// конца книги.
    #[test]
    fn поиск_ждёт_порцию_и_отдаёт_находки() {
        let state = Arc::new(SearchState::new(7, "ипотека"));
        let worker = state.clone();
        let port = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let mut guard = worker.data();
            guard.hits.push(search::SearchHit {
                page: 3,
                rects: Vec::new(),
            });
            guard.version += 1;
            drop(guard);
            worker.signal.notify_all();
        });

        let result = state
            .wait(std::time::Duration::from_secs(5), std::time::Duration::ZERO)
            .expect("результат поиска");
        port.join().expect("поток");

        assert_eq!(result.total, 1, "находка должна прийти с первой порцией");
        assert_eq!(result.hits[0].page, 3);
        assert_eq!(result.id, 7, "номер поиска должен уцелеть");
        assert!(!result.done, "документ ещё не просмотрен целиком");
    }

    /// Законченный поиск отдаёт итог сразу: ждать нечего.
    #[test]
    fn законченный_поиск_отдаёт_итог_без_ожидания() {
        let state = Arc::new(SearchState::new(9, "ипотека"));
        {
            let mut guard = state.data();
            guard.hits.push(search::SearchHit {
                page: 1,
                rects: Vec::new(),
            });
            guard.done = true;
        }
        let started = std::time::Instant::now();
        let result = state
            .wait(std::time::Duration::from_secs(5), std::time::Duration::ZERO)
            .expect("результат поиска");
        assert!(result.done);
        assert_eq!(result.total, 1);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(200),
            "итог должен прийти сразу, а не после ожидания"
        );
    }

    /// Оборванный поиск отдаёт ошибку, а не пустой результат: интерфейс
    /// должен сказать, что поиск не удался.
    #[test]
    fn оборванный_поиск_отдаёт_ошибку() {
        let state = Arc::new(SearchState::new(11, "ипотека"));
        {
            let mut guard = state.data();
            guard.failed = Some("Очередь просмотра переполнена".to_string());
            guard.done = true;
        }
        let error = state
            .wait(std::time::Duration::from_millis(200), std::time::Duration::ZERO)
            .expect_err("поиск должен оборваться");
        assert!(error.contains("переполнена"), "unexpected error: {error}");
    }

    /// Продолжение идёт по номеру поиска: свой номер находит, чужой — нет.
    ///
    /// Иначе опоздавший запрос от старого слова продолжил бы новый поиск и
    /// подмешал к нему чужие находки.
    #[test]
    fn продолжение_поиска_идёт_по_номеру() {
        let token = "пропуск-поиска";
        let state = Arc::new(SearchState::new(3, "ипотека"));
        {
            let mut running = searches().lock().expect("список идущих");
            running.insert(token.to_string(), (3, state.clone()));
        }

        assert!(join_search(token, 3).is_some(), "свой номер должен найти поиск");
        assert!(join_search(token, 4).is_none(), "чужой номер не должен");

        // Документ закрыли — поиск забыт.
        forget_search(token);
        assert!(join_search(token, 3).is_none(), "закрытый документ забывает поиск");
    }

    /// Правка «на месте» меняет файл под пропуском, а сам пропуск остаётся:
    /// картинки и слои страниц, которых правка не касалась, лежат в кэше и
    /// приходят сразу, а правленая страница перерисовывается заново.
    #[test]
    fn перенаведение_сохраняет_пропуск_и_сбрасывает_только_правленые_страницы() {
        let sources = Sources::default();
        let token = sources.grant("вкладка-правки", PathBuf::from("прежний.pdf"), None);
        let shot = Shot {
            bytes: Arc::new(vec![1, 2, 3]),
            width: 1,
            height: 1,
            dpi: 96,
        };
        cache().put(format!("{token}/page/1/96"), shot.clone());
        cache().put(format!("{token}/page/2/96"), shot.clone());
        page_cache().put(&token, "text", 1, Arc::new("{\"page\":1}".to_string()));
        page_cache().put(&token, "text", 2, Arc::new("{\"page\":2}".to_string()));

        let same = sources
            .repoint("вкладка-правки", PathBuf::from("новый.pdf"), None, Some(vec![2]))
            .expect("пропуск у вкладки есть");
        assert_eq!(same, token, "пропуск должен остаться прежним");

        let entry = sources.lookup(&token).expect("пропуск живой");
        assert_eq!(entry.path, PathBuf::from("новый.pdf"), "файл под пропуском новый");
        assert!(
            cache().get(&format!("{token}/page/1/96")).is_some(),
            "соседняя страница осталась в кэше"
        );
        assert!(
            cache().get(&format!("{token}/page/2/96")).is_none(),
            "правленая страница сброшена"
        );
        assert!(page_cache().get(&token, "text", 1).is_some(), "слой соседа цел");
        assert!(page_cache().get(&token, "text", 2).is_none(), "слой правленой сброшен");

        sources.revoke("вкладка-правки");
    }

    /// Правка, которая могла тронуть любую страницу, сбрасывает весь кэш
    /// документа — иначе браузер получил бы картинку прежнего состояния.
    #[test]
    fn перенаведение_без_списка_страниц_сбрасывает_всё() {
        let sources = Sources::default();
        let token = sources.grant("вкладка-целиком", PathBuf::from("прежний.pdf"), None);
        let shot = Shot {
            bytes: Arc::new(vec![1, 2, 3]),
            width: 1,
            height: 1,
            dpi: 96,
        };
        cache().put(format!("{token}/page/1/96"), shot.clone());
        cache().put(format!("{token}/page/2/96"), shot);
        page_cache().put(&token, "text", 1, Arc::new("{\"page\":1}".to_string()));

        sources.repoint("вкладка-целиком", PathBuf::from("новый.pdf"), None, None);
        assert!(cache().get(&format!("{token}/page/1/96")).is_none());
        assert!(cache().get(&format!("{token}/page/2/96")).is_none());
        assert!(page_cache().get(&token, "text", 1).is_none());

        sources.revoke("вкладка-целиком");
    }

    /// Пропуска у вкладки нет — перенаводить нечего: вызывающий выдаст новый.
    #[test]
    fn перенаведение_без_пропуска_отвечает_пустотой() {
        let sources = Sources::default();
        assert!(sources
            .repoint("вкладка-без-пропуска", PathBuf::from("новый.pdf"), None, None)
            .is_none());
    }
}
