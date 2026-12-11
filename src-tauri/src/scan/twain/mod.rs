//! Ветвь TWAIN: протокол корпоративных и потоковых сканеров.
//!
//! ## Зачем он нужен рядом с WIA
//!
//! WIA родная для Windows и покрывает домашние МФУ. Но производственные
//! аппараты — Fujitsu fi, Kodak i-серия, Canon DR — живут в мире TWAIN, и там
//! остаётся всё, ради чего их покупают: пропуск пустых листов, аппаратное
//! выравнивание, двойная подача с ультразвуковым контролем, разделение пачки
//! по штрихкоду. Драйверы WIA у таких моделей либо урезанные, либо их нет
//! вовсе.
//!
//! Есть и обратный случай, встречающийся куда чаще: в самой Windows лежит
//! переходник `wiatwain.ds`, показывающий **любое** устройство WIA как
//! источник TWAIN. Через него домашний МФУ доступен по обоим протоколам.
//!
//! ## Здесь только клиент
//!
//! Ни одного вызова к протоколу в этом файле нет. Всё общение с драйвером
//! вынесено в отдельный 32-разрядный процесс (`src-tauri/twain-worker`), а
//! здесь — перевод его событий в общие типы интерфейса. Две причины, и каждой
//! хватило бы по отдельности:
//!
//! **Разрядность.** Драйвер TWAIN исполняется внутри адресного пространства
//! приложения, и 64-разрядный процесс не загрузит 32-разрядную библиотеку.
//! Устаревший диспетчер `TWAIN_32.DLL` — тот самый, через который виден
//! переходник `wiatwain.ds`, — существует только в 32 разрядах. На машине
//! разработки это и наблюдается: из 64 разрядов ветвь пуста, из 32 —
//! находится «Сетевой МФУ».
//!
//! **Изоляция.** Обращение к чужой памяти внутри драйвера — исключение
//! уровня системы, а не паника: `catch_unwind` его не ловит, и приложение
//! просто исчезает вместе с открытыми документами. Чужое адресное
//! пространство — единственная настоящая защита.
//!
//! Граница узкая: сюда посредник отдаёт готовые события, растр приходит через
//! общую память ([`shm`]), а словарь обмена описан в [`proto`].

#![cfg(windows)]

pub mod dib;
pub mod ffi;
pub mod proto;
pub mod session;
pub mod shm;
pub mod worker;

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use image::{DynamicImage, GrayImage, RgbImage};

use self::proto::{Command, Event, Job, Pixel};
use self::worker::Worker;
use super::backend::{
    join_id, Backend, ColourMode, PaperSource, Progress, ResolutionRange, ScanProgress, ScanReport,
    ScanRequest, ScannerCapabilities, ScannerDevice,
};
use crate::error::{AppError, AppResult};
use crate::util;

/// Проверяет доступность протокола и перечисляет источники.
///
/// Первое значение — «протокол в принципе доступен». Оно отличает три разных
/// положения дел, которые в интерфейсе выглядели бы одинаково пустым списком:
/// посредник не собран, диспетчер источников не установлен, источников нет.
pub fn probe(_parent: isize) -> (bool, AppResult<Vec<ScannerDevice>>) {
    if worker::locate().is_none() {
        return (false, Err(AppError::msg(worker::missing_note())));
    }

    match ask_for_devices() {
        Ok(devices) => (true, Ok(devices)),
        // Диспетчер не установлен — это не поломка, а обычное состояние
        // машины, где нет ни одного сканера с драйвером TWAIN.
        Err(error) => (false, Err(error)),
    }
}

fn ask_for_devices() -> AppResult<Vec<ScannerDevice>> {
    let mut worker = Worker::start()?;
    worker.send(&Command::List)?;

    let mut devices = Vec::new();
    loop {
        match worker.next(worker::HANDSHAKE, None)? {
            Event::Ready { .. } => {}
            Event::Devices { items, note } => {
                for item in items {
                    devices.push(ScannerDevice {
                        id: join_id(Backend::Twain, &item.name),
                        description: item.family,
                        vendor: item.vendor,
                        name: item.name,
                        backend: Backend::Twain,
                    });
                }
                if let Some(note) = note {
                    // Оборванное перечисление — это отказ, а не пустой список.
                    if devices.is_empty() {
                        return Err(AppError::msg(note));
                    }
                }
                break;
            }
            Event::Failed { message } => return Err(AppError::msg(message)),
            _ => {}
        }
    }

    worker.finish();
    Ok(devices)
}

pub fn list_devices(parent: isize) -> AppResult<Vec<ScannerDevice>> {
    probe(parent).1
}

