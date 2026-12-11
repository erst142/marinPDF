//! Задание из проводника: конвертация или объединение — с ходом работы.
//!
//! ## Что это
//!
//! Пункт контекстного меню Проводника зовёт программу строкой
//! `marinpdf.exe --convert-to-pdf "файл"` или `marinpdf.exe --merge-to-pdf
//! "файл1" "файл2"`. Здесь такое задание разбирается и выполняется.
//!
//! ## Почему своё место
//!
//! Раньше режим командной строки жил в двух модулях — по одному на команду, —
//! и каждый из них сам показывал результат системным сообщением. Теперь
//! человек видит **ход работы**: конвертация большой книги или объединение
//! десяти документов занимают минуты, и молчаливое ожидание выглядит как
//! зависшая программа. Окно прогресса — то же, что загрузочное при старте
//! (логотип, тёмная тема), только с полосой прогресса и именем текущего
//! файла.
//!
//! ## Ход работы
//!
//! Гранулярность — по файлам: «Файл 2 из 5 — отчёт.docx». Точнее движок
//! конвертации не отдаёт: Word и Excel молчат, пока вёрстывают документ, и
//! спросить их о ходе нечем. Поэтому полоса не показывает проценты — она
//! показывает, что дело идёт.
//!
//! ## Итог
//!
//! Задание возвращает [`Outcome`] — что получилось и с каким текстом. Окно
//! показывает этот текст и закрывается: при успехе само, при неудаче — по
//! кнопке «Закрыть», потому что ошибку надо прочитать.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI32;
use std::sync::Mutex;

use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::ops::merge_to_pdf;
use crate::ops::office_to_pdf;

/// Код выхода запуска из проводника: `0` — удалось, `1` — нет.
///
/// Проводнику код не нужен, но программа должна завершиться честно: ошибка —
/// это ошибка.
pub static EXIT_CODE: AtomicI32 = AtomicI32::new(0);

/// Задание из проводника, ждущее окна прогресса.
///
/// Пока окно не подписалось на ход работы, задание лежит здесь. Начать
/// конвертацию раньше — значит потерять первые шаги, а это первый файл:
/// человек увидит окно, в котором ничего не происходит.
///
/// Задание забирается **один раз**: и окно прогресса, и обычный запуск
/// зовут эту команду, а работать над документом дважды нельзя.
#[derive(Default)]
pub struct Pending {
    /// Само задание.
    job: Mutex<Option<Job>>,
}

impl Pending {
    /// Задание, ждущее окна.
    pub fn with(job: Job) -> Pending {
        Pending {
            job: Mutex::new(Some(job)),
        }
    }

    /// Забрать задание, если оно ещё есть.
    pub fn take(&self) -> Option<Job> {
        self.job.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// Что человек попросил в проводнике.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// Каждый выделенный файл — в свой PDF.
    Convert(Vec<PathBuf>),
    /// Всё выделение — в один PDF.
    Merge(Vec<PathBuf>),
}

/// Стадия работы.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ShellState {
    /// Идёт работа.
    Working,
    /// Готово.
    Done,
    /// Не вышло.
    Failed,
}

/// Ход работы — полезная нагрузка события `app://shell-progress`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellProgress {
    /// Стадия работы.
    pub state: ShellState,
    /// Заголовок операции: «Конвертировать в PDF» или «Объединить в PDF».
    pub title: String,
    /// Текущий файл — имя без пути.
    pub file: Option<String>,
    /// Сколько файлов сделано.
    pub done: usize,
    /// Сколько всего.
    pub total: usize,
    /// Итог: имя готового файла или текст ошибки.
    pub message: Option<String>,
}

/// Итог задания.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Текст для человека: имя готового файла или ошибка.
    pub message: String,
    /// Удалось ли.
    pub ok: bool,
    /// Сколько файлов сделано.
    pub done: usize,
    /// Сколько всего.
    pub total: usize,
    /// Готовые файлы — их можно открыть в приложении.
    pub files: Vec<PathBuf>,
}

