//! Оцифровка документов: сканеры, снимки с камеры и приведение их к виду,
//! пригодному для чтения и распознавания.
//!
//! ## Два протокола за одной дверью
//!
//! Сканеры в Windows живут в двух непересекающихся мирах. WIA — родная
//! подсистема: её драйвер ставится вместе с домашним МФУ, служба работает в
//! отдельном процессе, свойства читаются с объявленным списком допустимых
//! значений. TWAIN — отраслевой стандарт: на нём держатся производственные
//! протяжные сканеры, и половина того, ради чего их покупают (аппаратное
//! выравнивание, пропуск пустых листов, разделение пачки по штрихкоду),
//! доступна только через него.
//!
//! Интерфейсу об этом знать незачем. Он получает **один** список устройств, у
//! каждого — метка протокола в идентификаторе (`wia:…`, `twain:…`) и признак
//! `backend` для показа. Обратно приходит тот же идентификатор, а здешний
//! фасад разбирает метку и уводит вызов в нужную ветвь. Ни настройки, ни ход
//! работы, ни отмена не различаются: типы у обеих ветвей общие и описаны в
//! [`backend`].
//!
//! ## Порядок опроса
//!
//! Первой всегда спрашивается WIA: её служба живёт своим процессом, отвечает
//! быстро и на домашних МФУ даёт больше возможностей. TWAIN идёт следом и
//! тоже работает через чужой процесс — 32-разрядного посредника
//! ([`twain::worker`]), так что падение драйвера не уносит с собой открытые
//! документы ни в той ветви, ни в этой.
//!
//! Аппарат, видимый по обоим протоколам, попадёт в список дважды — это
//! норма, а не сбой. В самой Windows лежит переходник `wiatwain.ds`,
//! показывающий любое устройство WIA как источник TWAIN, поэтому так выглядит
//! почти каждый домашний МФУ. Различать строки в интерфейсе позволяет метка
//! протокола, и она стоит прямо в имени.

pub mod ai_page;
pub mod backend;
pub mod detect;
pub mod dewarp;
pub mod enhance;
pub mod geometry;
pub mod neural;
pub mod orient;
pub mod orient_ai;
pub mod session;
#[cfg(windows)]
pub mod twain;
pub mod wia;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::error::{AppError, AppResult};

pub use backend::{
    split_id, Backend, BackendNote, ColourMode, PaperSource, Progress, ResolutionRange,
    ScanProgress, ScanReport, ScanRequest, ScannerCapabilities, ScannerDevice, ScannerSupport,
};

/// Опрашивает обе ветви и собирает общий список.
///
/// Отказ одной ветви не отменяет другую: машина без диспетчера TWAIN — это
/// норма, а не поломка, и молчать об этом в интерфейсе не нужно, но и мешать
/// работе со сканером WIA такое молчание не должно.
pub fn support(parent_window: isize) -> ScannerSupport {
    let mut devices = Vec::new();
    let mut notes = Vec::new();

    let (wia_available, wia_result) = wia::probe();
    let wia_note = match wia_result {
        Ok(found) => {
            let count = found.len();
            devices.extend(found);
            if !wia_available {
                Some(
                    "Служба получения изображений Windows недоступна. Проверьте, что служба \
                     «Загрузка изображений Windows (WIA)» запущена."
                        .to_string(),
                )
            } else if count == 0 {
                Some("Устройств WIA не найдено.".to_string())
            } else {
                None
            }
        }
        Err(error) => Some(error.to_string()),
    };
    let wia_count = devices.len() as u32;
    notes.push(BackendNote {
        backend: Backend::Wia,
        available: wia_available,
        devices: wia_count,
        note: wia_note,
    });

    #[cfg(windows)]
    {
        let (twain_available, twain_result) = twain::probe(parent_window);
        let twain_note = match twain_result {
            Ok(found) => {
                let count = found.len();
                devices.extend(found);
                if count == 0 {
                    Some("Источников TWAIN не найдено.".to_string())
                } else {
                    None
                }
            }
            Err(error) => Some(error.to_string()),
        };
        notes.push(BackendNote {
            backend: Backend::Twain,
            available: twain_available,
            devices: devices.len() as u32 - wia_count,
            note: twain_note,
        });
    }
    #[cfg(not(windows))]
    let _ = parent_window;

    let available = notes.iter().any(|note| note.available);
    let note = if !available {
        Some(
            if cfg!(windows) {
                "Ни одна подсистема сканирования недоступна. Проверьте, что служба \
                 «Загрузка изображений Windows (WIA)» запущена, а драйвер сканера установлен."
            } else {
                "Прямое сканирование поддерживается только в Windows."
            }
            .to_string(),
        )
    } else if devices.is_empty() {
        Some(
            "Сканеры не найдены. Подключите устройство, включите его и убедитесь, что \
             установлен драйвер производителя."
                .to_string(),
        )
    } else {
        None
    };

    ScannerSupport {
        available,
        devices,
        note,
        backend_notes: notes,
    }
}