/// Показывает системный выбор источника.
pub fn select_device(_parent: isize) -> AppResult<Option<String>> {
    let mut worker = Worker::start()?;
    worker.send(&Command::Select)?;

    loop {
        // Окно выбора показывает сам диспетчер, и человек может думать
        // сколько угодно: признак жизни от посредника продолжает идти.
        match worker.next(worker::SILENCE, None)? {
            Event::Ready { .. } => {}
            Event::Selected { name } => {
                worker.finish();
                return Ok(name.map(|name| join_id(Backend::Twain, &name)));
            }
            Event::Failed { message } => return Err(AppError::msg(message)),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Возможности
// ---------------------------------------------------------------------------

pub fn capabilities(name: Option<&str>, _parent: isize) -> AppResult<ScannerCapabilities> {
    let mut worker = Worker::start()?;
    worker.send(&Command::Capabilities {
        name: name.map(str::to_string),
    })?;

    loop {
        match worker.next(worker::SILENCE, None)? {
            Event::Ready { .. } => {}
            Event::Capabilities(caps) => {
                let colour_modes = caps.colours.iter().map(|mode| from_colour(*mode)).collect();
                let result = ScannerCapabilities {
                    device_id: join_id(Backend::Twain, &caps.name),
                    name: caps.name,
                    backend: Backend::Twain,
                    resolutions: caps.resolutions,
                    resolution_range: caps.range.map(|[min, max, step]| ResolutionRange {
                        min,
                        max,
                        step,
                    }),
                    colour_modes,
                    // Плоское стекло есть почти всегда; протяжные аппараты
                    // честно скажут об этом отсутствием податчика.
                    has_flatbed: true,
                    has_feeder: caps.feeder,
                    has_duplex: caps.duplex,
                    // Размер стекла TWAIN отдаёт не числом, а перечнем
                    // форматов — подсказку про размер листа строим не здесь.
                    bed_size_mm: None,
                    has_native_ui: true,
                    notes: caps.notes,
                };
                worker.finish();
                return Ok(result);
            }
            Event::Failed { message } => return Err(AppError::msg(message)),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Сканирование
// ---------------------------------------------------------------------------

pub fn scan(
    request: &ScanRequest,
    native_name: Option<&str>,
    _parent: isize,
    progress: Progress,
    cancel: Arc<AtomicBool>,
) -> AppResult<ScanReport> {
    let folder = match request.folder.as_deref().map(str::trim) {
        Some(folder) if !folder.is_empty() => PathBuf::from(folder),
        _ => util::scratch_dir("scan")?,
    };
    std::fs::create_dir_all(&folder)?;
    let stem = super::backend::resolve_stem(&request.name_template);

    let mut worker = Worker::start()?;
    worker.send(&Command::Scan(Job {
        name: native_name.map(str::to_string),
        dpi: request.dpi,
        colour: to_colour(request.colour),
        source: to_paper(request.source),
        pages: request.pages,
        native_ui: request.native_ui,
    }))?;

    let mut files: Vec<PathBuf> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    let report = loop {
        // Пока открыто окно драйвера, человек может настраивать сколько
        // угодно — тишиной это не считается, признак жизни идёт своим чередом.
        match worker.next(worker::SILENCE, Some(&cancel))? {
            Event::Ready { .. } => {}
            Event::Progress {
                page,
                pages_done,
                percent,
                message,
            } => progress(ScanProgress {
                page,
                pages_done,
                percent,
                message,
            }),
            Event::Frame(frame) => {
                let outcome = collect(&frame, &folder, &stem);
                // Подтверждаем в любом случае: посредник ждёт нас, держа
                // секцию открытой, и молчание после неудачи заперло бы его до
                // истечения срока.
                let _ = worker.send(&Command::Ack);
                match outcome {
                    Ok(path) => files.push(path),
                    Err(error) => {
                        if files.is_empty() {
                            return Err(error);
                        }
                        notes.push(format!("Лист принять не удалось: {error}"));
                    }
                }
            }
            Event::Done {
                dpi,
                notes: theirs,
                cancelled,
            } => {
                notes.extend(theirs);
                break ScanReport {
                    files: files.iter().map(|path| util::path_str(path)).collect(),
                    dpi,
                    notes,
                    cancelled,
                };
            }
            Event::Failed { message } => return Err(AppError::msg(message)),
            _ => {}
        }
    };

    worker.finish();
    Ok(report)
}

/// Забирает лист из общей памяти и кладёт его на диск.
fn collect(frame: &proto::Frame, folder: &std::path::Path, stem: &str) -> AppResult<PathBuf> {
    let expected = (frame.width as u64)
        .checked_mul(frame.height as u64)
        .and_then(|value| value.checked_mul(frame.kind.channels() as u64))
        .ok_or_else(|| AppError::msg("Размеры листа не сходятся."))?;

    // Описание кадра приходит из чужого процесса, и доверять ему на слово
    // нельзя: по этому числу выделяется память и отображается секция.
    if expected != frame.len {
        return Err(AppError::msg(format!(
            "Описание листа противоречиво: заявлено {} байт при размере {}×{}.",
            frame.len, frame.width, frame.height
        )));
    }
    if expected == 0 || expected > 2 * 1024 * 1024 * 1024 {
        return Err(AppError::msg(
            "Размер листа выходит за разумные пределы — приём отменён.",
        ));
    }

    let section = shm::Section::open(&frame.section, expected as usize)?;
    let bytes = section.bytes().to_vec();
    // Отображение отпускаем сразу: посредник ждёт подтверждения, чтобы
    // освободить свою половину.
    drop(section);

    let image = match frame.kind {
        Pixel::Gray8 => GrayImage::from_raw(frame.width, frame.height, bytes)
            .map(DynamicImage::ImageLuma8),
        Pixel::Rgb8 => {
            RgbImage::from_raw(frame.width, frame.height, bytes).map(DynamicImage::ImageRgb8)
        }
    }
    .ok_or_else(|| AppError::msg("Лист не удалось собрать из полученных пикселей."))?;

    save(&image, folder, stem)
}

/// Сохраняет полученный лист.
///
/// Полутона и чёрно-белое идут в PNG: сжатие без потерь, а для текста оно ещё
/// и заметно лучше JPEG по размеру. Цвет — в JPEG: несжатый лист A4 в 600 dpi
/// весит под сотню мегабайт, и держать такое на диске между сканированием и
/// сборкой документа незачем.
fn save(image: &DynamicImage, folder: &std::path::Path, stem: &str) -> AppResult<PathBuf> {
    let colour = !matches!(image, DynamicImage::ImageLuma8(_));
    let extension = if colour { "jpg" } else { "png" };
    let path = util::unique_path(folder, stem, extension);

    if colour {
        // Лист появляется на месте целиком: прерванное сохранение не должно
        // оставлять в папке человека половину картинки.
        util::write_via_temp(&path, |temp| {
            let file = std::fs::File::create(temp)?;
            let mut writer = std::io::BufWriter::new(file);
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut writer, 90);
            encoder
                .encode_image(&image.to_rgb8())
                .map_err(|e| AppError::msg(format!("Не удалось сохранить лист: {e}")))?;
            std::io::Write::flush(&mut writer)?;
            Ok(())
        })?;
    } else {
        util::write_via_temp(&path, |temp| {
            image
                .save(temp)
                .map_err(|e| AppError::msg(format!("Не удалось сохранить лист: {e}")))?;
            Ok(())
        })?;
    }

    Ok(path)
}

// ---------------------------------------------------------------------------
// Перевод общих типов в словарь протокола
// ---------------------------------------------------------------------------

fn to_colour(mode: ColourMode) -> proto::Colour {
    match mode {
        ColourMode::Colour => proto::Colour::Colour,
        ColourMode::Grayscale => proto::Colour::Grayscale,
        ColourMode::BlackAndWhite => proto::Colour::BlackAndWhite,
    }
}

fn from_colour(mode: proto::Colour) -> ColourMode {
    match mode {
        proto::Colour::Colour => ColourMode::Colour,
        proto::Colour::Grayscale => ColourMode::Grayscale,
        proto::Colour::BlackAndWhite => ColourMode::BlackAndWhite,
    }
}

fn to_paper(source: PaperSource) -> proto::Paper {
    match source {
        PaperSource::Flatbed => proto::Paper::Flatbed,
        PaperSource::Feeder => proto::Paper::Feeder,
        PaperSource::Duplex => proto::Paper::Duplex,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Словари обеих сторон обязаны совпадать значение в значение: они
    /// сериализуются в одни и те же строки, и расхождение проявилось бы не
    /// ошибкой сборки, а молча неправильным режимом сканирования.
    #[test]
    fn colour_modes_survive_both_translations() {
        for mode in [
            ColourMode::Colour,
            ColourMode::Grayscale,
            ColourMode::BlackAndWhite,
        ] {
            assert_eq!(from_colour(to_colour(mode)), mode);
        }
    }

    /// Кадр с неверным описанием не должен доходить до выделения памяти.
    #[test]
    fn a_contradictory_frame_is_refused() {
        let dir = std::env::temp_dir();
        let frame = proto::Frame {
            section: "Local\\marinpdf-twain-нет-такой".into(),
            width: 100,
            height: 100,
            kind: Pixel::Rgb8,
            // Втрое меньше, чем требуют размеры.
            len: 10_000,
        };
        let error = collect(&frame, &dir, "проверка").expect_err("описание противоречиво");
        assert!(
            error.to_string().contains("противоречиво"),
            "получили: {error}"
        );
    }

    /// Отсутствующая секция — это ошибка приёма, а не падение.
    #[test]
    fn a_missing_section_is_an_error_not_a_crash() {
        let dir = std::env::temp_dir();
        let frame = proto::Frame {
            section: "Local\\marinpdf-twain-заведомо-нет".into(),
            width: 4,
            height: 4,
            kind: Pixel::Gray8,
            len: 16,
        };
        assert!(collect(&frame, &dir, "проверка").is_err());
    }
}
