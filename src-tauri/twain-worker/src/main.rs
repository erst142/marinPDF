//! Процесс-посредник TWAIN.
//!
//! Отдельный 32-разрядный процесс, в котором живёт весь код общения с
//! драйверами сканеров. Ядро marinPDF запускает его, отдаёт одну команду и
//! читает поток событий; сам протокол описан в [`proto`].
//!
//! ## Зачем он нужен
//!
//! Две причины, и каждой хватило бы по отдельности.
//!
//! **Разрядность.** Драйверы TWAIN исполняются *внутри* адресного
//! пространства приложения, и Windows не даст 64-разрядному процессу
//! загрузить 32-разрядную библиотеку. Между тем устаревший диспетчер
//! `TWAIN_32.DLL`, который стоит в самой Windows и через который работает
//! переходник `wiatwain.ds` (любое устройство WIA как источник TWAIN),
//! существует **только** в 32 разрядах. Без посредника на обычной домашней
//! машине ветвь TWAIN пуста.
//!
//! **Изоляция.** Обращение к чужой памяти внутри драйвера — это исключение
//! уровня системы, а не паника Rust: `catch_unwind` его не ловит, и
//! продолжать работу после него нельзя, адресное пространство уже испорчено.
//! Единственная настоящая защита — чужое адресное пространство. Здесь падение
//! драйвера убивает посредника, ядро видит закрывшийся канал и код возврата и
//! показывает человеку ошибку сканирования; открытые документы целы.
//!
//! ## Один процесс — одна операция
//!
//! Посредник читает первую команду, выполняет её и завершается. Долгоживущий
//! процесс экономил бы десятки миллисекунд на запуске — на фоне секунд
//! прогрева лампы это ничто, — но накапливал бы последствия чужих ошибок:
//! драйвер, испортивший кучу при перечислении источников, дождался бы своего
//! часа при сканировании.
//!
//! ## Как уходит растр
//!
//! Не через трубу. Лист A4 в 600 dpi в цвете — около ста мегабайт; посредник
//! кладёт пиксели в именованную секцию общей памяти и присылает ядру только
//! имя и размеры. Секция держится до подтверждения приёма, потом
//! освобождается — так в 32-разрядном адресном пространстве одновременно
//! живёт не больше одного листа.

#![cfg_attr(not(windows), allow(dead_code))]

use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod error;

#[path = "../../src/scan/twain/proto.rs"]
mod proto;

#[path = "../../src/scan/twain/shm.rs"]
mod shm;

#[cfg(windows)]
mod twain;

#[cfg(windows)]
mod window;

use proto::{Caps, Colour, Command, Device, Event, Frame, Job, Paper, Pixel};

fn main() {
    std::process::exit(run());
}

#[cfg(not(windows))]
fn run() -> i32 {
    emit(&Event::Failed {
        message: "Протокол TWAIN поддерживается только в Windows.".into(),
    });
    proto::EXIT_FAILED
}

#[cfg(windows)]
fn run() -> i32 {
    let channel = Channel::start();

    // Первая команда задаёт всю работу процесса. Ждём её недолго: ядро
    // отправляет команду сразу после запуска, и молчание означает, что
    // что-то пошло не так уже на этом конце.
    let command = match channel.commands.recv_timeout(Duration::from_secs(30)) {
        Ok(command) => command,
        Err(_) => {
            emit(&Event::Failed {
                message: "Посредник не дождался задания от приложения.".into(),
            });
            return proto::EXIT_FAILED;
        }
    };

    // Паника в разборе чужих данных не должна выглядеть как падение драйвера:
    // у неё есть текст, и его стоит показать.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dispatch(command, &channel)
    }));

    match outcome {
        Ok(Ok(())) => 0,
        Ok(Err(error)) => {
            emit(&Event::Failed {
                message: error.to_string(),
            });
            proto::EXIT_FAILED
        }
        Err(payload) => {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "подробностей нет".to_string());
            emit(&Event::Failed {
                message: format!("Внутренний сбой посредника TWAIN: {detail}"),
            });
            proto::EXIT_FAILED
        }
    }
}

// ---------------------------------------------------------------------------
// Канал управления
// ---------------------------------------------------------------------------

/// Разбор входящих команд в отдельном потоке.
///
/// Отмена обязана доходить, пока основной поток занят драйвером, поэтому
/// читает канал не он. Три получателя разделены намеренно: команда, отмена и
/// подтверждение приёма кадра ждутся в разных местах и в разное время.
struct Channel {
    commands: Receiver<Command>,
    acks: Receiver<()>,
    cancel: Arc<AtomicBool>,
}

