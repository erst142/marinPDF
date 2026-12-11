//! Приём страниц от драйвера: обратный вызов, файлы и ход работы.
//!
//! В WIA 2.0 передача **потоковая**: приложение не указывает, куда положить
//! картинку, — оно отдаёт драйверу объект-поток, а тот в него пишет. На каждый
//! лист драйвер просит новый поток (`GetNextStream`) и по ходу дела шлёт
//! сообщения о готовности (`TransferCallback`). Поэтому и постраничная работа
//! автоподатчика, и полоса выполнения получаются даром — надо лишь правильно
//! реализовать один интерфейс.
//!
//! Поток создаётся прямо на файле (`SHCreateStreamOnFileEx`), а не в памяти:
//! снимок в 600 dpi формата A4 — это под сотню мегабайт, и держать пачку
//! таких в памяти ради того, чтобы тут же записать их на диск, незачем.
//!
//! ## Отмена
//!
//! Прервать передачу можно только изнутри обратного вызова, вернув `S_FALSE`.
//! Убивать поток нельзя ни в коем случае: `Download` сейчас находится внутри
//! вызова к службе получения изображений, и её состояние осталось бы
//! разрушенным до перезапуска службы.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Devices::ImageAcquisition::*;
use windows::Win32::System::Com::{IStream, STGM_CREATE, STGM_SHARE_EXCLUSIVE, STGM_WRITE};
use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
use windows::core::{implement, Error as WinError, Result as WinResult, BSTR, HRESULT, PCWSTR};

use crate::scan::backend::ScanProgress;
use crate::error::{AppError, AppResult};
use crate::util;

/// `S_FALSE` — «дальше не надо». Именно так WIA понимает отмену.
const S_FALSE: HRESULT = HRESULT(1);

/// Общее состояние приёма: заполняется в обратном вызове, читается после.
#[derive(Default)]
pub struct TransferState {
    pub files: Vec<PathBuf>,
    /// Путь, выданный последним запросом потока: страница ещё пишется.
    pending: Option<PathBuf>,
    pub cancelled: bool,
    /// Сбои, о которых сообщил драйвер по ходу передачи.
    pub notes: Vec<String>,
}

/// Приёмник страниц.
#[implement(IWiaTransferCallback)]
struct Sink {
    state: Arc<Mutex<TransferState>>,
    folder: PathBuf,
    stem: String,
    extension: &'static str,
    /// Сколько листов ожидается; 0 — «сколько получится».
    expected: u32,
    progress: Arc<dyn Fn(ScanProgress) + Send + Sync>,
    cancel: Arc<AtomicBool>,
}

impl Sink {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Сообщает интерфейсу, где мы находимся.
    fn report(&self, percent: i32, message: &str) {
        let done = self
            .state
            .lock()
            .map(|state| state.files.len() as u32)
            .unwrap_or(0);
        (self.progress)(ScanProgress {
            page: done + 1,
            pages_done: done,
            percent: percent.clamp(0, 100) as u32,
            message: message.to_string(),
        });
    }
}

impl IWiaTransferCallback_Impl for Sink_Impl {
    fn TransferCallback(
        &self,
        _flags: i32,
        params: *const WiaTransferParams,
    ) -> WinResult<()> {
        if self.stopped() {
            if let Ok(mut state) = self.state.lock() {
                state.cancelled = true;
            }
            return Err(WinError::from_hresult(S_FALSE));
        }

        // Указатель приходит от службы; пустым он быть не должен, но проверка
        // дешевле разбирательства с падением в чужом процессе.
        let Some(params) = (unsafe { params.as_ref() }) else {
            return Ok(());
        };

        match params.lMessage as u32 {
            WIA_TRANSFER_MSG_STATUS => {
                self.report(params.lPercentComplete, "Сканирование листа");
            }
            WIA_TRANSFER_MSG_NEW_PAGE => {
                self.report(0, "Подача следующего листа");
            }
            WIA_TRANSFER_MSG_END_OF_STREAM => {
                // Лист дописан: путь, выданный в `GetNextStream`, теперь
                // указывает на готовый файл.
                if let Ok(mut state) = self.state.lock() {
                    if let Some(path) = state.pending.take() {
                        state.files.push(path);
                    }
                }
                let done = self
                    .state
                    .lock()
                    .map(|state| state.files.len() as u32)
                    .unwrap_or(0);
                let message = if self.expected > 0 {
                    format!("Готово листов: {done} из {}", self.expected)
                } else {
                    format!("Готово листов: {done}")
                };
                self.report(100, &message);
            }
            WIA_TRANSFER_MSG_DEVICE_STATUS => {
                if params.hrErrorStatus.is_err() {
                    if let Ok(mut state) = self.state.lock() {
                        state.notes.push(format!(
                            "Устройство сообщило: {}",
                            super::errors::describe_hresult(params.hrErrorStatus)
                        ));
                    }
                }
            }
            WIA_TRANSFER_MSG_END_OF_TRANSFER => {
                self.report(100, "Передача завершена");
            }
            _ => {}
        }

        Ok(())
    }

