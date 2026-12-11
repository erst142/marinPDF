//! Машина состояний TWAIN.
//!
//! Протокол описывает семь состояний, и переходы между ними разрешены только
//! по одному. Это не формальность: источник, оставленный включённым, держит
//! аппарат занятым для **всех** программ до перезагрузки службы, а иногда и до
//! перезагрузки машины. Поэтому здесь нет ни одного места, где состояние
//! меняется «по дороге»: подъём — явными методами, спуск — в `Drop`, в
//! строго обратном порядке.
//!
//! ```text
//! 1  библиотека не загружена
//! 2  библиотека загружена            Dsm::load
//! 3  диспетчер открыт                MSG_OPENDSM        ←→ MSG_CLOSEDSM
//! 4  источник открыт                 MSG_OPENDS         ←→ MSG_CLOSEDS
//!    (здесь и только здесь настраиваются возможности)
//! 5  источник включён                MSG_ENABLEDS       ←→ MSG_DISABLEDS
//! 6  лист готов к передаче           MSG_XFERREADY
//! 7  передача идёт                   DAT_IMAGENATIVEXFER ←→ MSG_ENDXFER
//! ```
//!
//! ## Про цикл сообщений
//!
//! Пятое состояние держится не ожиданием, а перекачкой сообщений: источник
//! общается с приложением через очередь **того потока, который его включил**.
//! Каждое сообщение сначала показывается источнику
//! (`DAT_EVENT`/`MSG_PROCESSEVENT`), и только если он его не признал, оно идёт
//! обычным путём. Пропустить этот шаг — значит не получить ни `MSG_XFERREADY`,
//! ни закрытия окна драйвера: программа будет ждать вечно, а сканер — гудеть.
//!
//! Вместо `GetMessage` здесь `PeekMessage` с короткой паузой. Причина простая:
//! `GetMessage` засыпает до следующего сообщения, и отмену пришлось бы будить
//! искусственным сообщением в очередь. Пауза в десять миллисекунд между
//! полными разборами очереди не заметна ни человеку, ни окну драйвера.

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use image::DynamicImage;
use windows::Win32::Foundation::{GlobalFree, HGLOBAL};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GHND};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
};

use super::dib::NativeImage;
use super::ffi::*;
use crate::error::{AppError, AppResult};

/// Состояние сеанса по спецификации.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    /// Диспетчер загружен, но не открыт.
    Loaded = 2,
    DsmOpen = 3,
    SourceOpen = 4,
    SourceEnabled = 5,
    TransferReady = 6,
}

/// Что вернул цикл сообщений.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    /// Источник сообщил, что лист готов.
    TransferReady,
    /// Пользователь закрыл окно драйвера.
    Closed,
    /// Нас попросили остановиться.
    Cancelled,
}

/// Разобранное значение возможности.
#[derive(Debug, Clone)]
pub enum Container {
    One {
        item_type: u16,
        value: u32,
    },
    Enumeration {
        item_type: u16,
        items: Vec<u32>,
        current: usize,
    },
    Range {
        item_type: u16,
        min: u32,
        max: u32,
        step: u32,
    },
}

/// Приводит одно значение возможности к общему виду.
///
/// Разрешение приходит числом с фиксированной запятой, всё остальное —
/// целыми; приводим к одному виду, чтобы не размазывать разбор по коду.
///
/// Знак учитывается отдельно. Значения короче слова хранятся в `u32`
/// расширением нулями (см. `read_item`), и у знакового типа отрицательная
/// величина превращается в огромную положительную: −1000 в `TWTY_INT16` стал
/// бы 64536. Разрешению это безразлично — оно неотрицательно, — а вот шкала
/// яркости у части драйверов знаковая и начинается как раз с −1000.
fn to_number(item_type: u16, value: u32) -> f32 {
    match item_type {
        TWTY_FIX32 => TwFix32::from_bits(value).to_f32(),
        TWTY_INT16 => value as u16 as i16 as f32,
        TWTY_INT32 => value as i32 as f32,
        _ => value as f32,
    }
}

impl Container {
    /// Все перечисленные значения как числа с плавающей точкой.
    pub fn numbers(&self) -> Vec<f32> {
        match self {
            Container::One { item_type, value } => vec![to_number(*item_type, *value)],
            Container::Enumeration {
                item_type, items, ..
            } => items.iter().map(|v| to_number(*item_type, *v)).collect(),
            Container::Range { .. } => Vec::new(),
        }
    }

}

