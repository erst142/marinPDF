//! Запуск процесса-посредника и разговор с ним.
//!
//! Здесь нет ни одного вызова к протоколу TWAIN — только запуск чужого
//! процесса, чтение его событий и разбор того, как он умер. Сам протокол
//! живёт в [`super::proto`], а работа с драйвером — в 32-разрядном спутнике
//! (`src-tauri/twain-worker`).
//!
//! ## Что здесь считается сбоем
//!
//! Три разных исхода, и путать их нельзя.
//!
//! * **Посредник сказал `Failed`.** Обычная ошибка: драйвера нет, источник
//!   занят, бумага не подана. Показывается человеку как есть.
//! * **Канал закрылся молча.** Процесса больше нет, а прощаться он не
//!   собирался — значит, драйвер уронил его исключением уровня системы.
//!   Код возврата такое исключение называет: `0xC0000005` — обращение к чужой
//!   памяти, `0xC0000374` — испорченная куча. Ровно ради этого случая
//!   посредник и заведён: в одном процессе с приложением это была бы
//!   молча закрывшаяся программа с потерянными документами.
//! * **Тишина.** Ни событий, ни смерти. Драйвер завис внутри своего вызова.
//!   Отличить это от долгого сканирования позволяет [`Event::Beat`] — признак
//!   жизни, который идёт из рабочего цикла посредника и замолкает вместе с
//!   ним.
//!
//! ## Почему процесс не убивают сразу
//!
//! Источник TWAIN, оставленный включённым, занимает аппарат для **всей
//! системы**. Спуск по состояниям сделан в `Drop` у `session::Session` —
//! внутри посредника, — а `TerminateProcess` никаких `Drop` не выполняет.
//! Поэтому и отмена, и снятие посредника устроены одинаково: сначала просьба
//! ([`Command::Cancel`]), и только если посредник не ответил за отведённое
//! время, — снятие силой. То же и в [`Worker`]: его `Drop` закрывает ввод и
//! ждёт, а не убивает сразу.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::proto::{self, Command, Event};
use crate::error::{AppError, AppResult};
use crate::util;

/// Имя приложенного к программе файла.
const BINARY: &str = "twain-worker32.exe";

/// Сколько ждать первого слова от посредника.
pub const HANDSHAKE: Duration = Duration::from_secs(30);

/// Сколько терпеть тишину во время работы с драйвером.
///
/// Посредник подаёт признак жизни раз в секунду, поэтому тишина здесь —
/// это действительно тишина, а не долгая работа.
pub const SILENCE: Duration = Duration::from_secs(20);

/// Сколько отводится на один длинный вызов к драйверу — приём листа.
///
/// Внутри такого вызова управление посреднику не возвращается, и отличить
/// работу от зависания нельзя: лист как раз в это время и сканируется.
/// Единственное, что можно, — ограничить срок сверху. Пять минут заведомо
/// перекрывают лист A4 в 1200 dpi на медленном планшете и при этом не
/// оставляют человека наедине с бесконечным индикатором.
pub const BLOCKED: Duration = Duration::from_secs(300);

/// Сколько ждать, пока посредник свернётся по просьбе.
const GOODBYE: Duration = Duration::from_secs(8);

/// Счётчик времени, в течение которого драйвер занят.
///
/// ## Почему не шаги
///
/// Раньше время считалось шагами: к пределу прибавлялось по 200 мс за каждый
/// признак жизни. Но признак жизни приходит **раз в секунду**, а не раз в
/// 200 мс, — предел в пять минут растягивался на двадцать пять, и человек
/// сидел у «бесконечного» индикатора вчетверо дольше, чем обещали.
///
/// Теперь считается настоящее время между первым и текущим признаком жизни.
#[derive(Default)]
struct BlockedTimer {
    /// Когда драйвер начал быть занятым.
    since: Option<Instant>,
}

impl BlockedTimer {
    /// Отмечает признак жизни и отдаёт, сколько драйвер занят без перерыва.
    ///
    /// `busy: false` — драйвер отдохнул, отсчёт начинается заново.
    fn beat(&mut self, busy: bool, now: Instant) -> Duration {
        if !busy {
            self.since = None;
            return Duration::ZERO;
        }
        let since = *self.since.get_or_insert(now);
        now.saturating_duration_since(since)
    }
}

