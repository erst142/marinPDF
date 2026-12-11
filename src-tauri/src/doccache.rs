//! Кэш разобранных документов на вкладку.
//!
//! ## Зачем
//!
//! Открытие вкладки не разбирает документ через `lopdf` вовсе: страницы
//! рисует PDFium. Первая же команда, которой нужна объектная модель (правка
//! текста, формы, органайзер страниц, шредер, оптимизация), поднимает её
//! лениво — и держит в кэше, пока файл не изменится или вкладка не закроется.
//!
//! ## Почему копия, а не общий документ
//!
//! Команды правки меняют документ и пишут результат в новый файл. Если бы они
//! работали с кэшированным документом напрямую, неудачная операция оставила бы
//! в кэше половину правки, а следующая команда увидела бы документ, которого
//! нет на диске. Поэтому кэш хранит разобранный документ нетронутым, а правка
//! получает его копию ([`owned`]).
//!
//! ## Когда запись устаревает
//!
//! Ключ записи — путь, пароль, размер файла и время его изменения. Любая
//! запись на диск (в том числе «на месте») меняет размер или время, и
//! следующий запрос разбирает файл заново.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::UNIX_EPOCH;

use lopdf::Document;

use crate::error::AppResult;
use crate::pdfload;

/// Сколько документов держим одновременно.
///
/// По одному на открытую вкладку; запас на случай, если вкладка закрылась, а
/// ядро об этом не узнало. Больше держать нельзя: разобранный документ — это
/// десятки и сотни мегабайт.
const MAX_ENTRIES: usize = 6;

/// Запись кэша.
struct Entry {
    path: PathBuf,
    password: Option<String>,
    size: u64,
    modified: u128,
    /// Разобранный документ — появляется по первому обращению.
    ///
    /// `OnceLock` вместо `Mutex<Document>`: разбор файла тяжёлый, и держать
    /// под ним общий замок нельзя — вкладки не должны ждать друг друга. Ячейка
    /// заполняется один раз, а второй поток просто ждёт её.
    doc: OnceLock<Document>,
}

impl Entry {
    /// Документ записи: файл разбирается при первом обращении.
    ///
    /// Пока файл разбирается, ячейку могут заполнить другие: чужой документ
    /// равноценен, а наш потратил бы память впустую.
    fn document(self: &Arc<Self>) -> AppResult<&Document> {
        if let Some(doc) = self.doc.get() {
            return Ok(doc);
        }
        let doc = match pdfload::load_lopdf_optimized(&self.path, self.password.as_deref()) {
            Ok(doc) => doc,
            Err(error) => {
                // Неудачный разбор не должен занимать место в кэше: файл могли
                // переписать, и следующий запрос придёт с новым отпечатком.
                forget(self);
                return Err(error);
            }
        };
        let _ = self.doc.set(doc);
        Ok(self.doc.get().expect("документ только что разобран"))
    }
}

/// Убирает запись из кэша — по самой записи, а не по пути.
fn forget(entry: &Arc<Entry>) {
    let mut list = lock();
    list.retain(|other| !Arc::ptr_eq(other, entry));
}

fn entries() -> &'static Mutex<Vec<Arc<Entry>>> {
    static CACHE: OnceLock<Mutex<Vec<Arc<Entry>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock() -> MutexGuard<'static, Vec<Arc<Entry>>> {
    entries().lock().unwrap_or_else(|error| error.into_inner())
}

/// Размер и время изменения файла — по ним запись считается устаревшей.
fn stamp(path: &Path) -> (u64, u128) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|since| since.as_nanos())
        .unwrap_or(0);
    (meta.len(), modified)
}

fn matches(entry: &Entry, path: &Path, password: Option<&str>, stamp: (u64, u128)) -> bool {
    entry.path == path
        && entry.password.as_deref() == password
        && entry.size == stamp.0
        && entry.modified == stamp.1
}

/// Запись кэша: та же запись или новая — без разбора файла.
///
/// Сам документ появляется по первому обращению ([`Entry::document`]), поэтому
/// открытие вкладки ничего не разбирает: страницы рисует PDFium, а объектная
/// модель нужна только правке, формам и вёрстке.
fn entry_for(path: &Path, password: Option<&str>) -> AppResult<Arc<Entry>> {
    let stamp = stamp(path);
    {
        let mut list = lock();
        if let Some(index) = list
            .iter()
            .position(|entry| matches(entry, path, password, stamp))
        {
            // Недавно использованная запись переезжает в конец: при переполнении
            // уходит самая старая.
            let entry = list.remove(index);
            let handle = entry.clone();
            list.push(entry);
            return Ok(handle);
        }
    }
    // Запись создаётся без документа: разбор файла — по первому обращению.
    let fresh = Arc::new(Entry {
        path: path.to_path_buf(),
        password: password.map(str::to_string),
        size: stamp.0,
        modified: stamp.1,
        doc: OnceLock::new(),
    });
    let mut list = lock();
    if let Some(index) = list
        .iter()
        .position(|entry| matches(entry, path, password, stamp))
    {
        // Пока мы создавали запись, тот же документ успел загрузить кто-то ещё.
        let entry = list.remove(index);
        let handle = entry.clone();
        list.push(entry);
        return Ok(handle);
    }
    list.push(fresh.clone());
    while list.len() > MAX_ENTRIES {
        list.remove(0);
    }
    Ok(fresh)
}

/// Документ для чтения: разобранный и нетронутый.
pub fn read<R>(path: &Path, password: Option<&str>, action: impl FnOnce(&Document) -> R) -> AppResult<R> {
    let entry = entry_for(path, password)?;
    let doc = entry.document()?;
    Ok(action(doc))
}

/// Документ для правки: копия разобранного, кэш остаётся нетронутым.
pub fn owned(path: &Path, password: Option<&str>) -> AppResult<Document> {
    let entry = entry_for(path, password)?;
    Ok(entry.document()?.clone())
}

/// Кладёт в кэш документ, только что записанный на диск.
///
/// Правка «на месте» пишет новый файл, и всё, что с ним дальше происходит —
/// признак текстового слоя, список картинок, следующая правка, — разбирало
/// его заново. Разбор большого файла занимает заметную часть правки, хотя в
/// памяти уже лежит ровно то, что на диске.
pub fn seed(path: &Path, password: Option<&str>, doc: Document) {
    let stamp = stamp(path);
    // Файла нет или его размер не читается: запись всё равно не совпала бы ни
    // с одним запросом, а память занимала бы.
    if stamp == (0, 0) {
        return;
    }
    let mut list = lock();
    list.retain(|entry| !(entry.path == path && entry.password.as_deref() == password));
    let cell = OnceLock::new();
    let _ = cell.set(doc);
    list.push(Arc::new(Entry {
        path: path.to_path_buf(),
        password: password.map(str::to_string),
        size: stamp.0,
        modified: stamp.1,
        doc: cell,
    }));
    while list.len() > MAX_ENTRIES {
        list.remove(0);
    }
}

/// Выбрасывает разобранный документ — вкладку закрыли.
pub fn release(path: &Path) {
    lock().retain(|entry| entry.path != path);
}

/// Выбрасывает всё — приложение закрывается.
pub fn release_all() {
    lock().clear();
}

/// Сколько документов сейчас в кэше.
pub fn len() -> usize {
    lock().len()
}