impl Job {
    /// Заголовок операции для окна прогресса.
    pub fn title(&self) -> &'static str {
        match self {
            Job::Convert(_) => "Конвертировать в PDF",
            Job::Merge(_) => "Объединить в PDF",
        }
    }

    /// Сколько файлов в задании.
    pub fn len(&self) -> usize {
        match self {
            Job::Convert(files) | Job::Merge(files) => files.len(),
        }
    }

    /// Пусто ли задание.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Разбирает ключи запуска: конвертация или объединение.
///
/// Ключи разные (`--convert-to-pdf` и `--merge-to-pdf`), так что порядок
/// проверки не важен: подходит только один.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Option<Job> {
    let args: Vec<String> = args.into_iter().collect();
    if let Some(request) = office_to_pdf::parse_request(args.clone()) {
        return Some(Job::Convert(request.files));
    }
    merge_to_pdf::parse_request(args).map(|request| Job::Merge(request.files))
}

/// Выполняет задание, отчитываясь о ходе.
///
/// `report` зовётся на каждом шаге: сначала с состоянием «работа», в конце —
/// с состоянием «готово» или «не вышло» и итоговым текстом.
pub fn run(job: &Job, mut report: impl FnMut(ShellProgress)) -> Outcome {
    let outcome = match job {
        Job::Convert(files) => convert(files, &mut report),
        Job::Merge(files) => merge(files, &mut report),
    };
    report(ShellProgress {
        state: if outcome.ok {
            ShellState::Done
        } else {
            ShellState::Failed
        },
        title: job.title().to_string(),
        file: None,
        done: outcome.done,
        total: outcome.total,
        message: Some(outcome.message.clone()),
    });
    outcome
}

/// Конвертирует каждый файл в свой PDF.
fn convert(files: &[PathBuf], report: &mut impl FnMut(ShellProgress)) -> Outcome {
    let title = "Конвертировать в PDF";
    if files.is_empty() {
        return Outcome {
            message: "Не указан файл для конвертации.".to_string(),
            ok: false,
            done: 0,
            total: 0,
            files: Vec::new(),
        };
    }

    let total = files.len();
    let mut done = 0usize;
    let mut made: Vec<PathBuf> = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();

    for file in files {
        report(ShellProgress {
            state: ShellState::Working,
            title: title.to_string(),
            file: Some(file_name(file)),
            done,
            total,
            message: None,
        });
        match office_to_pdf::convert_file(file) {
            Ok(path) => {
                done += 1;
                made.push(path);
            }
            Err(error) => {
                done += 1;
                failed.push((file_name(file), error.to_string()));
            }
        }
    }

    if failed.is_empty() {
        let message = if made.len() == 1 {
            format!("Готово: {}", file_name(&made[0]))
        } else {
            format!("Готово: файлов {}", made.len())
        };
        Outcome {
            message,
            ok: true,
            done,
            total,
            files: made,
        }
    } else {
        // Неудачи перечисляем все: человек нажал «конвертировать» над
        // несколькими файлами и должен знать про каждый, который не вышел.
        let lines: Vec<String> = failed
            .iter()
            .map(|(file, error)| format!("Не удалось конвертировать «{file}»: {error}"))
            .collect();
        Outcome {
            message: lines.join("\n"),
            ok: false,
            done,
            total,
            files: made,
        }
    }
}

/// Объединяет выделенные файлы в один PDF.
fn merge(files: &[PathBuf], report: &mut impl FnMut(ShellProgress)) -> Outcome {
    let title = "Объединить в PDF";
    let total = files.len();
    let result = merge_to_pdf::merge_files_with_progress(files, |index, file| {
        report(ShellProgress {
            state: ShellState::Working,
            title: title.to_string(),
            file: Some(file_name(file)),
            done: index,
            total,
            message: None,
        });
    });

    match result {
        Ok(path) => Outcome {
            message: format!("Готово: {}", file_name(&path)),
            ok: true,
            done: total,
            total,
            files: vec![path],
        },
        Err(error) => Outcome {
            message: error.to_string(),
            ok: false,
            done: 0,
            total,
            files: Vec::new(),
        },
    }
}