impl Channel {
    fn start() -> Channel {
        let (command_tx, commands) = mpsc::channel();
        let (ack_tx, acks) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();

        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                match proto::parse::<Command>(&line) {
                    Some(Command::Cancel) => flag.store(true, Ordering::Relaxed),
                    Some(Command::Ack) => {
                        let _ = ack_tx.send(());
                    }
                    Some(other) => {
                        let _ = command_tx.send(other);
                    }
                    // Неразобранная строка — не повод останавливаться:
                    // драйверы иногда печатают в общий вывод своё.
                    None => {}
                }
            }
            // Канал закрылся: ядро либо завершило работу, либо погибло. И то
            // и другое означает «прекращай», а не «жди дальше» — иначе
            // посредник остался бы висеть с включённым источником, заняв
            // аппарат для всей системы.
            flag.store(true, Ordering::Relaxed);
        });

        Channel {
            commands,
            acks,
            cancel,
        }
    }
}

/// Пишет событие целиком, не давая другим потокам вклиниться в середину.
fn emit(event: &Event) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = proto::send(&mut lock, event);
}

// ---------------------------------------------------------------------------
// Выполнение команд
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::*;
    use crate::error::{AppError, AppResult};
    use crate::twain::ffi::*;
    use crate::twain::session::{Container, Session, Waited};
    use crate::window::HiddenWindow;
    use image::DynamicImage;

    /// Открывает сеанс и сообщает ядру, какой диспетчер подошёл.
    ///
    /// Окно передаётся снаружи и обязано пережить сеанс: диспетчер держит на
    /// него ссылку всё время работы.
    pub fn open(window: &HiddenWindow) -> AppResult<Session> {
        let session = Session::open(window.handle())?;
        emit(&Event::Ready {
            dsm: session.dsm_name().to_string(),
        });
        Ok(session)
    }

    pub fn list(window: &HiddenWindow) -> AppResult<()> {
        let mut session = open(window)?;
        let (sources, note) = session.sources();
        let items = sources
            .into_iter()
            .map(|identity| Device {
                name: identity.name(),
                family: identity.family(),
                vendor: identity.vendor(),
            })
            .collect();
        emit(&Event::Devices { items, note });
        Ok(())
    }

    pub fn select(window: &HiddenWindow) -> AppResult<()> {
        let mut session = open(window)?;
        let name = session.select_dialog()?;
        emit(&Event::Selected { name });
        Ok(())
    }

    pub fn capabilities(name: Option<String>, window: &HiddenWindow) -> AppResult<()> {
        let mut session = open(window)?;
        session.open_source(name.as_deref())?;

        let mut notes = Vec::new();

        let (resolutions, range) = match session.capability(ICAP_XRESOLUTION) {
            Some(Container::Range {
                item_type,
                min,
                max,
                step,
            }) => {
                let convert = |value: u32| -> u32 {
                    if item_type == TWTY_FIX32 {
                        TwFix32::from_bits(value).to_f32().round() as u32
                    } else {
                        value
                    }
                };
                (
                    Vec::new(),
                    Some([convert(min), convert(max), convert(step).max(1)]),
                )
            }
            Some(container) => {
                let mut values: Vec<u32> = container
                    .numbers()
                    .into_iter()
                    .filter(|value| *value > 0.0)
                    .map(|value| value.round() as u32)
                    .collect();
                values.sort_unstable();
                values.dedup();
                (values, None)
            }
            None => {
                notes.push("Источник не сообщил список разрешений.".to_string());
                (Vec::new(), None)
            }
        };

        let mut colours = Vec::new();
        match session.capability(ICAP_PIXELTYPE) {
            // Одно значение вместо перечня — это, по букве протокола, «умею
            // только так». На деле же так отвечают переходники вроде
            // `wiatwain.ds`: они возвращают текущий режим, а не список
            // возможных. Отличить одно от другого нельзя, и выбор здесь между
            // двумя ошибками — запретить человеку то, что аппарат умеет, или
            // предложить то, чего он не умеет. Вторая дешевле: источник
            // откажет на установке, и мы честно скажем об этом в примечании.
            Some(Container::One { .. }) => {
                colours.extend([Colour::Colour, Colour::Grayscale, Colour::BlackAndWhite]);
                notes.push(
                    "Источник назвал только текущий режим цветности. Предлагаем все три;                      если какой-то не поддерживается, он откажет при сканировании."
                        .to_string(),
                );
            }
            Some(container) => {
                for value in container.numbers() {
                    let mode = match value as u32 {
                        TWPT_BW => Some(Colour::BlackAndWhite),
                        TWPT_GRAY => Some(Colour::Grayscale),
                        TWPT_RGB => Some(Colour::Colour),
                        // Палитровые и CMY-режимы нам не нужны: в документ они
                        // всё равно пойдут через один из трёх основных.
                        _ => None,
                    };
                    if let Some(mode) = mode {
                        if !colours.contains(&mode) {
                            colours.push(mode);
                        }
                    }
                }
            }
            None => {}
        }

        // Податчик есть не там, где свойство «податчик включён» существует, а
        // там, где его можно **включить**. Разница не теоретическая: у
        // планшета без податчика свойство тоже объявлено, но со списком
        // допустимых значений из одного нуля. Раньше проверялось лишь наличие
        // свойства, и планшетный МФУ уверенно рапортовал об автоподатчике.
        let feeder = can_turn_on(&mut session, CAP_FEEDERENABLED);
        let duplex = can_turn_on(&mut session, CAP_DUPLEX);

        emit(&Event::Capabilities(Caps {
            name: session.source_name(),
            resolutions,
            range,
            colours,
            feeder,
            duplex,
            notes,
        }));
        Ok(())
    }

    /// Умеет ли источник включить это двоичное свойство.
    ///
    /// `MSG_GET` у двоичной возможности отдаёт перечень допустимых значений.
    /// Единица среди них означает «включать можно»; перечень из одного нуля —
    /// «свойство есть, но включить нечего».
    fn can_turn_on(session: &mut Session, cap: u16) -> bool {
        session
            .capability(cap)
            .map(|container| container.numbers().iter().any(|value| *value > 0.0))
            .unwrap_or(false)
    }

    // -----------------------------------------------------------------------
    // Сканирование
    // -----------------------------------------------------------------------

    pub fn scan(job: Job, channel: &Channel, window: &HiddenWindow) -> AppResult<()> {
        let mut session = open(window)?;
        session.open_source(job.name.as_deref())?;

        let mut notes = Vec::new();
        let dpi = configure(&mut session, &job, &mut notes);

        emit(&Event::Progress {
            page: 1,
            pages_done: 0,
            percent: 0,
            message: if job.native_ui {
                "Откройте настройки в окне драйвера".into()
            } else {
                "Сканер готовится".into()
            },
        });

        // Признак жизни идёт из цикла разбора сообщений — то есть только
        // тогда, когда драйвер возвращает нам управление. Раз в секунду:
        // сам цикл прокручивается сотню раз за это время, и заваливать канал
        // сотней сообщений в секунду незачем.
        let mut last = Instant::now();
        session.set_tick(Box::new(move || {
            if last.elapsed() >= Duration::from_secs(1) {
                last = Instant::now();
                emit(&Event::Beat { busy: false });
            }
        }));

        // Окно драйвера показываем немодальным: модальное перехватывает
        // очередь сообщений себе, и наш цикл перестал бы получать события —
        // то есть мы никогда не узнали бы, что лист готов.
        session.enable(job.native_ui, false)?;

        let mut done: u32 = 0;
        let mut cancelled = false;

        loop {
            match session.wait_for_transfer(&channel.cancel) {
                Waited::TransferReady => {}
                Waited::Closed => break,
                Waited::Cancelled => {
                    cancelled = true;
                    break;
                }
            }

            emit(&Event::Progress {
                page: done + 1,
                pages_done: done,
                percent: 50,
                message: format!("Приём листа {}", done + 1),
            });

            let (image, pending) = match transfer_with_heartbeat(&mut session) {
                Ok(result) => result,
                Err(error) => {
                    // Первый же лист не дошёл — это отказ. Если часть пачки
                    // уже получена, продолжать нечего, но и терять её незачем.
                    if done == 0 {
                        return Err(error);
                    }
                    notes.push(format!("Приём прерван после первых листов: {error}"));
                    break;
                }
            };

            publish(image, done, channel)?;
            done += 1;

            emit(&Event::Progress {
                page: done + 1,
                pages_done: done,
                percent: 100,
                message: format!("Готово листов: {done}"),
            });

            if pending == 0 {
                break;
            }
            if job.pages > 0 && done >= job.pages {
                // Просили меньше, чем лежит в лотке: остаток снимаем сами,
                // иначе источник будет ждать продолжения и не отпустит
                // аппарат.
                session.reset_pending();
                break;
            }
            if channel.cancel.load(Ordering::Relaxed) {
                cancelled = true;
                session.reset_pending();
                break;
            }
        }

        if cancelled {
            session.reset_pending();
        }
        if done == 0 && !cancelled {
            notes.push(
                "Источник не передал ни одного листа. Проверьте, что бумага лежит на стекле \
                 или в лотке."
                    .to_string(),
            );
        }

        emit(&Event::Done {
            dpi,
            notes,
            cancelled,
        });
        Ok(())
    }

    /// Забирает лист, не давая ядру принять долгую работу за зависание.
    ///
    /// `transfer` — это один вызов к драйверу, из которого управление не
    /// возвращается, пока лист физически не отсканирован: десятки секунд на
    /// планшете, минуты на высоком разрешении. Признака жизни из рабочего
    /// цикла в это время нет и быть не может, поэтому его подаёт сторожевой
    /// поток — с честной пометкой «занят». Что происходит внутри вызова,
    /// сторож не знает; ограничить это время сверху — задача ядра.
    fn transfer_with_heartbeat(session: &mut Session) -> AppResult<(DynamicImage, u16)> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let watchdog = std::thread::spawn(move || {
            let mut elapsed = Duration::ZERO;
            while !flag.load(Ordering::Relaxed) {
                // Спим короткими шагами, чтобы поток завершился сразу после
                // возврата из драйвера, а не досыпал лишнюю секунду.
                std::thread::sleep(Duration::from_millis(100));
                elapsed += Duration::from_millis(100);
                if elapsed >= Duration::from_secs(1) {
                    elapsed = Duration::ZERO;
                    emit(&Event::Beat { busy: true });
                }
            }
        });

        let outcome = session.transfer();
        stop.store(true, Ordering::Relaxed);
        let _ = watchdog.join();
        outcome
    }

    /// Кладёт готовый лист в общую память и ждёт, пока ядро его заберёт.
    ///
    /// Ожидание подтверждения обязательно. Без него секции копились бы в
    /// 32-разрядном адресном пространстве, где на всё про всё два гигабайта:
    /// пачка из десяти цветных листов в 300 dpi исчерпала бы его целиком.
    fn publish(image: DynamicImage, seq: u32, channel: &Channel) -> AppResult<()> {
        let (kind, width, height, bytes) = match image {
            DynamicImage::ImageLuma8(buffer) => {
                (Pixel::Gray8, buffer.width(), buffer.height(), buffer.into_raw())
            }
            other => {
                let buffer = other.to_rgb8();
                (Pixel::Rgb8, buffer.width(), buffer.height(), buffer.into_raw())
            }
        };

        let section_name = shm::Section::name_for(seq);
        let mut section = shm::Section::create(&section_name, bytes.len())?;
        section.bytes_mut().copy_from_slice(&bytes);
        // Свою копию отпускаем сразу: дальше идёт ожидание, и держать в это
        // время два растра — верный способ упереться в предел адресов.
        drop(bytes);

        emit(&Event::Frame(Frame {
            section: section_name,
            width,
            height,
            kind,
            len: (width as u64) * (height as u64) * kind.channels() as u64,
        }));

        // Ядро копирует лист к себе и подтверждает. Предел щедрый: на слабой
        // машине сотня мегабайт переписывается заметное время.
        match channel.acks.recv_timeout(Duration::from_secs(120)) {
            Ok(()) => Ok(()),
            Err(RecvTimeoutError::Timeout) => Err(AppError::msg(
                "Приложение не забрало отсканированный лист за отведённое время.",
            )),
            Err(RecvTimeoutError::Disconnected) => {
                Err(AppError::msg("Связь с приложением потеряна."))
            }
        }
        // Секция закрывается здесь: ядро уже держит своё отображение, и
        // объект живёт, пока на него есть хоть один дескриптор.
    }

    /// Переносит задание в возможности источника (только в состоянии 4).
    ///
    /// Возвращает разрешение, которое в итоге принято.
    fn configure(session: &mut Session, job: &Job, notes: &mut Vec<String>) -> u32 {
        // Способ передачи задаём всегда, даже когда настройки отданы окну
        // драйвера: разбирать мы умеем только «родную» передачу блоком памяти.
        if !session.set_capability(ICAP_XFERMECH, TWTY_UINT16, TWSX_NATIVE) {
            notes.push(
                "Источник не принял способ передачи — возможен отказ при приёме листа."
                    .to_string(),
            );
        }

        if job.native_ui {
            // Остальное выберет пользователь в окне драйвера. Навязывать ему
            // свои значения и тут же показывать окно — верный способ
            // запутать: в окне будет одно, в наших настройках другое.
            return job.dpi;
        }

        // Единицы измерения — до разрешения: разрешение задаётся **в этих
        // единицах**, и сотня точек на сантиметр это совсем не сотня на дюйм.
        if !session.set_capability(ICAP_UNITS, TWTY_UINT16, TWUN_INCHES) {
            notes.push(
                "Источник не принял единицы измерения — проверьте масштаб результата."
                    .to_string(),
            );
        }

        let pixel_type = match job.colour {
            Colour::Colour => TWPT_RGB,
            Colour::Grayscale => TWPT_GRAY,
            Colour::BlackAndWhite => TWPT_BW,
        };
        if !session.set_capability(ICAP_PIXELTYPE, TWTY_UINT16, pixel_type) {
            notes.push("Источник не принял выбранную цветность.".to_string());
        }

        // Просимое разрешение сверяем с тем, что источник называет сам.
        let desired = job.dpi.clamp(50, 4800) as f32;
        let accepted = match session.capability(ICAP_XRESOLUTION) {
            Some(Container::Range { .. }) | None => desired,
            Some(container) => {
                // Отсекаем заведомую чепуху: разрешения ниже десяти точек на
                // дюйм не бывает, а вот перечень из одного нуля — бывает, и
                // выбрать «ближайшее» к запросу из такого перечня значит
                // задать источнику нулевое разрешение. Именно так однажды и
                // получился лист с нулевым физическим размером.
                let offered: Vec<f32> = container
                    .numbers()
                    .into_iter()
                    .filter(|value| *value >= 10.0)
                    .collect();
                if offered.is_empty() || offered.iter().any(|value| (value - desired).abs() < 0.5) {
                    desired
                } else {
                    let nearest = offered
                        .iter()
                        .copied()
                        .min_by(|a, b| {
                            (a - desired)
                                .abs()
                                .partial_cmp(&(b - desired).abs())
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .unwrap_or(desired);
                    notes.push(format!(
                        "Источник не поддерживает {desired:.0} dpi — сканируем в {nearest:.0} dpi."
                    ));
                    nearest
                }
            }
        };
        for cap in [ICAP_XRESOLUTION, ICAP_YRESOLUTION] {
            if !session.set_fix32(cap, accepted) {
                notes.push("Источник не принял разрешение.".to_string());
                break;
            }
        }

        let feeder = job.source != Paper::Flatbed;
        if !session.set_capability(CAP_FEEDERENABLED, TWTY_BOOL, u32::from(feeder)) && feeder {
            notes.push("У источника нет автоподатчика — сканируем со стекла.".to_string());
        }
        if job.source == Paper::Duplex && !session.set_capability(CAP_DUPLEXENABLED, TWTY_BOOL, 1) {
            notes.push(
                "Источник не умеет двусторонний проход — сканируем одну сторону.".to_string(),
            );
        }

        // Сколько листов брать. Минус единица означает «всё, что есть в
        // лотке»; тип здесь знаковый, поэтому кладём набор битов.
        let count: i32 = if job.pages == 0 { -1 } else { job.pages as i32 };
        let _ = session.set_capability(CAP_XFERCOUNT, TWTY_INT16, count as u16 as u32);

        accepted.round() as u32
    }
}

#[cfg(windows)]
fn dispatch(command: Command, channel: &Channel) -> error::AppResult<()> {
    // Окно создаём до сеанса и держим до конца операции: диспетчер и драйвер
    // ссылаются на него всё это время. Порядок объявления здесь и означает
    // порядок разрушения — сеанс внутри операции уйдёт раньше окна.
    let window = window::HiddenWindow::create()?;

    match command {
        Command::List => platform::list(&window),
        Command::Select => platform::select(&window),
        Command::Capabilities { name } => platform::capabilities(name, &window),
        Command::Scan(job) => platform::scan(job, channel, &window),
        // Отмена и подтверждение разбираются потоком чтения и сюда не
        // доходят; получить их первой командой можно только по ошибке.
        Command::Cancel | Command::Ack => Err(error::AppError::msg(
            "Посреднику не с чего начинать: первой командой пришло управляющее сообщение.",
        )),
    }
}
