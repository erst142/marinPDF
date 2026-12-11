//! Ветвь WIA: родной протокол Windows для сканеров и камер.
//!
//! ## Почему она основная
//!
//! Драйвер WIA ставится вместе с самим устройством, служба получения
//! изображений живёт в отдельном процессе (падение драйвера не уносит с собой
//! приложение), а настройки читаются как обычные свойства с объявленным
//! списком допустимых значений. Для домашних и офисных МФУ это лучший путь, и
//! пробовать его следует первым.
//!
//! Чего WIA не покрывает — производственные протяжные сканеры: их
//! возможности живут в TWAIN. Обе ветви равноправны и выбираются по метке в
//! идентификаторе устройства (см. [`crate::scan::backend`]).
//!
//! ## Почему своё окно настроек, а не системный диалог
//!
//! Раньше сканирование запускалось штатным диалогом WIA (`GetImageDlg`):
//! драйвер сам спрашивал разрешение и цветность и складывал готовые файлы в
//! папку. Просто, но у этого есть цена — приложение не знает **ничего** о том,
//! что происходит. Ни выбранного разрешения (а от него зависит физический
//! размер страницы в собранном PDF), ни хода работы, ни возможности отменить.
//!
//! Поэтому настройки теперь наши: разрешение из списка, который **назвало
//! само устройство**, цветность, источник бумаги, число листов — и полоса
//! хода работы с отменой. Системный диалог остался запасным путём: драйверы
//! WIA 1.0 через `IWiaDevMgr2` вообще не видны, и для их владельцев это
//! единственная дорога.
//!
//! На системах без Windows модуль компилируется в заглушки.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::error::AppResult;

use super::backend::{Progress, ScanReport, ScanRequest, ScannerCapabilities, ScannerDevice};

#[cfg(windows)]
mod device;
#[cfg(windows)]
mod errors;
#[cfg(windows)]
mod props;
#[cfg(windows)]
mod transfer;

#[cfg(windows)]
use device as platform;

/// Опрашивает подсистему: доступна ли она и какие устройства видит.
pub fn probe() -> (bool, AppResult<Vec<ScannerDevice>>) {
    platform::probe()
}

pub fn list_devices() -> AppResult<Vec<ScannerDevice>> {
    platform::list_devices()
}

pub fn select_device(parent_window: isize) -> AppResult<Option<String>> {
    platform::select_device(parent_window)
}

/// Спрашивает устройство, что оно умеет. Идентификатор — без метки протокола.
pub fn capabilities(device_id: Option<&str>) -> AppResult<ScannerCapabilities> {
    platform::capabilities(device_id)
}

/// Сканирует по заданию, сообщая о ходе работы.
///
/// Дескриптор родительского окна нужен не всегда, а только когда задание
/// просит окно настроек драйвера: без владельца оно уходит за наше окно и
/// выглядит как зависшая программа.
pub fn scan(
    request: &ScanRequest,
    native_id: Option<&str>,
    parent_window: isize,
    progress: Progress,
    cancel: Arc<AtomicBool>,
) -> AppResult<ScanReport> {
    platform::scan(request, native_id, parent_window, progress, cancel)
}

/// Запасной путь: штатный диалог драйвера, файлы попадают в папку.
pub fn scan_to_folder(
    device_id: Option<&str>,
    folder: &Path,
    base_name: &str,
    parent_window: isize,
) -> AppResult<Vec<PathBuf>> {
    platform::scan_to_folder(device_id, folder, base_name, parent_window)
}

// ---------------------------------------------------------------------------
// Заглушки для остальных платформ
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
mod platform {
    use super::*;

    const UNSUPPORTED: &str =
        "Прямое сканирование доступно только в Windows: оно опирается на службу \
         получения изображений WIA. Отсканируйте документ штатной программой \
         производителя и откройте полученные файлы как изображения.";

    pub fn probe() -> (bool, AppResult<Vec<ScannerDevice>>) {
        (false, Ok(Vec::new()))
    }

    pub fn list_devices() -> AppResult<Vec<ScannerDevice>> {
        Ok(Vec::new())
    }

    pub fn select_device(_parent: isize) -> AppResult<Option<String>> {
        Err(crate::error::AppError::msg(UNSUPPORTED))
    }

    pub fn capabilities(_device_id: Option<&str>) -> AppResult<ScannerCapabilities> {
        Err(crate::error::AppError::msg(UNSUPPORTED))
    }

    pub fn scan(
        _request: &ScanRequest,
        _native_id: Option<&str>,
        _parent: isize,
        _progress: Progress,
        _cancel: Arc<AtomicBool>,
    ) -> AppResult<ScanReport> {
        Err(crate::error::AppError::msg(UNSUPPORTED))
    }

    pub fn scan_to_folder(
        _device_id: Option<&str>,
        _folder: &Path,
        _base_name: &str,
        _parent: isize,
    ) -> AppResult<Vec<PathBuf>> {
        Err(crate::error::AppError::msg(UNSUPPORTED))
    }
}
