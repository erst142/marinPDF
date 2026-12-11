//! Подключение к сканеру, чтение его возможностей и запуск работы.
//!
//! ## Про COM
//!
//! Однопоточная модель (STA) обязательна: диалоги WIA — это окна, а окнам
//! нужен цикл сообщений своего потока. В многопоточной модели они просто не
//! откроются. Передача данных в STA работает потому, что обратный вызов
//! приходит, пока мы находимся **внутри** вызова `Download`: COM разворачивает
//! обращение прямо в этом потоке, очередь сообщений для этого не нужна.
//!
//! Весь сеанс COM держится в пределах одной функции, а интерфейсы объявляются
//! после охранника — тогда они гарантированно уничтожаются раньше, чем
//! снимается COM. Обратный порядок однажды уже валил опрос устройств.
//!
//! ## Про порядок настроек
//!
//! Свойства пишутся не в произвольном порядке. Разрешение задаётся раньше
//! границ области: у WIA границы измеряются **в пикселях**, и после смены
//! разрешения их допустимый предел меняется вместе с ним. Сначала выставить
//! область, а потом разрешение — верный способ получить обрезанный лист.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use windows::Win32::Devices::ImageAcquisition::*;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER,
    COINIT_APARTMENTTHREADED, TYMED_FILE,
};
use windows::core::{Interface as _, BSTR, GUID};

use super::props::{self, Allowed};
use super::transfer::{self, TransferPlan};
use crate::scan::backend::{
    join_id, Backend, ColourMode, PaperSource, Progress, ResolutionRange, ScanProgress, ScanReport,
    ScanRequest, ScannerCapabilities, ScannerDevice,
};
use crate::error::{AppError, AppResult};
use crate::util;

/// Инициализирует COM на время работы и корректно закрывает его.
struct ComScope;

