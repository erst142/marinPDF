//! Отмена долгих операций.
//!
//! Операции этого дерева не знают ни про Tauri, ни про окно: всё, что им нужно
//! знать об остановке, — обычный атомарный флаг. Слой команд регистрирует флаг
//! в реестре заданий, а интерфейс просит остановку одной командой.
//!
//! ## Где проверять
//!
//! На границе страницы, картинки или документа. Внутри одной страницы
//! прерывать нечего: разбор растра или пережатие картинки занимают секунды, а
//! остановка всё равно сработает на следующей границе.
//!
//! ## Что остаётся на диске
//!
//! Остановленная до записи операция не оставляет выходного файла: запись идёт
//! через временный файл рядом с целью, а до неё файл не создаётся вовсе. Там,
//! где результат пишется по частям (нумерация Бейтса, выгрузка таблиц),
//! операция сама убирает уже написанные файлы.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{AppError, AppResult};

/// Флаг, который никогда не взводят: для тестов и вызовов изнутри ядра.
static NEVER_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Наблюдение за отменой: флаг внутрь операции, ошибка отмены наружу.
#[derive(Debug, Clone, Copy)]
pub struct Watch<'a> {
    cancel: &'a AtomicBool,
}

impl<'a> Watch<'a> {
    /// Следить за флагом, который взводит слой команд или пакетный движок.
    pub fn new(cancel: &'a AtomicBool) -> Watch<'a> {
        Watch { cancel }
    }

    /// Остановку уже попросили.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Проверка на границе работы: остановили — выходим ошибкой отмены.
    pub fn check(&self) -> AppResult<()> {
        if self.cancelled() {
            Err(AppError::Cancelled)
        } else {
            Ok(())
        }
    }
}

impl Watch<'static> {
    /// Без отмены — для тестов и вызовов изнутри ядра.
    pub fn quiet() -> Watch<'static> {
        Watch {
            cancel: &NEVER_CANCELLED,
        }
    }
}

/// Тестовый документ с одной страницей и одной строкой текста.
///
/// Нужен тестам отмены: остановленная операция обязана не оставить выходного
/// файла, а проверить это можно только на настоящем пути.
#[cfg(test)]
pub fn sample_pdf(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    use lopdf::{dictionary, Document, Object, Stream};

    std::fs::create_dir_all(dir).expect("временный каталог");
    let path = dir.join(name);
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let content_id = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 72 720 Td (test) Tj ET".to_vec(),
    ));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Resources" => dictionary! {
            "Font" => dictionary! {
                "F1" => dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" }
            }
        },
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page_id)],
            "Count" => 1,
        }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    doc.save(&path).expect("сохранить документ");
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Тихий наблюдатель никогда не останавливает операцию.
    #[test]
    fn quiet_never_cancels() {
        let watch = Watch::quiet();
        assert!(!watch.cancelled());
        assert!(watch.check().is_ok());
    }

    /// Взведённый флаг даёт ошибку отмены с кодом `CANCELLED` — по коду
    /// интерфейс и отличает остановку от сбоя.
    #[test]
    fn raised_flag_gives_cancelled_error() {
        let flag = AtomicBool::new(false);
        let watch = Watch::new(&flag);
        assert!(watch.check().is_ok());
        flag.store(true, Ordering::Relaxed);
        let error = watch.check().expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert_eq!(error.code(), "CANCELLED");
        assert_eq!(error.to_string(), "Операция остановлена");
    }
}