/// Имя файла без пути — в окне прогресса путь лишний.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

// ---------------------------------------------------------------------------
// Настройка «открыть после конвертации или объединения»
// ---------------------------------------------------------------------------

/// Ветка реестра, где лежит настройка.
#[cfg(windows)]
const PREFS_KEY: &str = r"Software\marinPDF\ShellJob";

/// Имя значения: открывать ли результат.
#[cfg(windows)]
const OPEN_AFTER_VALUE: &str = "OpenAfter";

/// Открывать ли готовый файл в приложении после работы задания.
///
/// Настройка живёт в реестре, а не в настройках окна. Задание из проводника
/// выполняет **отдельный запуск** программы: окна редактора в нём нет, а
/// `localStorage` интерфейса — вещь другого процесса. Читать переключатель в
/// этом запуске иначе нечем, а человек жмёт «Конвертировать в PDF» в
/// проводнике и ждёт результат в приложении.
///
/// Значения нет — значит, человек переключателем не пользовался, и результат
/// открывается: он ради него и нажимал пункт меню.
pub fn open_after() -> bool {
    #[cfg(windows)]
    {
        open_after_from(read_dword(PREFS_KEY, OPEN_AFTER_VALUE))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Решение «открывать ли результат» по значению из реестра.
///
/// Чистая функция: `None` — значения нет, и умолчание — открывать.
fn open_after_from(value: Option<u32>) -> bool {
    value.map(|value| value != 0).unwrap_or(true)
}

/// Записать настройку «открыть после конвертации или объединения».
pub fn set_open_after(value: bool) -> AppResult<()> {
    #[cfg(windows)]
    {
        write_dword(PREFS_KEY, OPEN_AFTER_VALUE, u32::from(value))
    }
    #[cfg(not(windows))]
    {
        let _ = value;
        Ok(())
    }
}

/// Читает значение типа DWORD из ветки реестра.
///
/// Общая для настроек задания и выбора по пунктам меню Проводника
/// (`ops::explorer`): ветки разные, а чтение одно.
#[cfg(windows)]
pub(crate) fn read_dword(key: &str, name: &str) -> Option<u32> {
    use std::ffi::c_void;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let key = HSTRING::from(key);
    let name = HSTRING::from(name);
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then_some(value)
}

/// Записывает значение типа DWORD в ветку реестра.
///
/// Общая для настроек задания и выбора по пунктам меню Проводника
/// (`ops::explorer`): ветки разные, а запись одна.
#[cfg(windows)]
pub(crate) fn write_dword(key: &str, name: &str, value: u32) -> AppResult<()> {
    use std::ffi::c_void;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};

    let key = HSTRING::from(key);
    let name = HSTRING::from(name);
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_DWORD.0,
            Some(&value as *const u32 as *const c_void),
            std::mem::size_of::<u32>() as u32,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(AppError::msg(format!(
            "Не удалось записать настройку в реестр (код {})",
            status.0
        )));
    }
    Ok(())
}