/// Сеанс работы с одним источником.
pub struct Session {
    dsm: Dsm,
    app: TwIdentity,
    source: TwIdentity,
    state: State,
    parent: isize,
    /// Признак жизни, подаваемый из цикла разбора сообщений.
    ///
    /// Вызывается **из рабочего потока**, а не из сторожевого, и в этом весь
    /// смысл. Зависший драйвер не возвращает управление из `DS_Entry`, и
    /// признак замолкает вместе с ним; отдельный сторожевой поток в такой
    /// ситуации продолжал бы рапортовать, что всё в порядке. Нужен
    /// посреднику: по нему ядро отличает долгое сканирование от повисшего.
    tick: Option<Box<dyn FnMut()>>,
}

impl Session {
    /// Загружает диспетчер и открывает его (состояния 2 → 3).
    pub fn open(parent: isize) -> AppResult<Session> {
        let dsm = Dsm::load()?;
        let mut session = Session {
            dsm,
            app: app_identity(),
            source: TwIdentity::default(),
            state: State::Loaded,
            parent,
            tick: None,
        };

        // Диспетчеру нужен дескриптор окна-владельца: к нему он привяжет свои
        // диалоги. Передаётся по указателю — так описано в протоколе.
        let mut handle = session.parent;
        let rc = unsafe {
            session.dsm.call(
                &mut session.app,
                None,
                DG_CONTROL,
                DAT_PARENT,
                MSG_OPENDSM,
                &mut handle as *mut isize as *mut c_void,
            )
        };
        if rc != TWRC_SUCCESS {
            return Err(AppError::msg(format!(
                "Диспетчер источников TWAIN не открылся ({}). Переустановите драйвер сканера.",
                describe_rc(rc)
            )));
        }
        session.state = State::DsmOpen;
        Ok(session)
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Как зовётся загруженный диспетчер.
    pub fn dsm_name(&self) -> &'static str {
        self.dsm.name()
    }

    /// Ставит признак жизни, подаваемый из цикла ожидания листа.
    pub fn set_tick(&mut self, tick: Box<dyn FnMut()>) {
        self.tick = Some(tick);
    }

    /// Перечисляет установленные источники.
    ///
    /// Вторым значением возвращается пояснение, если перечисление оборвалось
    /// не по-хорошему. Пустой список сам по себе ничего не объясняет: у него
    /// есть как минимум три разные причины — источников нет вовсе, диспетчер
    /// не смог загрузить ни одного файла `.ds`, драйвер занят другой
    /// программой, — и человеку в интерфейсе они выглядят одинаково.
    /// Признаком конца списка считается только `TWRC_ENDOFLIST`; всё
    /// остальное — отказ, о котором нужно сказать.
    pub fn sources(&mut self) -> (Vec<TwIdentity>, Option<String>) {
        let mut found = Vec::new();
        let mut identity = TwIdentity::default();

        let mut rc = unsafe {
            self.dsm.call(
                &mut self.app,
                None,
                DG_CONTROL,
                DAT_IDENTITY,
                MSG_GETFIRST,
                &mut identity as *mut TwIdentity as *mut c_void,
            )
        };
        while rc == TWRC_SUCCESS {
            found.push(identity);
            identity = TwIdentity::default();
            rc = unsafe {
                self.dsm.call(
                    &mut self.app,
                    None,
                    DG_CONTROL,
                    DAT_IDENTITY,
                    MSG_GETNEXT,
                    &mut identity as *mut TwIdentity as *mut c_void,
                )
            };
        }

        let note = if rc == TWRC_ENDOFLIST {
            None
        } else {
            Some(format!(
                "Перечисление источников оборвалось ({}). {}",
                describe_rc(rc),
                self.condition()
            ))
        };
        (found, note)
    }