/// Перечисляет устройства обеих ветвей.
pub fn list_devices(parent_window: isize) -> AppResult<Vec<ScannerDevice>> {
    Ok(support(parent_window).devices)
}

/// Показывает системный выбор устройства для указанной ветви.
pub fn select_device(backend: Backend, parent_window: isize) -> AppResult<Option<String>> {
    match backend {
        Backend::Wia => wia::select_device(parent_window),
        #[cfg(windows)]
        Backend::Twain => twain::select_device(parent_window),
        #[cfg(not(windows))]
        Backend::Twain => Err(unsupported()),
    }
}

/// Спрашивает устройство, что оно умеет.
pub fn capabilities(device_id: Option<&str>, parent_window: isize) -> AppResult<ScannerCapabilities> {
    match route(device_id) {
        (Backend::Wia, native) => wia::capabilities(native),
        #[cfg(windows)]
        (Backend::Twain, native) => twain::capabilities(native, parent_window),
        #[cfg(not(windows))]
        (Backend::Twain, _) => {
            let _ = parent_window;
            Err(unsupported())
        }
    }
}

/// Сканирует по заданию, сообщая о ходе работы.
pub fn scan(
    request: &ScanRequest,
    parent_window: isize,
    progress: Progress,
    cancel: Arc<AtomicBool>,
) -> AppResult<ScanReport> {
    let report = match route(request.device_id.as_deref()) {
        (Backend::Wia, native) => wia::scan(request, native, parent_window, progress, cancel),
        #[cfg(windows)]
        (Backend::Twain, native) => {
            twain::scan(request, native, parent_window, progress, cancel)
        }
        #[cfg(not(windows))]
        (Backend::Twain, _) => {
            let _ = (parent_window, progress, cancel);
            Err(unsupported())
        }
    };
    // Разрешение, принятое устройством, запоминаем: по нему лист
    // пересчитывается в пункты при сборке документа, а заявленное в задании
    // разрешение для этого не годится — драйвер мог взять своё.
    if let Ok(report) = &report {
        session::remember_applied_dpi(&report.files, report.dpi);
    }
    report
}

/// Запасной путь: штатный диалог драйвера.
///
/// У WIA он складывает готовые файлы в папку, у TWAIN — показывает окно самого
/// драйвера прямо во время сканирования, поэтому обращение к нему идёт не
/// сюда, а через признак `nativeUi` в задании.
pub fn scan_to_folder(
    device_id: Option<&str>,
    folder: &Path,
    base_name: &str,
    parent_window: isize,
) -> AppResult<Vec<PathBuf>> {
    match route(device_id) {
        (Backend::Wia, native) => wia::scan_to_folder(native, folder, base_name, parent_window),
        (Backend::Twain, _) => Err(AppError::msg(
            "У источников TWAIN окно драйвера открывается прямо при сканировании — \
             включите «Настройки драйвера» в окне сканирования.",
        )),
    }
}

/// Разбирает идентификатор на ветвь и «голое» имя устройства.
fn route(device_id: Option<&str>) -> (Backend, Option<&str>) {
    match device_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => {
            let (backend, native) = split_id(id);
            (backend, Some(native).filter(|value| !value.is_empty()))
        }
        // Устройство не задано: пробуем родную подсистему.
        None => (Backend::Wia, None),
    }
}

#[cfg(not(windows))]
fn unsupported() -> AppError {
    AppError::msg("Протокол TWAIN поддерживается только в Windows.")
}