/// Где лежит посредник.
pub fn locate() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("MARINPDF_TWAIN_WORKER") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    util::find_resource(BINARY)
}

/// Почему посредника нет и что с этим делать.
pub fn missing_note() -> String {
    format!(
        "Посредник TWAIN ({BINARY}) не найден рядом с программой. Соберите его командой \
         `npm run build:twain` — без него доступна только ветвь WIA."
    )
}

// ---------------------------------------------------------------------------
// Задание Windows
// ---------------------------------------------------------------------------

/// Задание, к которому привязан посредник.
///
/// Признак «умереть вместе с заданием» закрывает сценарий, который иначе
/// разбирался бы вручную и не всегда: аварийно завершившееся ядро оставило бы
/// за собой процесс с включённым источником, а такой процесс держит сканер
/// занятым для всей системы. Приём взят из `cargo`, где им закрывают ту же
/// дыру с осиротевшими сборками.
struct Job {
    handle: windows::Win32::Foundation::HANDLE,
}

impl Job {
    fn create() -> Option<Job> {
        use windows::Win32::System::JobObjects::{
            SetInformationJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        let handle = unsafe { CreateJobObjectW(None, windows::core::PCWSTR::null()) }.ok()?;

        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let applied = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if applied.is_err() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
            }
            return None;
        }
        Some(Job { handle })
    }

    fn adopt(&self, child: &Child) {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;

        let process = windows::Win32::Foundation::HANDLE(child.as_raw_handle() as *mut _);
        // Отказ не смертелен: без задания посредник просто теряет страховку
        // на случай аварийного завершения ядра, но работает как обычно.
        unsafe {
            let _ = AssignProcessToJobObject(self.handle, process);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

// ---------------------------------------------------------------------------
// Сам посредник
// ---------------------------------------------------------------------------

pub struct Worker {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<Event>,
    /// Что посредник написал в поток ошибок: туда попадает текст паники.
    stderr: Arc<Mutex<String>>,
    /// Задание держим до конца работы: закрытие дескриптора убивает процесс.
    _job: Option<Job>,
}

impl Worker {
    /// Поднимает посредника и дожидается его первого слова.
    pub fn start() -> AppResult<Worker> {
        let path = locate().ok_or_else(|| AppError::msg(missing_note()))?;

        let mut child = util::quiet_command(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                AppError::msg(format!(
                    "Не удалось запустить посредник TWAIN ({}): {e}",
                    path.display()
                ))
            })?;

        let job = Job::create();
        if let Some(job) = job.as_ref() {
            job.adopt(&child);
        }

        // Разрешаем посреднику выводить окно драйвера на передний план: своё
        // окно у него скрытое, и без этого разрешения система задвинула бы
        // диалог источника за окно приложения.
        #[cfg(windows)]
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(child.id());
        }

        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AppError::msg("У посредника TWAIN нет канала вывода."))?;
        let stderr = child.stderr.take();

        let (tx, events) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(event) = proto::parse::<Event>(&line) {
                    if tx.send(event).is_err() {
                        break;
                    }
                }
            }
        });

        let captured = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = stderr {
            let sink = captured.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    if let Ok(mut text) = sink.lock() {
                        // Держим только хвост: паника Rust занимает пару
                        // строк, а вот болтливый драйвер может писать без
                        // конца, и складывать это в память незачем.
                        if text.len() > 8192 {
                            text.clear();
                        }
                        text.push_str(&line);
                        text.push('\n');
                    }
                }
            });
        }

        Ok(Worker {
            child,
            stdin,
            events,
            stderr: captured,
            _job: job,
        })
    }

    pub fn send(&mut self, command: &Command) -> AppResult<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| AppError::msg("Канал к посреднику TWAIN закрыт."))?;
        proto::send(stdin, command)
            .map_err(|e| AppError::msg(format!("Посредник TWAIN не принял команду: {e}")))
    }

    /// Следующее содержательное событие.
    ///
    /// Признаки жизни поглощаются здесь же и продлевают срок ожидания: для
    /// вызывающей стороны они не событие, а отсутствие событий с пометкой
    /// «но процесс работает».
    pub fn next(&mut self, silence: Duration, cancel: Option<&Arc<AtomicBool>>) -> AppResult<Event> {
        // Отмену опрашиваем чаще, чем истекает срок тишины: она приходит из
        // интерфейса, и ждать её десятками секунд человек не станет.
        let step = Duration::from_millis(200);
        let mut waited = Duration::ZERO;
        // Время внутри длинного вызова к драйверу. Считается отдельно и
        // признаками жизни **не** обнуляется: в этой фазе они идут от
        // сторожевого потока и о самом драйвере не знают ничего.
        let mut blocked = BlockedTimer::default();
        let mut asked_to_stop = false;

        loop {
            if let Some(flag) = cancel {
                if !asked_to_stop && flag.load(Ordering::Relaxed) {
                    asked_to_stop = true;
                    // Просим свернуться. Ответом будет `Done` с пометкой об
                    // отмене — дожидаемся его, чтобы источник успел выйти из
                    // состояний по-хорошему.
                    let _ = self.send(&Command::Cancel);
                }
            }

            match self.events.recv_timeout(step) {
                Ok(Event::Beat { busy }) => {
                    waited = Duration::ZERO;
                    if blocked.beat(busy, Instant::now()) >= BLOCKED {
                        return Err(AppError::msg(
                            "Сканер не отдал лист за отведённое время. Работа прервана; \
                             само приложение и открытые документы не пострадали.",
                        ));
                    }
                }
                Ok(event) => return Ok(event),
                Err(RecvTimeoutError::Timeout) => {
                    waited += step;
                    if waited >= silence {
                        return Err(AppError::msg(
                            "Драйвер сканера перестал отвечать. Сканирование прервано; \
                             само приложение и открытые документы не пострадали.",
                        ));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return Err(self.epitaph()),
            }
        }
    }

    /// Разбирается, почему процесса больше нет.
    fn epitaph(&mut self) -> AppError {
        // Канал ввода закрываем: если процесс ещё жив, он увидит конец потока
        // и свернётся сам.
        self.stdin.take();

        let code = self
            .child
            .wait()
            .ok()
            .and_then(|status| status.code())
            .map(|code| code as u32);

        let tail = self
            .stderr
            .lock()
            .map(|text| text.trim().to_string())
            .unwrap_or_default();

        let reason = match code {
            Some(0) => "посредник завершился, не доложив о результате".to_string(),
            Some(code) if code == proto::EXIT_FAILED as u32 => {
                "посредник сообщил об ошибке".to_string()
            }
            Some(101) => "внутренний сбой посредника".to_string(),
            Some(0xC000_0005) => {
                "драйвер сканера обратился к чужой памяти (нарушение доступа)".to_string()
            }
            Some(0xC000_0374) => "драйвер сканера испортил кучу".to_string(),
            Some(0xC000_00FD) => "переполнение стека в драйвере сканера".to_string(),
            Some(0xC000_0409) => "драйвер сканера затёр буфер на стеке".to_string(),
            Some(0xC000_041D) => "исключение внутри обработчика драйвера сканера".to_string(),
            Some(other) => format!("процесс завершился с кодом {other:#010x}"),
            None => "процесс снят системой".to_string(),
        };

        let mut message = format!(
            "Сканирование через TWAIN не выполнено: {reason}. Приложение и открытые \
             документы не пострадали — драйвер работал в отдельном процессе."
        );
        if !tail.is_empty() {
            message.push_str(&format!("\nПодробности: {tail}"));
        }
        AppError::msg(message)
    }

    /// Просит посредника закончить и дожидается этого.
    pub fn finish(mut self) {
        self.shutdown();
    }

    /// Мягкий выход: сначала просьба, и только потом сила.
    ///
    /// Порядок здесь — не украшение, а требование протокола TWAIN. Спуск по
    /// состояниям сделан в `Drop` у посредника, а `TerminateProcess` никаких
    /// `Drop` не выполняет: убитый посредник оставляет источник включённым, и
    /// аппарат остаётся занятым для **всей системы** — до перезапуска службы
    /// получения изображений.
    fn shutdown(&mut self) {
        shutdown_child(&mut self.child, &mut self.stdin, GOODBYE);
    }
}

/// Закрывает ввод посредника и ждёт, пока он свернётся сам.
///
/// Ввод закрыт — это и есть просьба: поток чтения увидит конец потока,
/// поднимет признак отмены, и сеанс свернётся по состояниям. Если за
/// отведённое время не свернулся — значит, застрял внутри драйвера, и его
/// снимают силой.
fn shutdown_child(child: &mut Child, stdin: &mut Option<ChildStdin>, goodbye: Duration) {
    stdin.take();

    let deadline = Instant::now() + goodbye;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => return,
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    // Не свернулся сам — снимаем силой, осознавая цену: `Drop` не отработает,
    // и аппарат может остаться занятым до перезапуска службы получения
    // изображений.
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Не убиваем сразу: сперва просьба и ожидание, и только потом сила.
        // Иначе посредник умирал, не свернув источник, и сканер оставался
        // занятым для всей системы — до перезапуска службы.
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Предел «пять минут» считается по настоящему времени, а не по числу
    /// признаков жизни.
    ///
    /// Признак жизни приходит раз в секунду, а раньше к пределу прибавлялось
    /// по 200 мс за каждый: пять минут растягивались на двадцать пять, и
    /// человек ждал вчетверо дольше, чем обещали.
    #[test]
    fn the_busy_limit_counts_real_time() {
        let start = Instant::now();
        let mut timer = BlockedTimer::default();

        // Первое «занято» — начало отсчёта.
        assert_eq!(timer.beat(true, start), Duration::ZERO);

        // Пять минут ещё не прошло.
        let almost = start + BLOCKED - Duration::from_secs(1);
        assert!(
            timer.beat(true, almost) < BLOCKED,
            "до предела ещё есть время"
        );

        // Пять минут прошло — предел reached.
        let over = start + BLOCKED;
        assert!(
            timer.beat(true, over) >= BLOCKED,
            "пора прерывать работу"
        );
    }

    /// Драйвер отдохнул — отсчёт начинается заново.
    #[test]
    fn an_idle_driver_restarts_the_count() {
        let start = Instant::now();
        let mut timer = BlockedTimer::default();
        timer.beat(true, start);

        // Признак жизни «не занят» сбрасывает счётчик.
        assert_eq!(timer.beat(false, start + BLOCKED), Duration::ZERO);
        // И следующий отсчёт снова с нуля.
        assert_eq!(timer.beat(true, start + BLOCKED), Duration::ZERO);
    }

    /// Посредника сначала просят свернуться, и только потом снимают силой.
    ///
    /// `TerminateProcess` не выполняет `Drop` посредника, а спуск по
    /// состояниям TWAIN сделан именно там. Убитый посредник оставляет
    /// источник включённым — аппарат занят для всей системы.
    ///
    /// Проверяется на вспомогательном процессе, который заканчивается сам,
    /// как только ввод закрыт: так ведёт себя и посредник, получив прощание.
    #[test]
    fn the_mediator_is_asked_to_stop_before_it_is_killed() {
        let mut child = std::process::Command::new("cmd")
            .args(["/Q"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("вспомогательный процесс должен запуститься");
        let mut stdin = child.stdin.take();

        shutdown_child(&mut child, &mut stdin, Duration::from_secs(10));

        let status = child.wait().expect("процесс должен завершиться");
        assert!(
            status.success(),
            "посредник должен свернуться сам, а быть убитым: {status:?}"
        );
    }

    /// Процесс, который не сворачивается, снимается силой — но только после
    /// ожидания.
    #[test]
    fn a_stuck_mediator_is_killed_after_the_wait() {
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("вспомогательный процесс должен запуститься");
        let mut stdin = child.stdin.take();

        let started = Instant::now();
        shutdown_child(&mut child, &mut stdin, Duration::from_millis(300));
        let waited = started.elapsed();

        assert!(waited >= Duration::from_millis(300), "сначала ждём");
        let status = child.wait().expect("процесс должен завершиться");
        assert!(
            !status.success(),
            "застрявший посредник снимается силой: {status:?}"
        );
    }
}