    /// Показывает системный выбор источника.
    pub fn select_dialog(&mut self) -> AppResult<Option<String>> {
        let mut identity = TwIdentity::default();
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                None,
                DG_CONTROL,
                DAT_IDENTITY,
                MSG_USERSELECT,
                &mut identity as *mut TwIdentity as *mut c_void,
            )
        };
        match rc {
            TWRC_SUCCESS => Ok(Some(identity.name())),
            // Пользователь закрыл окно — это не ошибка.
            TWRC_CANCEL => Ok(None),
            other => Err(AppError::msg(format!(
                "Выбор источника не выполнен ({})",
                describe_rc(other)
            ))),
        }
    }

    /// Открывает источник по имени; без имени — назначенный по умолчанию
    /// (состояние 3 → 4).
    pub fn open_source(&mut self, product_name: Option<&str>) -> AppResult<()> {
        if self.state != State::DsmOpen {
            return Err(AppError::msg("Источник уже открыт"));
        }

        let mut identity = match product_name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => {
                let found = self
                    .sources()
                    .0
                    .into_iter()
                    .find(|candidate| candidate.name() == name);
                match found {
                    Some(identity) => identity,
                    None => {
                        return Err(AppError::msg(format!(
                            "Источник TWAIN «{name}» не найден. Возможно, устройство отключено \
                             или его драйвер удалён."
                        )))
                    }
                }
            }
            None => {
                let mut identity = TwIdentity::default();
                let rc = unsafe {
                    self.dsm.call(
                        &mut self.app,
                        None,
                        DG_CONTROL,
                        DAT_IDENTITY,
                        MSG_GETDEFAULT,
                        &mut identity as *mut TwIdentity as *mut c_void,
                    )
                };
                if rc != TWRC_SUCCESS {
                    return Err(AppError::msg(
                        "В системе не задан источник TWAIN по умолчанию — выберите сканер \
                         в списке.",
                    ));
                }
                identity
            }
        };

        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                None,
                DG_CONTROL,
                DAT_IDENTITY,
                MSG_OPENDS,
                &mut identity as *mut TwIdentity as *mut c_void,
            )
        };
        if rc != TWRC_SUCCESS {
            let name = identity.name();
            return Err(AppError::msg(format!(
                "Источник «{name}» не открылся ({}). Проверьте, что устройство включено \
                 и не занято другой программой.",
                describe_rc(rc)
            )));
        }

        self.source = identity;
        self.state = State::SourceOpen;
        Ok(())
    }

    pub fn source_name(&self) -> String {
        self.source.name()
    }

    // -----------------------------------------------------------------
    // Возможности
    // -----------------------------------------------------------------

    /// Читает возможность источника.
    ///
    /// Контейнер выделяет **источник**, а освобождает — приложение. Это одно
    /// из немногих мест протокола, где владение переходит через границу, и
    /// забытое освобождение здесь означает утечку на каждое чтение.
    pub fn capability(&mut self, cap: u16) -> Option<Container> {
        if self.state < State::SourceOpen {
            return None;
        }
        let mut capability = TwCapability {
            cap,
            con_type: 0,
            h_container: 0,
        };
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_CAPABILITY,
                MSG_GET,
                &mut capability as *mut TwCapability as *mut c_void,
            )
        };
        if rc != TWRC_SUCCESS || capability.h_container == 0 {
            return None;
        }

        let handle = HGLOBAL(capability.h_container as *mut c_void);
        let parsed = parse_container(handle, capability.con_type);
        let _ = unsafe { GlobalFree(Some(handle)) };
        parsed
    }

    /// Задаёт возможность одним значением.
    ///
    /// Отказ здесь — обычное дело: половина источников не умеет половину
    /// свойств. Поэтому наружу идёт не ошибка, а признак «принято или нет», а
    /// решение, что с этим делать, принимает вызывающая сторона.
    pub fn set_capability(&mut self, cap: u16, item_type: u16, value: u32) -> bool {
        if self.state != State::SourceOpen {
            return false;
        }

        let size = std::mem::size_of::<TwOneValue>();
        let Ok(handle) = (unsafe { GlobalAlloc(GHND, size) }) else {
            return false;
        };
        // Дальше есть пути выхода с ошибкой, и на каждом блок нужно
        // освободить — поэтому владение сразу отдаётся охраннику.
        let block = Block { handle };

        let pointer = unsafe { GlobalLock(block.handle) };
        if pointer.is_null() {
            return false;
        }
        unsafe {
            std::ptr::write_unaligned(
                pointer as *mut TwOneValue,
                TwOneValue { item_type, item: value },
            );
            let _ = GlobalUnlock(block.handle);
        }

        let mut capability = TwCapability {
            cap,
            con_type: TWON_ONEVALUE,
            h_container: block.handle.0 as isize,
        };
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_CAPABILITY,
                MSG_SET,
                &mut capability as *mut TwCapability as *mut c_void,
            )
        };

        // Контейнер для записи остаётся нашим — источник только читает из него.
        rc == TWRC_SUCCESS
    }

    /// Задаёт разрешение: число с фиксированной запятой.
    pub fn set_fix32(&mut self, cap: u16, value: f32) -> bool {
        self.set_capability(cap, TWTY_FIX32, TwFix32::from_f32(value).to_bits())
    }

    // -----------------------------------------------------------------
    // Передача
    // -----------------------------------------------------------------

    /// Включает источник (состояние 4 → 5).
    pub fn enable(&mut self, show_ui: bool, modal: bool) -> AppResult<()> {
        if self.state != State::SourceOpen {
            return Err(AppError::msg("Источник не готов к включению"));
        }
        let mut ui = TwUserInterface {
            show_ui: u16::from(show_ui),
            modal_ui: u16::from(modal),
            h_parent: self.parent,
        };
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_USERINTERFACE,
                MSG_ENABLEDS,
                &mut ui as *mut TwUserInterface as *mut c_void,
            )
        };
        if rc != TWRC_SUCCESS && rc != TWRC_CHECKSTATUS {
            return Err(AppError::msg(format!(
                "Сканирование не запустилось ({}). {}",
                describe_rc(rc),
                self.condition()
            )));
        }
        self.state = State::SourceEnabled;
        Ok(())
    }

    /// Крутит очередь сообщений, пока источник не отзовётся.
    pub fn wait_for_transfer(&mut self, cancel: &Arc<AtomicBool>) -> Waited {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Waited::Cancelled;
            }

            let mut drained = false;
            loop {
                let mut message = MSG::default();
                let has = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) };
                if !has.as_bool() {
                    break;
                }
                drained = true;

                let mut event = TwEvent {
                    p_event: &mut message as *mut MSG as *mut c_void,
                    tw_message: 0,
                };
                let rc = unsafe {
                    self.dsm.call(
                        &mut self.app,
                        Some(&mut self.source.clone()),
                        DG_CONTROL,
                        DAT_EVENT,
                        MSG_PROCESSEVENT,
                        &mut event as *mut TwEvent as *mut c_void,
                    )
                };

                // Сообщение, которое источник не признал своим, обязано пойти
                // обычным путём: иначе перестают работать чужие окна, включая
                // наше собственное.
                if rc == TWRC_NOTDSEVENT {
                    unsafe {
                        let _ = TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }

                match event.tw_message {
                    MSG_XFERREADY => {
                        self.state = State::TransferReady;
                        return Waited::TransferReady;
                    }
                    MSG_CLOSEDSREQ => return Waited::Closed,
                    _ => {}
                }
            }

            if !drained {
                // Очередь пуста — отдаём процессор. Без паузы этот цикл
                // выкрутил бы одно ядро в полку на всё время сканирования.
                std::thread::sleep(std::time::Duration::from_millis(10));
            }

            // Признак жизни подаём здесь: до этой точки управление доходит
            // только тогда, когда драйвер вернул его нам.
            if let Some(tick) = self.tick.as_mut() {
                tick();
            }
        }
    }

    /// Забирает готовый лист (состояние 6 → 7 → 6).
    ///
    /// Возвращает картинку и число оставшихся листов.
    pub fn transfer(&mut self) -> AppResult<(DynamicImage, u16)> {
        if self.state != State::TransferReady {
            return Err(AppError::msg("Лист к передаче не готов"));
        }

        let mut handle: isize = 0;
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_IMAGE,
                DAT_IMAGENATIVEXFER,
                MSG_GET,
                &mut handle as *mut isize as *mut c_void,
            )
        };

        // Что бы ни случилось дальше, передачу нужно закрыть: без `MSG_ENDXFER`
        // источник остаётся в седьмом состоянии и следующий лист не придёт.
        let image = match rc {
            TWRC_XFERDONE => {
                let raw = unsafe { NativeImage::from_handle(HGLOBAL(handle as *mut c_void)) };
                match raw {
                    Some(raw) => Some(raw.decode()),
                    None => Some(Err(AppError::msg(
                        "Источник сообщил об успехе, но картинки не передал.",
                    ))),
                }
            }
            TWRC_CANCEL => None,
            other => {
                let message = format!(
                    "Передача листа не удалась ({}). {}",
                    describe_rc(other),
                    self.condition()
                );
                Some(Err(AppError::msg(message)))
            }
        };

        let pending = self.end_transfer();

        match image {
            Some(Ok(image)) => Ok((image, pending)),
            Some(Err(error)) => Err(error),
            None => Err(AppError::msg("Сканирование отменено на устройстве")),
        }
    }

    /// Закрывает текущую передачу и сообщает, сколько листов ещё ждёт.
    fn end_transfer(&mut self) -> u16 {
        let mut pending = TwPendingXfers::default();
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_PENDINGXFERS,
                MSG_ENDXFER,
                &mut pending as *mut TwPendingXfers as *mut c_void,
            )
        };
        let count = if rc == TWRC_SUCCESS { pending.count } else { 0 };
        // Пока листы остаются, источник возвращается в пятое состояние и
        // пришлёт следующее `MSG_XFERREADY`; когда их нет — тоже в пятое, но
        // уже без продолжения.
        self.state = State::SourceEnabled;
        count
    }

    /// Отменяет остаток пачки: лоток мог быть полон, а пользователь передумал.
    pub fn reset_pending(&mut self) {
        if self.state < State::SourceEnabled {
            return;
        }
        let mut pending = TwPendingXfers::default();
        let _ = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_PENDINGXFERS,
                MSG_RESET,
                &mut pending as *mut TwPendingXfers as *mut c_void,
            )
        };
    }

    /// Спрашивает источник, что именно пошло не так.
    fn condition(&mut self) -> String {
        let mut status = TwStatus::default();
        let rc = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_STATUS,
                MSG_GET,
                &mut status as *mut TwStatus as *mut c_void,
            )
        };
        if rc != TWRC_SUCCESS {
            return String::new();
        }
        let code = status.condition_code;
        format!("Устройство сообщает: {}.", describe_condition(code))
    }

    // -----------------------------------------------------------------
    // Спуск по состояниям
    // -----------------------------------------------------------------

    fn disable(&mut self) {
        if self.state < State::SourceEnabled {
            return;
        }
        let mut ui = TwUserInterface {
            show_ui: 0,
            modal_ui: 0,
            h_parent: self.parent,
        };
        let _ = unsafe {
            self.dsm.call(
                &mut self.app,
                Some(&mut self.source.clone()),
                DG_CONTROL,
                DAT_USERINTERFACE,
                MSG_DISABLEDS,
                &mut ui as *mut TwUserInterface as *mut c_void,
            )
        };
        self.state = State::SourceOpen;
    }

    fn close_source(&mut self) {
        if self.state < State::SourceOpen {
            return;
        }
        let mut identity = self.source;
        let _ = unsafe {
            self.dsm.call(
                &mut self.app,
                None,
                DG_CONTROL,
                DAT_IDENTITY,
                MSG_CLOSEDS,
                &mut identity as *mut TwIdentity as *mut c_void,
            )
        };
        self.state = State::DsmOpen;
    }

    fn close_dsm(&mut self) {
        if self.state < State::DsmOpen {
            return;
        }
        let mut handle = self.parent;
        let _ = unsafe {
            self.dsm.call(
                &mut self.app,
                None,
                DG_CONTROL,
                DAT_PARENT,
                MSG_CLOSEDSM,
                &mut handle as *mut isize as *mut c_void,
            )
        };
        self.state = State::Loaded;
    }
}

