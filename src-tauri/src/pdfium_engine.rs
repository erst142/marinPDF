//! Ленивая инициализация движка PDFium.
//!
//! ## Почему PDFium
//!
//! Для растеризации страниц и извлечения текста *с координатами* в экосистеме
//! Rust нет пригодного чистого решения: `pdf-extract` не даёт геометрию и
//! спотыкается на CID-шрифтах, `mupdf-rs` тянет AGPL и сборку C++ из исходников.
//! PDFium — движок, которым Chrome рендерит все PDF в мире; мы подключаем готовый
//! `pdfium.dll` (BSD-3) динамически, поэтому сборка проекта остаётся чистой
//! `cargo build` без vcpkg и без CMake.
//!
//! lopdf используется там, где нужна структура документа (страницы, объекты,
//! шифрование); PDFium — там, где нужны пиксели и текст.

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, OnceLock};
use std::thread::ThreadId;

use pdfium_render::prelude::*;

use crate::error::{AppError, AppResult};

static ENGINE: OnceLock<Result<Pdfium, String>> = OnceLock::new();

/// Вызывается один раз из `setup` Tauri: сообщает, где лежат ресурсы бандла.
///
/// Сам список каталогов живёт в [`crate::util`]: рядом с PDFium к программе
/// приложен ещё и 32-разрядный посредник TWAIN, и искать их надо одинаково.
pub fn set_resource_dir(dir: PathBuf) {
    crate::util::set_resource_dir(dir);
}

/// Перебирает возможные места, где может лежать библиотека PDFium.
fn candidate_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    // Переменная окружения — только для отладки. В собранном приложении она
    // указала бы на любую папку, а значит, на подложенную чужую библиотеку:
    // имя файла не проверяется, а путь задаёт тот, кто запустил программу.
    #[cfg(debug_assertions)]
    {
        if let Some(explicit) = std::env::var_os("MARINPDF_PDFIUM_PATH") {
            out.push(PathBuf::from(explicit));
        }
    }
    out.extend(crate::util::resource_dirs());
    out
}

fn bind() -> Result<Pdfium, String> {
    let mut tried = Vec::new();

    for dir in candidate_paths() {
        // Путь может указывать как на каталог, так и прямо на файл библиотеки.
        let lib = if dir.is_file() {
            dir.clone()
        } else {
            Pdfium::pdfium_platform_library_name_at_path(&dir)
        };
        if !lib.is_file() {
            continue;
        }
        match Pdfium::bind_to_library(&lib) {
            Ok(bindings) => return Ok(Pdfium::new(bindings)),
            Err(e) => tried.push(format!("{} → {e}", lib.display())),
        }
    }

    // Последняя попытка — библиотека, установленная в системе, — есть
    // только при отладке. Загрузка по имени ищет файл в текущем каталоге и в
    // каталоге программы, а значит, находит и подложенную копию.
    #[cfg(debug_assertions)]
    {
        match Pdfium::bind_to_system_library() {
            Ok(bindings) => return Ok(Pdfium::new(bindings)),
            Err(e) => tried.push(format!("системная библиотека → {e}")),
        }
    }

    if tried.is_empty() {
        return Err(
            "Не удалось загрузить pdfium.dll: рядом с программой библиотеки нет".into(),
        );
    }

    Err(format!(
        "Не удалось загрузить pdfium.dll. Проверенные варианты:\n{}",
        tried.join("\n")
    ))
}

/// Глобальный экземпляр движка. `Pdfium` помечен `Send + Sync` самой библиотекой
/// (все вызовы сериализуются внутри при включённой фиче `thread_safe`), поэтому
/// его безопасно держать в статике и раздавать как `&'static`.
pub fn pdfium() -> AppResult<&'static Pdfium> {
    match ENGINE.get_or_init(bind) {
        Ok(p) => Ok(p),
        Err(e) => Err(AppError::Pdfium(e.clone())),
    }
}

pub fn is_available() -> bool {
    pdfium().is_ok()
}

// ---------------------------------------------------------------------------
// Однопоточный доступ
// ---------------------------------------------------------------------------

/// Замок на весь движок.
///
/// PDFium глобален и однопоточен: его состояние живёт в статических
/// переменных самой библиотеки. Два потока, одновременно открывающие
/// документы, это состояние ломают — и ломают **необратимо**. В отладке это
/// выглядело так: пока идут параллельные вызовы, почти все падают с
/// `FormatError`, а после них **любое** открытие в этом процессе возвращает ту
/// же ошибку, хотя файл заведомо исправен и `lopdf` читает его целиком.
///
/// Ровно так и ломался просмотрщик. Растеризацию страницы и разбор текстового
/// слоя он запускает двумя независимыми циклами, каждый уходит в свой поток
/// пула `spawn_blocking` — и они встречаются на одном файле. Миниатюры к тому
/// моменту были уже готовы (их считают один раз, последовательно, при
/// открытии), поэтому панель слева выглядела рабочей, а на самой странице
/// всё сыпалось. Отсюда и жалоба «в миниатюрах открывается, а на основной
/// странице ошибка».
///
/// Замок **повторно входимый**: `ops::diff` держит два документа сразу, и
/// обычный `Mutex` встал бы намертво на второй же строке. Пускать один поток
/// с несколькими документами безопасно — опасны именно разные потоки.
struct Access {
    /// Кто держит замок и сколько раз вошёл.
    owner: Mutex<Option<(ThreadId, usize)>>,
    released: Condvar,
}