impl ComScope {
    fn enter() -> ComScope {
        unsafe {
            // Возвращает S_FALSE, если COM в этом потоке уже поднят, — это
            // не ошибка, парный CoUninitialize всё равно нужен.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        ComScope
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn manager() -> AppResult<IWiaDevMgr2> {
    unsafe {
        CoCreateInstance(&WiaDevMgr2, None, CLSCTX_LOCAL_SERVER).map_err(|e| {
            AppError::msg(format!(
                "Не удалось подключиться к службе получения изображений Windows: {e}. \
                 Проверьте, что служба «Загрузка изображений Windows (WIA)» запущена."
            ))
        })
    }
}

// ---------------------------------------------------------------------------
// Перечисление устройств
// ---------------------------------------------------------------------------

/// Опрашивает подсистему за один COM-сеанс.
///
/// Проверка доступности и перечисление устройств объединены намеренно.
/// Раздельные вызовы означали бы два цикла инициализации и завершения COM
/// подряд, а каждое завершение — это полный демонтаж подсистемы в потоке.
/// Заодно исчезает целый класс ошибок со временем жизни: интерфейсы обязаны
/// быть освобождены строго до `CoUninitialize`, и держать их в пределах
/// одной функции гораздо надёжнее.
pub fn probe() -> (bool, AppResult<Vec<ScannerDevice>>) {
    let _com = ComScope::enter();
    let manager = match manager() {
        Ok(m) => m,
        Err(error) => return (false, Err(error)),
    };
    let devices = enumerate(&manager);
    // Явный сброс: интерфейс обязан уйти раньше, чем ComScope снимет COM.
    drop(manager);
    (true, devices)
}

pub fn list_devices() -> AppResult<Vec<ScannerDevice>> {
    let _com = ComScope::enter();
    let manager = manager()?;
    let devices = enumerate(&manager);
    drop(manager);
    devices
}

fn enumerate(manager: &IWiaDevMgr2) -> AppResult<Vec<ScannerDevice>> {
    let mut devices = Vec::new();
    unsafe {
        let enumerator = match manager.EnumDeviceInfo(WIA_DEVINFO_ENUM_LOCAL as i32) {
            Ok(e) => e,
            // Ни одного устройства — это не ошибка, а обычная ситуация.
            Err(_) => return Ok(devices),
        };

        loop {
            let mut storage: Option<IWiaPropertyStorage> = None;
            let mut fetched = 0u32;
            if enumerator.Next(1, &mut storage, &mut fetched).is_err() || fetched == 0 {
                break;
            }
            let Some(storage) = storage else { break };

            let id = props::read_string(&storage, WIA_DIP_DEV_ID);
            let Some(id) = id else { continue };

            devices.push(ScannerDevice {
                name: props::read_string(&storage, WIA_DIP_DEV_NAME)
                    .unwrap_or_else(|| "Сканер".to_string()),
                description: props::read_string(&storage, WIA_DIP_DEV_DESC).unwrap_or_default(),
                vendor: props::read_string(&storage, WIA_DIP_VEND_DESC).unwrap_or_default(),
                // Наружу идентификатор уходит с меткой протокола: один и тот
                // же аппарат нередко виден и как WIA, и как TWAIN.
                id: join_id(Backend::Wia, &id),
                backend: Backend::Wia,
            });
        }
    }
    Ok(devices)
}

/// Показывает системный выбор устройства и возвращает его идентификатор.
pub fn select_device(parent: isize) -> AppResult<Option<String>> {
    let _com = ComScope::enter();
    let manager = manager()?;

    unsafe {
        let mut device_id = BSTR::new();
        // StiDeviceTypeDefault = 0: показываем все классы устройств.
        match manager.SelectDeviceDlgID(HWND(parent as *mut _), 0, 0, &mut device_id) {
            Ok(()) => {
                let value = device_id.to_string();
                Ok(if value.is_empty() {
                    None
                } else {
                    Some(join_id(Backend::Wia, &value))
                })
            }
            // Пользователь закрыл окно — это не ошибка.
            Err(_) => Ok(None),
        }
    }
}

// ---------------------------------------------------------------------------
// Подключение
// ---------------------------------------------------------------------------

/// Открывает устройство и отдаёт его корневой элемент.
fn open_device(manager: &IWiaDevMgr2, device_id: Option<&str>) -> AppResult<IWiaItem2> {
    let id = match device_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => id.to_string(),
        None => {
            // Устройство не выбрано. Одно — берём его, несколько — просим
            // выбрать: угадывать за пользователя, на каком аппарате лежит его
            // бумага, мы не станем.
            let devices = enumerate(manager)?;
            match devices.len() {
                0 => {
                    return Err(AppError::msg(
                        "Сканеры не найдены. Подключите устройство и включите его.",
                    ))
                }
                // Внутрь службы идёт «голый» идентификатор: метка протокола
                // нужна интерфейсу, а не драйверу.
                1 => crate::scan::backend::split_id(&devices[0].id).1.to_string(),
                _ => {
                    return Err(AppError::msg(
                        "В системе несколько сканеров — выберите нужный в списке.",
                    ))
                }
            }
        }
    };
    let root = unsafe { manager.CreateDevice(0, &BSTR::from(id.as_str())) }.map_err(|e| {
        AppError::msg(format!(
            "Не удалось подключиться к сканеру. {} Проверьте кабель и питание.",
            super::errors::describe(&e)
        ))
    })?;

    Ok(root)
}

/// Первый дочерний элемент указанной категории.
///
/// `None` в качестве категории означает «любой»: часть драйверов не проставляет
/// категорию вовсе, и отбор по ней вернул бы пустоту там, где элемент есть.
unsafe fn first_child(root: &IWiaItem2, category: Option<&GUID>) -> Option<IWiaItem2> {
    unsafe {
        let enumerator = root
            .EnumChildItems(category.map(|guid| guid as *const GUID))
            .ok()?;
        let mut item: Option<IWiaItem2> = None;
        let mut fetched = 0u32;
        if enumerator.Next(1, &mut item, &mut fetched).is_err() || fetched == 0 {
            return None;
        }
        item
    }
}

/// Выбирает элемент, с которого будем снимать: стекло или податчик.
///
/// У WIA 2.0 устройство — это дерево: корень описывает аппарат целиком, а
/// снимают всегда с дочернего элемента. У планшетного МФУ такой элемент один,
/// у протяжного их два или три (стекло, лицевая сторона податчика, оборотная),
/// и свойства у них **разные**: разрешение и допустимые размеры области у
/// податчика свои. Писать настройки в корень бесполезно — драйвер их примет и
/// не применит.
///
/// Если нужной категории нет, берём первый попавшийся сканирующий элемент:
/// лучше отсканировать со стекла и сказать об этом, чем отказать вовсе. А
/// когда дочерних элементов нет совсем — работаем с корнем: так ведут себя
/// простые драйверы, у которых дерево вырождено в одну вершину.
fn pick_source(root: &IWiaItem2, source: PaperSource) -> AppResult<IWiaItem2> {
    let wanted = match source {
        PaperSource::Flatbed => WIA_CATEGORY_FLATBED,
        PaperSource::Feeder | PaperSource::Duplex => WIA_CATEGORY_FEEDER,
    };

    unsafe {
        if let Some(item) = first_child(root, Some(&wanted)) {
            return Ok(item);
        }
        if let Some(item) = first_child(root, None) {
            return Ok(item);
        }
    }

    Ok(root.clone())
}

// ---------------------------------------------------------------------------
// Возможности
// ---------------------------------------------------------------------------

/// Спрашивает у аппарата, что он умеет.
///
/// Читается у самого устройства, а не берётся из общих соображений: список
/// разрешений у планшета и у протяжного сканера различается втрое, и
/// предлагать человеку 1200 dpi там, где предел 600, — значит обещать то,
/// чего не будет.
///
/// Свойства спрашиваются в двух местах, и это не случайность. Подача бумаги и
/// размер стекла — свойства **устройства**: они одни на весь аппарат.
/// Разрешение и цветность — свойства **элемента**: у стекла и податчика они
/// свои.
pub fn capabilities(device_id: Option<&str>) -> AppResult<ScannerCapabilities> {
    let _com = ComScope::enter();
    let manager = manager()?;
    let root = open_device(&manager, device_id)?;

    let root_storage: IWiaPropertyStorage = root
        .cast()
        .map_err(|e| AppError::msg(format!("Свойства устройства недоступны: {e}")))?;

    let mut notes = Vec::new();

    let (name, native_id) = unsafe {
        (
            props::read_string(&root_storage, WIA_DIP_DEV_NAME)
                .unwrap_or_else(|| "Сканер".to_string()),
            props::read_string(&root_storage, WIA_DIP_DEV_ID).unwrap_or_default(),
        )
    };

    // Набор битов: что аппарат умеет по части подачи бумаги.
    let handling =
        unsafe { props::read_i32(&root_storage, WIA_DPS_DOCUMENT_HANDLING_CAPABILITIES) }
            .unwrap_or(0) as u32;
    let has_feeder = handling & FEEDER != 0;
    let has_duplex = handling & DUPLEX != 0;
    let has_flatbed = handling & FLATBED != 0;

    // Размер стекла драйвер называет в тысячных долях дюйма.
    let bed_size_mm = match unsafe {
        (
            props::read_i32(&root_storage, WIA_DPS_HORIZONTAL_BED_SIZE),
            props::read_i32(&root_storage, WIA_DPS_VERTICAL_BED_SIZE),
        )
    } {
        (Some(width), Some(height)) if width > 0 && height > 0 => {
            Some((width as f32 * 0.0254, height as f32 * 0.0254))
        }
        _ => None,
    };

    // Дальше спрашиваем элемент. Берём тот, которым будут пользоваться чаще:
    // стекло, а у протяжного аппарата без стекла — податчик.
    let preferred = if has_flatbed || !has_feeder {
        PaperSource::Flatbed
    } else {
        PaperSource::Feeder
    };
    let item = pick_source(&root, preferred)?;
    let has_feeder_item = unsafe { first_child(&root, Some(&WIA_CATEGORY_FEEDER)) }.is_some();

    let item_storage: IWiaPropertyStorage = item
        .cast()
        .map_err(|e| AppError::msg(format!("Свойства элемента сканирования недоступны: {e}")))?;

    let (resolutions, resolution_range) = match unsafe { props::allowed(&item_storage, WIA_IPS_XRES) }
    {
        Allowed::List(values) => {
            let mut values: Vec<u32> = values
                .into_iter()
                .filter(|value| *value > 0)
                .map(|value| value as u32)
                .collect();
            values.sort_unstable();
            values.dedup();
            (values, None)
        }
        Allowed::Range { min, max, step } => (
            Vec::new(),
            Some(ResolutionRange {
                min: min.max(0) as u32,
                max: max.max(0) as u32,
                step: step.max(1) as u32,
            }),
        ),
        Allowed::Any => {
            notes.push("Устройство не сообщило список разрешений.".to_string());
            (Vec::new(), None)
        }
    };

    let colour_modes = match unsafe { props::allowed(&item_storage, WIA_IPA_DATATYPE) } {
        Allowed::List(values) => {
            let mut modes = Vec::new();
            for value in values {
                let mode = if value == WIA_DATA_COLOR as i32 {
                    Some(ColourMode::Colour)
                } else if value == WIA_DATA_GRAYSCALE as i32 {
                    Some(ColourMode::Grayscale)
                } else if value == WIA_DATA_THRESHOLD as i32 {
                    Some(ColourMode::BlackAndWhite)
                } else {
                    // Растровые и палитровые режимы в документ всё равно
                    // пойдут через один из трёх основных.
                    None
                };
                if let Some(mode) = mode {
                    if !modes.contains(&mode) {
                        modes.push(mode);
                    }
                }
            }
            modes
        }
        // Диапазон для перечня режимов бессмыслен, а молчание — не запрет.
        _ => Vec::new(),
    };

    if colour_modes.is_empty() {
        notes.push("Устройство не сообщило список режимов цветности.".to_string());
    }

    // Интерфейсы обязаны уйти раньше, чем ComScope снимет COM.
    drop(item_storage);
    drop(root_storage);
    drop(item);
    drop(root);
    drop(manager);

    Ok(ScannerCapabilities {
        device_id: join_id(Backend::Wia, &native_id),
        name,
        backend: Backend::Wia,
        resolutions,
        resolution_range,
        colour_modes,
        // Планшет считаем имеющимся, пока не доказано обратное: аппарат,
        // объявивший только податчик, — редкость, а лишний запрет обиднее
        // лишней возможности.
        has_flatbed: has_flatbed || !has_feeder_item,
        has_feeder,
        has_duplex,
        bed_size_mm,
        // Штатный диалог драйвера у WIA есть всегда.
        has_native_ui: true,
        notes,
    })
}

// ---------------------------------------------------------------------------
// Настройка и сканирование
// ---------------------------------------------------------------------------

/// Что в итоге приняло устройство.
struct Applied {
    dpi: u32,
    extension: &'static str,
}

/// Переносит задание в свойства устройства.
///
/// Отказ на отдельном свойстве — обычное дело: далеко не каждый драйвер умеет
/// каждое. Такие отказы копятся в примечаниях, а работа продолжается: лучше
/// отсканировать с настройками по умолчанию и сказать об этом, чем не
/// отсканировать вовсе.
fn apply_settings(
    item: &IWiaPropertyStorage,
    root: &IWiaPropertyStorage,
    request: &ScanRequest,
    notes: &mut Vec<String>,
) -> Applied {
    unsafe {
        // 1. Источник бумаги и число листов — свойства устройства целиком.
        let handling = match request.source {
            PaperSource::Flatbed => FLATBED,
            PaperSource::Feeder => FEEDER,
            PaperSource::Duplex => FEEDER | DUPLEX,
        };
        if let Err(error) = props::write_i32(
            root,
            WIA_IPS_DOCUMENT_HANDLING_SELECT,
            handling as i32,
        ) {
            notes.push(format!("Источник бумаги задать не удалось ({error})."));
        }
        if request.source != PaperSource::Flatbed {
            // 0 — «пока бумага не кончится»: именно так WIA понимает пачку.
            if let Err(error) = props::write_i32(root, WIA_IPS_PAGES, request.pages as i32) {
                notes.push(format!("Число листов задать не удалось ({error})."));
            }
        }

        // 2. Цветность.
        let datatype = match request.colour {
            ColourMode::Colour => WIA_DATA_COLOR,
            ColourMode::Grayscale => WIA_DATA_GRAYSCALE,
            ColourMode::BlackAndWhite => WIA_DATA_THRESHOLD,
        } as i32;
        let datatype = match props::allowed(item, WIA_IPA_DATATYPE).nearest(datatype) {
            Some(other) => {
                notes.push(format!(
                    "Устройство не умеет выбранную цветность — снимок будет в режиме {other}."
                ));
                other
            }
            None => datatype,
        };
        if let Err(error) = props::write_i32(item, WIA_IPA_DATATYPE, datatype) {
            notes.push(format!("Цветность задать не удалось ({error})."));
        }

        // 3. Разрешение — до границ области.
        let desired = request.dpi.clamp(50, 4800) as i32;
        let dpi = match props::allowed(item, WIA_IPS_XRES).nearest(desired) {
            Some(other) => {
                notes.push(format!(
                    "Устройство не поддерживает {desired} dpi — сканируем в {other} dpi."
                ));
                other
            }
            None => desired,
        };
        for property in [WIA_IPS_XRES, WIA_IPS_YRES] {
            if let Err(error) = props::write_i32(item, property, dpi) {
                notes.push(format!("Разрешение задать не удалось ({error})."));
                break;
            }
        }

        // Яркость и контраст мы устройству не задаём: подстройка делается по
        // готовому снимку, в `scan::enhance`, — там её видно и можно отменить.

        // 4. Область — во весь доступный размер, уже в пикселях нового
        //    разрешения. Начало отсчёта обнуляем: драйвер мог оставить
        //    сдвиг от прошлого сеанса.
        let _ = props::write_i32(item, WIA_IPS_XPOS, 0);
        let _ = props::write_i32(item, WIA_IPS_YPOS, 0);
        for property in [WIA_IPS_XEXTENT, WIA_IPS_YEXTENT] {
            if let Allowed::Range { max, .. } = props::allowed(item, property) {
                let _ = props::write_i32(item, property, max);
            }
        }

        // 5. Формат и способ передачи.
        //
        // BMP берём как основной: его понимает любой драйвер, и сжатия с
        // потерями в исходнике оцифровки быть не должно. Но цветной лист в
        // 600 dpi — это уже сотня мегабайт несжатого растра, а в 1200 dpi
        // почти полгигабайта, и дальше по конвейеру такой файл только мешает.
        // Поэтому на высоких разрешениях просим JPEG и **проверяем**, что
        // драйвер согласился: часть моделей молча оставляет свой формат.
        let prefer_jpeg = dpi >= 600 && request.colour == ColourMode::Colour;
        let wanted = if prefer_jpeg {
            WiaImgFmt_JPEG
        } else {
            WiaImgFmt_BMP
        };
        if let Err(error) = props::write_guid(item, WIA_IPA_FORMAT, wanted) {
            notes.push(format!("Формат файла задать не удалось ({error})."));
        }
        if let Err(error) = props::write_i32(item, WIA_IPA_TYMED, TYMED_FILE.0) {
            notes.push(format!("Способ передачи задать не удалось ({error})."));
        }

        // Расширение берём из того, что устройство подтвердило, а не из того,
        // что мы просили: иначе имя файла разошлось бы с содержимым.
        let actual = props::read_guid(item, WIA_IPA_FORMAT).unwrap_or(wanted);
        let extension = if actual == WiaImgFmt_JPEG {
            "jpg"
        } else if actual == WiaImgFmt_PNG {
            "png"
        } else if actual == WiaImgFmt_TIFF {
            "tif"
        } else {
            "bmp"
        };
        if prefer_jpeg && actual != WiaImgFmt_JPEG {
            notes.push(
                "Устройство не умеет отдавать JPEG — лист придёт несжатым и займёт \
                 заметно больше места."
                    .into(),
            );
        }

        Applied {
            dpi: dpi.max(1) as u32,
            extension,
        }
    }
}

pub fn scan(
    request: &ScanRequest,
    native_id: Option<&str>,
    parent: isize,
    progress: Progress,
    cancel: Arc<AtomicBool>,
) -> AppResult<ScanReport> {
    let _com = ComScope::enter();
    let manager = manager()?;
    let root = open_device(&manager, native_id)?;

    // Окно драйвера сканирует само, и наши свойства ему не указ. Применить
    // их и тут же показать окно — значит показать человеку одно, а сделать
    // другое, поэтому свернуть сюда надо до всякой настройки.
    if request.native_ui {
        return native_dialog(&root, request, parent, &progress);
    }

    let item = pick_source(&root, request.source)?;

    let item_storage: IWiaPropertyStorage = item
        .cast()
        .map_err(|e| AppError::msg(format!("Свойства элемента сканирования недоступны: {e}")))?;
    let root_storage: IWiaPropertyStorage = root
        .cast()
        .map_err(|e| AppError::msg(format!("Свойства устройства недоступны: {e}")))?;

    let mut notes = Vec::new();
    let applied = apply_settings(&item_storage, &root_storage, request, &mut notes);

    let folder = match request.folder.as_deref().map(str::trim) {
        Some(folder) if !folder.is_empty() => PathBuf::from(folder),
        _ => util::scratch_dir("scan")?,
    };

    progress(ScanProgress {
        page: 1,
        pages_done: 0,
        percent: 0,
        message: "Сканер готовится".into(),
    });

    let state = transfer::download(
        &item,
        TransferPlan {
            folder,
            stem: crate::scan::backend::resolve_stem(&request.name_template),
            extension: applied.extension,
            expected: request.pages,
        },
        progress,
        cancel,
    )?;

    notes.extend(state.notes.iter().cloned());
    if state.files.is_empty() && !state.cancelled {
        notes.push(
            "Устройство не передало ни одного листа. Проверьте, что бумага лежит на стекле \
             или в лотке."
                .into(),
        );
    }

    Ok(ScanReport {
        files: state.files.iter().map(|path| util::path_str(path)).collect(),
        dpi: applied.dpi,
        notes,
        cancelled: state.cancelled,
    })
}

/// Отдаёт сканирование окну самого драйвера.
///
/// `IWiaItem2::DeviceDlg` показывает окно производителя (а если своего у
/// драйвера нет — общее окно Windows) и **сам** же сканирует: готовые файлы
/// он складывает в названную папку и возвращает их пути. Наш путь через
/// свойства и `transfer::download` при этом не задействован вовсе.
///
/// Нужно это ровно за тем же, за чем и в ветви TWAIN: аппаратное
/// выравнивание, калибровка, слайд-адаптер и прочие возможности конкретной
/// модели в общий набор свойств WIA не укладываются, и добраться до них можно
/// только через родное окно.
///
/// Три вещи, каждая из которых иначе стоила бы отладки:
///
/// * **Дескриптор окна обязателен.** Без владельца модальное окно драйвера
///   уходит за наше и выглядит как зависшая программа: нажатия оно не
///   принимает, а показать себя не может.
/// * **Массив путей освобождаем сами.** Он выделен системой; строки и сам
///   массив живут до нашего `CoTaskMemFree` — см. [`take_paths`].
/// * **Разрешение спрашиваем у устройства после диалога.** В окне человек мог
///   выбрать что угодно, а от разрешения зависит физический размер листа в
///   собранном PDF. Своё же запрошенное значение здесь — заведомая ложь.
fn native_dialog(
    root: &IWiaItem2,
    request: &ScanRequest,
    parent: isize,
    progress: &Progress,
) -> AppResult<ScanReport> {
    let folder = match request.folder.as_deref().map(str::trim) {
        Some(folder) if !folder.is_empty() => PathBuf::from(folder),
        _ => util::scratch_dir("scan")?,
    };
    std::fs::create_dir_all(&folder)?;

    progress(ScanProgress {
        page: 1,
        pages_done: 0,
        percent: 0,
        message: "Открыто окно настроек драйвера".into(),
    });

    let mut notes = Vec::new();
    let files = unsafe {
        let folder_arg = BSTR::from(folder.to_string_lossy().as_ref());
        let name_arg = BSTR::from(crate::scan::backend::resolve_stem(&request.name_template));

        let mut count: i32 = 0;
        let mut paths: *mut BSTR = std::ptr::null_mut();

        root.DeviceDlg(
            0,
            HWND(parent as *mut _),
            &folder_arg,
            &name_arg,
            &mut count,
            &mut paths,
            None,
        )
        .map_err(|e| {
            AppError::msg(format!(
                "Окно настроек драйвера не отработало. {}",
                super::errors::describe(&e)
            ))
        })?;

        take_paths(paths, count)
    };

    // Пустой список — это закрытое окно. Отличить отказ устройства от отмены
    // человеком здесь нельзя: и то и другое драйвер отдаёт как «ноль файлов»,
    // а называть отменой чужую неудачу честнее, чем наоборот.
    let cancelled = files.is_empty();

    let dpi = pick_source(root, request.source)
        .ok()
        .and_then(|item| item.cast::<IWiaPropertyStorage>().ok())
        .and_then(|storage| unsafe { props::read_i32(&storage, WIA_IPS_XRES) })
        .filter(|value| *value > 0)
        .map(|value| value as u32)
        .unwrap_or_else(|| {
            notes.push(
                "Разрешение, выбранное в окне драйвера, узнать не удалось — в свойствах \
                 показано запрошенное."
                    .into(),
            );
            request.dpi
        });

    Ok(ScanReport {
        files: files.iter().map(|path| util::path_str(path)).collect(),
        dpi,
        notes,
        cancelled,
    })
}

/// Забирает пути из массива, выделенного системой, и освобождает его.
///
/// Строки и сам массив выделены на стороне WIA: не освободить их — значит
/// оставлять мусор в памяти после каждого сканирования через диалог.
///
/// # Safety
///
/// `paths` — либо пустой указатель, либо массив из `count` строк `BSTR`,
/// выделенный `CoTaskMemAlloc`; после вызова он недействителен.
unsafe fn take_paths(paths: *mut BSTR, count: i32) -> Vec<PathBuf> {
    let count = count.max(0) as isize;
    let mut files = Vec::with_capacity(count as usize);
    if paths.is_null() {
        return files;
    }

    unsafe {
        for index in 0..count {
            let text = (*paths.offset(index)).to_string();
            if !text.is_empty() {
                files.push(PathBuf::from(text));
            }
        }
        for index in 0..count {
            std::ptr::drop_in_place(paths.offset(index));
        }
        windows::Win32::System::Com::CoTaskMemFree(Some(paths as *const _));
    }

    files
}

// ---------------------------------------------------------------------------
// Запасной путь: штатный диалог драйвера
// ---------------------------------------------------------------------------

/// Запускает диалог WIA; готовые файлы попадают в папку.
///
/// Нужен там, где своё окно не поможет: драйверы WIA 1.0 через `IWiaDevMgr2`
/// не перечисляются вовсе, а некоторые модели показывают в своём диалоге
/// возможности, которых нет в общем наборе свойств, — двусторонний слайд-
/// адаптер, калибровку, собственные профили.
pub fn scan_to_folder(
    device_id: Option<&str>,
    folder: &Path,
    base_name: &str,
    parent: isize,
) -> AppResult<Vec<PathBuf>> {
    std::fs::create_dir_all(folder)?;
    let _com = ComScope::enter();
    let manager = manager()?;

    unsafe {
        let device = BSTR::from(device_id.unwrap_or(""));
        let folder_arg = BSTR::from(folder.to_string_lossy().as_ref());
        let name_arg = BSTR::from(base_name);

        let mut count: i32 = 0;
        let mut paths: *mut BSTR = std::ptr::null_mut();
        let mut item: Option<IWiaItem2> = None;

        manager
            .GetImageDlg(
                0,
                &device,
                HWND(parent as *mut _),
                &folder_arg,
                &name_arg,
                &mut count,
                &mut paths,
                &mut item,
            )
            .map_err(|e| {
                AppError::msg(format!(
                    "Сканирование не выполнено. {}",
                    super::errors::describe(&e)
                ))
            })?;

        Ok(take_paths(paths, count))
    }
}