impl Drop for Session {
    /// Спуск по состояниям в строго обратном порядке.
    ///
    /// Это самая важная часть модуля. Источник, оставленный включённым,
    /// занимает аппарат для всей системы: следующая попытка сканировать —
    /// хоть из нашей программы, хоть из чужой — упрётся в «устройство занято»,
    /// и лечится это только перезагрузкой службы. Поэтому спуск выполняется
    /// всегда: и после ошибки, и после отмены, и после паники.
    fn drop(&mut self) {
        self.reset_pending();
        self.disable();
        self.close_source();
        self.close_dsm();
    }
}

/// Владение блоком глобальной памяти на время вызова.
struct Block {
    handle: HGLOBAL,
}

impl Drop for Block {
    fn drop(&mut self) {
        let _ = unsafe { GlobalFree(Some(self.handle)) };
    }
}

/// `TWRC_CHECKSTATUS` — «сделал, но не совсем так, как просили».
const TWRC_CHECKSTATUS: u16 = 2;

/// Разбирает контейнер возможности.
///
/// Размер блока спрашиваем у системы: его задаёт драйвер, и без проверки
/// чтение элементов вышло бы за конец блока — это до 16 КБ за ним. Та же
/// дисциплина — в [`super::dib`], где картинку читает другой путь.
fn parse_container(handle: HGLOBAL, con_type: u16) -> Option<Container> {
    let available = unsafe { GlobalSize(handle) } as usize;
    if available == 0 {
        return None;
    }
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return None;
    }
    let base = pointer as *const u8;

    let result = match con_type {
        TWON_ONEVALUE => {
            if available < std::mem::size_of::<TwOneValue>() {
                None
            } else {
                let value: TwOneValue = unsafe { std::ptr::read_unaligned(base as *const _) };
                Some(Container::One {
                    item_type: value.item_type,
                    value: value.item,
                })
            }
        }
        TWON_ENUMERATION => {
            let start = std::mem::size_of::<TwEnumeration>();
            if available < start {
                None
            } else {
                let header: TwEnumeration = unsafe { std::ptr::read_unaligned(base as *const _) };
                let item_type = header.item_type;
                let count = header.num_items as usize;
                let width = item_width(item_type);
                // Полтора десятка разрешений — норма; десятки тысяч означают, что
                // мы неверно прочли заголовок, и дальше идти нельзя. И то же
                // с длиной блока: элементы читаются из него, а не из воздуха.
                if width == 0 || count > 4096 || available < start + count * width {
                    None
                } else {
                    let items = (0..count)
                        .map(|index| unsafe { read_item(base.add(start + index * width), item_type) })
                        .collect();
                    Some(Container::Enumeration {
                        item_type,
                        items,
                        current: header.current_index as usize,
                    })
                }
            }
        }
        TWON_ARRAY => {
            let start = std::mem::size_of::<TwArray>();
            if available < start {
                None
            } else {
                let header: TwArray = unsafe { std::ptr::read_unaligned(base as *const _) };
                let item_type = header.item_type;
                let count = header.num_items as usize;
                let width = item_width(item_type);
                if width == 0 || count > 4096 || available < start + count * width {
                    None
                } else {
                    let items = (0..count)
                        .map(|index| unsafe { read_item(base.add(start + index * width), item_type) })
                        .collect();
                    Some(Container::Enumeration {
                        item_type,
                        items,
                        current: 0,
                    })
                }
            }
        }
        TWON_RANGE => {
            if available < std::mem::size_of::<TwRange>() {
                None
            } else {
                let range: TwRange = unsafe { std::ptr::read_unaligned(base as *const _) };
                Some(Container::Range {
                    item_type: range.item_type,
                    min: range.min_value,
                    max: range.max_value,
                    step: range.step_size,
                })
            }
        }
        _ => None,
    };

    let _ = unsafe { GlobalUnlock(handle) };
    result
}