static ACCESS: Access = Access {
    owner: Mutex::new(None),
    released: Condvar::new(),
};

/// Пропуск к движку. Пока жив — этот поток единственный, кто трогает PDFium.
struct Pass;

impl Access {
    fn acquire(&'static self) -> Pass {
        let me = std::thread::current().id();
        let mut state = self.owner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            match *state {
                None => {
                    *state = Some((me, 1));
                    return Pass;
                }
                Some((owner, depth)) if owner == me => {
                    *state = Some((owner, depth + 1));
                    return Pass;
                }
                _ => state = self.released.wait(state).unwrap_or_else(|e| e.into_inner()),
            }
        }
    }
}

impl Drop for Pass {
    fn drop(&mut self) {
        let mut state = ACCESS.owner.lock().unwrap_or_else(|e| e.into_inner());
        match *state {
            Some((owner, depth)) if depth > 1 => *state = Some((owner, depth - 1)),
            _ => {
                *state = None;
                ACCESS.released.notify_one();
            }
        }
    }
}

/// Документ PDFium вместе с пропуском к движку.
///
/// Ведёт себя как `PdfDocument` — `Deref` отдаёт его наружу, поэтому места
/// вызова остались прежними. Разница в том, что замок держится ровно столько,
/// сколько живёт документ, и отпускается сам при выходе из области видимости.
pub struct Document {
    // Порядок полей = порядок уничтожения. Документ обязан закрыться раньше,
    // чем отпустится замок, иначе `FPDF_CloseDocument` уедет в чужой поток.
    document: PdfDocument<'static>,
    _pass: Pass,
}

impl Deref for Document {
    type Target = PdfDocument<'static>;

    fn deref(&self) -> &Self::Target {
        &self.document
    }
}

impl DerefMut for Document {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.document
    }
}

/// Открывает документ движком PDFium. Пустой пароль трактуется как «без пароля».
///
/// Возвращённое значение держит замок движка: до его уничтожения ни один
/// другой поток в PDFium не войдёт. Поэтому документ не стоит класть в
/// долгоживущую структуру — читать нужно и отпускать.
pub fn open(path: &Path, password: Option<&str>) -> AppResult<Document> {
    let engine = pdfium()?;
    let password = password.filter(|p| !p.is_empty());
    let pass = ACCESS.acquire();
    let document = engine
        .load_pdf_from_file(path, password)
        .map_err(|e| match e {
            PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
                if password.is_some() {
                    AppError::WrongPassword
                } else {
                    AppError::PasswordRequired
                }
            }
            other => AppError::from(other),
        })?;
    Ok(Document {
        document,
        _pass: pass,
    })
}

/// Открывает документ из байтов в памяти — тот, что собран на ходу и на
/// диск ложиться не должен. Замок движка держится так же, как у [`open`].
pub fn open_bytes(bytes: Vec<u8>) -> AppResult<Document> {
    let engine = pdfium()?;
    let pass = ACCESS.acquire();
    let document = engine.load_pdf_from_byte_vec(bytes, None)?;
    Ok(Document {
        document,
        _pass: pass,
    })
}

/// Пропуск к движку для тех, кто работает с ним напрямую через биндинги.
///
/// Нужен печати: она загружает документ сама, потому что высокоуровневая
/// обёртка не отдаёт наружу дескрипторы `FPDF_PAGE`, а без них страницу не
/// нарисовать в контекст принтера. Правило «один поток на весь процесс» при
/// этом остаётся в силе — отсюда и пропуск.
pub struct EngineGuard(#[allow(dead_code)] Pass);

pub fn lock_engine() -> AppResult<EngineGuard> {
    // Заодно убеждаемся, что библиотека загружена: биндинги живут в статике
    // самой `pdfium-render` и появляются при первом создании `Pdfium`.
    pdfium()?;
    Ok(EngineGuard(ACCESS.acquire()))
}

/// Версия сборки PDFium — показывается в разделе «О программе».
pub fn version_info() -> String {
    if let Some(path) = crate::util::find_resource("pdfium-VERSION.txt") {
        if let Ok(text) = std::fs::read_to_string(path) {
            return text.replace('\n', " ").trim().to_string();
        }
    }
    if pdfium().is_ok() {
        "загружен".to_string()
    } else {
        "недоступен".to_string()
    }
}