    fn GetNextStream(
        &self,
        _flags: i32,
        _item_name: &BSTR,
        _full_item_name: &BSTR,
    ) -> WinResult<IStream> {
        if self.stopped() {
            if let Ok(mut state) = self.state.lock() {
                state.cancelled = true;
            }
            return Err(WinError::from_hresult(S_FALSE));
        }

        // Имя даём своё, а не то, что предложил драйвер: у разных моделей оно
        // выглядит как «Flatbed» или «Feeder Front», и в папке пользователя
        // такие имена ничего не объясняют.
        let path = util::unique_path(&self.folder, &self.stem, self.extension);

        let wide: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(Some(0))
            .collect();

        let stream = unsafe {
            SHCreateStreamOnFileEx(
                PCWSTR(wide.as_ptr()),
                STGM_CREATE.0 | STGM_WRITE.0 | STGM_SHARE_EXCLUSIVE.0,
                // 0x80 — FILE_ATTRIBUTE_NORMAL: обычный файл без пометок.
                0x80,
                true,
                None,
            )
        }?;

        if let Ok(mut state) = self.state.lock() {
            state.pending = Some(path);
        }
        Ok(stream)
    }
}

/// Куда и в каком виде складывать полученные листы.
pub struct TransferPlan {
    pub folder: PathBuf,
    pub stem: String,
    /// Расширение файла — должно соответствовать формату, заданному драйверу.
    pub extension: &'static str,
    pub expected: u32,
}

/// Забирает страницы у устройства.
///
/// Вызов блокирующий: `Download` не возвращается, пока драйвер не закончит
/// или пока мы не попросим остановиться. Обратный вызов приходит в этом же
/// потоке — служба обращается к нам, пока мы находимся внутри её вызова, и
/// COM разворачивает обращение прямо здесь.
pub fn download(
    item: &IWiaItem2,
    plan: TransferPlan,
    progress: Arc<dyn Fn(ScanProgress) + Send + Sync>,
    cancel: Arc<AtomicBool>,
) -> AppResult<TransferState> {
    use windows::core::Interface as _;

    std::fs::create_dir_all(&plan.folder)?;

    let transfer: IWiaTransfer = item.cast().map_err(|e| {
        AppError::msg(format!(
            "Устройство не поддерживает потоковую передачу WIA 2.0: {e}"
        ))
    })?;

    let state = Arc::new(Mutex::new(TransferState::default()));
    let sink: IWiaTransferCallback = Sink {
        state: state.clone(),
        folder: plan.folder,
        stem: plan.stem,
        extension: plan.extension,
        expected: plan.expected,
        progress,
        cancel,
    }
    .into();

    let outcome = unsafe { transfer.Download(0, &sink) };
    drop(sink);

    // Состояние забираем через замок, а не разбирая `Arc` на части: держит ли
    // драйвер ещё одну ссылку на приёмник, мы не знаем, и требовать
    // единоличного владения значило бы иногда терять уже полученные листы.
    let mut state = match state.lock() {
        Ok(mut guard) => TransferState {
            files: std::mem::take(&mut guard.files),
            pending: None,
            cancelled: guard.cancelled,
            notes: std::mem::take(&mut guard.notes),
        },
        Err(_) => return Err(AppError::msg("Состояние приёма повреждено")),
    };

    match outcome {
        Ok(()) => {}
        Err(error) if state.cancelled => {
            // Мы сами и попросили остановиться — это не сбой.
            let _ = error;
        }
        Err(error) => {
            // Уже полученные листы не выбрасываем: половина пачки лучше, чем
            // ничего, и пользователю видно, на каком листе всё встало.
            if state.files.is_empty() {
                return Err(AppError::msg(format!(
                    "Сканирование не выполнено. {}",
                    super::errors::describe(&error)
                )));
            }
            state.notes.push(format!(
                "Передача прервана после первых листов. {}",
                super::errors::describe(&error)
            ));
        }
    }

    Ok(state)
}