/// Сколько байт занимает одно значение указанного типа.
fn item_width(item_type: u16) -> usize {
    match item_type {
        TWTY_INT16 | TWTY_UINT16 | TWTY_BOOL => 2,
        TWTY_INT32 | TWTY_UINT32 | TWTY_FIX32 => 4,
        _ => 0,
    }
}

/// Читает одно значение, расширяя короткие типы до общего.
unsafe fn read_item(at: *const u8, item_type: u16) -> u32 {
    unsafe {
        match item_width(item_type) {
            2 => std::ptr::read_unaligned(at as *const u16) as u32,
            4 => std::ptr::read_unaligned(at as *const u32),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_widths_match_the_specification() {
        assert_eq!(item_width(TWTY_UINT16), 2);
        assert_eq!(item_width(TWTY_BOOL), 2);
        assert_eq!(item_width(TWTY_FIX32), 4);
        assert_eq!(item_width(0xffff), 0, "неизвестный тип не должен разбираться");
    }

    #[test]
    fn resolutions_come_back_as_numbers() {
        // Перечисление разрешений, каким его отдаёт источник.
        let container = Container::Enumeration {
            item_type: TWTY_FIX32,
            items: vec![
                TwFix32::from_f32(75.0).to_bits(),
                TwFix32::from_f32(300.0).to_bits(),
                TwFix32::from_f32(600.0).to_bits(),
            ],
            current: 1,
        };
        let numbers = container.numbers();
        assert_eq!(numbers.len(), 3);
        assert!((numbers[1] - 300.0).abs() < 0.01, "получили {}", numbers[1]);
    }

    #[test]
    fn integer_containers_are_not_treated_as_fixed_point() {
        let container = Container::One {
            item_type: TWTY_UINT16,
            value: 2,
        };
        assert_eq!(container.numbers(), vec![2.0]);
    }

    /// Отрицательная половина шкалы обязана остаться отрицательной.
    ///
    /// Значения короче слова расширяются нулями, и у знакового типа −1000
    /// превращалось бы в 64536. Разрешению это безразлично — оно
    /// неотрицательно, — а вот шкала яркости у части драйверов знаковая и
    /// начинается ровно с −1000: ползунок ушёл бы за край, а записанное
    /// значение оказалось бы за пределом допустимого.
    #[test]
    fn a_negative_value_survives_a_signed_container() {
        let short = Container::One {
            item_type: TWTY_INT16,
            value: (-1000i16) as u16 as u32,
        };
        assert_eq!(short.numbers(), vec![-1000.0]);

        let long = Container::One {
            item_type: TWTY_INT32,
            value: (-1000i32) as u32,
        };
        assert_eq!(long.numbers(), vec![-1000.0]);

        // Число с фиксированной запятой знак несёт само.
        let fixed = Container::One {
            item_type: TWTY_FIX32,
            value: TwFix32::from_f32(-250.0).to_bits(),
        };
        assert_eq!(fixed.numbers(), vec![-250.0]);
    }

    /// Состояния обязаны быть упорядочены: на сравнении держится весь спуск.
    #[test]
    fn states_are_ordered() {
        assert!(State::Loaded < State::DsmOpen);
        assert!(State::DsmOpen < State::SourceOpen);
        assert!(State::SourceOpen < State::SourceEnabled);
        assert!(State::SourceEnabled < State::TransferReady);
    }

    /// Кладёт байты в блок глобальной памяти — ровно так, как это делает
    /// драйвер, отдавая контейнер возможности.
    fn global_block(bytes: &[u8]) -> HGLOBAL {
        let handle = unsafe { GlobalAlloc(GHND, bytes.len()) }.expect("блок памяти не выделился");
        assert!(!handle.0.is_null(), "блок памяти не выделился");
        let pointer = unsafe { GlobalLock(handle) };
        assert!(!pointer.is_null(), "блок не залочился");
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer as *mut u8, bytes.len());
        }
        let _ = unsafe { GlobalUnlock(handle) };
        handle
    }

    /// Байты заголовка перечисления.
    fn enumeration_header(count: u32) -> Vec<u8> {
        let header = TwEnumeration {
            item_type: TWTY_INT32,
            num_items: count,
            current_index: 0,
            default_index: 0,
        };
        unsafe {
            std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                std::mem::size_of::<TwEnumeration>(),
            )
        }
        .to_vec()
    }

    /// Контейнер, который врёт о длине, читаться не должен: элементы лежали
    /// бы за концом блока, а это чтение чужой памяти.
    #[test]
    fn a_container_shorter_than_it_claims_is_refused() {
        // Заголовок обещает шестьдесят четыре значения по четыре байта, а в
        // блоке лежит только заголовок.
        let handle = global_block(&enumeration_header(64));
        let parsed = parse_container(handle, TWON_ENUMERATION);
        let _ = unsafe { GlobalFree(Some(handle)) };
        assert!(
            parsed.is_none(),
            "блок короче обещанного — читать нечего, а прочитать вышло бы мимо"
        );
    }

    /// Контейнер, которому места хватает, читается как обычно.
    #[test]
    fn a_container_that_fits_is_read() {
        let mut bytes = enumeration_header(2);
        bytes.extend_from_slice(&10u32.to_le_bytes());
        bytes.extend_from_slice(&20u32.to_le_bytes());
        let handle = global_block(&bytes);
        let parsed = parse_container(handle, TWON_ENUMERATION);
        let _ = unsafe { GlobalFree(Some(handle)) };
        match parsed {
            Some(Container::Enumeration { items, .. }) => assert_eq!(items, vec![10, 20]),
            other => panic!("ожидалось перечисление, получено {other:?}"),
        }
    }

    /// Даже заголовка в блоке может не оказаться: тогда читать нечего.
    #[test]
    fn a_block_without_a_header_is_refused() {
        let handle = global_block(&[0u8; 2]);
        let parsed = parse_container(handle, TWON_ENUMERATION);
        let _ = unsafe { GlobalFree(Some(handle)) };
        assert!(parsed.is_none(), "блок меньше заголовка — отказ");
    }
}