/// Открыть готовые файлы в приложении.
///
/// Отдельный запуск программы с путями к файлам: она откроет их вкладками.
/// Если приложение уже запущено, плагин «один экземпляр» отдаст пути живому
/// окну — и файл откроется в нём, без второго окна.
pub fn open_in_app(files: &[PathBuf]) {
    if files.is_empty() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    for file in files {
        command.arg(file);
    }
    let _ = command.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Настройка возвращается как была, даже если тест упал.
    struct Restore(Option<bool>);

    impl Drop for Restore {
        fn drop(&mut self) {
            if let Some(value) = self.0 {
                let _ = set_open_after(value);
            }
        }
    }

    /// Значения нет — результат открывается: человек нажимал пункт меню ради
    /// готового файла, и молчаливый отказ выглядел бы как сбой.
    #[test]
    fn the_result_opens_by_default() {
        assert!(open_after_from(None));
        assert!(open_after_from(Some(1)));
        assert!(!open_after_from(Some(0)));
    }

    /// Настройка «открыть после» живёт в реестре и читается тем же запуском
    /// программы, который делает задание.
    ///
    /// Это не украшение: задание из проводника — отдельный запуск без окна,
    /// и `localStorage` интерфейса ему недоступен. Поэтому и проверка идёт
    /// через реестр, а не через настройки окна.
    #[test]
    #[cfg(windows)]
    fn the_open_after_setting_survives_a_round_trip() {
        let saved = open_after();
        let _restore = Restore(Some(saved));

        set_open_after(!saved).expect("запись настройки");
        assert_eq!(
            open_after(),
            !saved,
            "настройка должна читаться тем же способом, каким пишется"
        );

        // Выключенной она тоже должна оставаться выключенной: значение «ноль»
        // — это «не открывать», а не «не задано».
        set_open_after(false).expect("запись выключенной настройки");
        assert!(!open_after());
    }

    #[test]
    fn reads_the_convert_flag() {
        let job = parse(["--convert-to-pdf".to_string(), r"C:\a.docx".to_string()])
            .expect("задание разобрано");
        assert_eq!(job, Job::Convert(vec![PathBuf::from(r"C:\a.docx")]));
        assert_eq!(job.title(), "Конвертировать в PDF");
    }

    #[test]
    fn reads_the_merge_flag() {
        let job = parse([
            "--merge-to-pdf".to_string(),
            r"C:\a.docx".to_string(),
            r"C:\b.pdf".to_string(),
        ])
        .expect("задание разобрано");
        assert_eq!(
            job,
            Job::Merge(vec![PathBuf::from(r"C:\a.docx"), PathBuf::from(r"C:\b.pdf")])
        );
        assert_eq!(job.title(), "Объединить в PDF");
    }

    #[test]
    fn without_a_flag_there_is_no_job() {
        assert!(parse([r"C:\a.docx".to_string()]).is_none());
        assert!(parse(Vec::<String>::new()).is_none());
    }

    #[test]
    fn an_empty_job_is_not_a_job() {
        // Ключ есть, а файла нет — задание пустое, работать не над чем.
        let job = parse(["--convert-to-pdf".to_string()]).expect("задание разобрано");
        assert!(job.is_empty());
    }

    #[test]
    fn an_empty_conversion_fails_honestly() {
        let mut steps: Vec<ShellProgress> = Vec::new();
        let outcome = run(&Job::Convert(Vec::new()), |step| steps.push(step));
        assert!(!outcome.ok);
        assert!(outcome.message.contains("Не указан файл"), "{}", outcome.message);
        // Ход работы всё равно отмечен: окно должно показать, чем закончилось.
        assert_eq!(steps.last().map(|step| step.state), Some(ShellState::Failed));
    }

    #[test]
    fn a_merge_of_one_file_fails_honestly() {
        let mut steps: Vec<ShellProgress> = Vec::new();
        let outcome = run(&Job::Merge(vec![PathBuf::from(r"C:\a.pdf")]), |step| {
            steps.push(step)
        });
        assert!(!outcome.ok);
        assert!(outcome.message.contains("два файла"), "{}", outcome.message);
        assert_eq!(steps.last().map(|step| step.state), Some(ShellState::Failed));
    }

    #[test]
    fn the_final_step_carries_the_result() {
        // Задание без файлов конвертации: итог — отказ, и он приходит
        // последним шагом, с текстом и состоянием.
        let mut steps: Vec<ShellProgress> = Vec::new();
        run(&Job::Convert(Vec::new()), |step| steps.push(step));
        let last = steps.last().expect("шаг есть");
        assert!(last.message.is_some());
        assert_eq!(last.total, 0);
    }
}
