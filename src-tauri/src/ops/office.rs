//! Конвертация офисных документов в PDF силами установленных офисных пакетов.
//!
//! ## Зачем несколько движков
//!
//! Своего движка вёрстки `.docx` не написать — это работа на человеко-годы, и
//! результат всё равно разойдётся с оригиналом. Значит, конвертирует тот пакет,
//! который уже стоит у пользователя. Их пять, и все они разные:
//!
//! | Пакет | Механизм | Замечание |
//! |---|---|---|
//! | Microsoft Office | COM-автоматизация через PowerShell | эталон вёрстки для OOXML |
//! | Р7-Офис / ONLYOFFICE | `converter\x2t.exe` + XML задания | тот же движок, что в их вебе |
//! | LibreOffice | `--headless --convert-to pdf` | родной для OpenDocument |
//! | WPS Office | COM, ProgID `KWPS`/`KET`/`KWPP` | API повторяет Microsoft |
//! | МойОфис | — | фоновой конвертации не предоставляет |
//!
//! ## Про МойОфис
//!
//! Публичного интерфейса командной строки или COM у настольных редакций
//! МойОфис нет: конвертация в PDF доступна только в серверных продуктах и
//! SDK. Мы честно показываем пакет в списке со статусом «фоновая конвертация не
//! поддерживается» и предлагаем другой движок, а не делаем вид, что кнопка
//! работает. Точка расширения оставлена: как только CLI появится, достаточно
//! добавить путь и шаблон аргументов.
//!
//! ## Грабли, которые здесь уже обойдены
//!
//! * **PowerPoint не умеет прятаться.** Присвоение `Visible = $false` он
//!   встречает ошибкой. Окно подавляется на открытии — последним аргументом
//!   `Presentations.Open(..., WithWindow: $false)`.
//! * **LibreOffice без своего профиля бесполезен.** Если у пользователя открыт
//!   LibreOffice, `--headless` молча присоединяется к живому процессу и не
//!   конвертирует ничего. Лечится `-env:UserInstallation`, который уводит вызов
//!   в отдельный профиль.
//! * **Файл, скачанный из интернета**, открывается в защищённом просмотре и
//!   вешает диалог посреди фоновой операции. Перед открытием снимаем метку зоны
//!   (`Unblock-File`).
//! * **Документ с паролем.** Word без пароля показал бы диалог и ждал вечно.
//!   Передаём заведомо неверный пароль: у незащищённого файла он игнорируется,
//!   у защищённого вызов сразу падает с внятной ошибкой.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, Timer};
use crate::pdfdoc;
use crate::util;

// ---------------------------------------------------------------------------
// Список движков
// ---------------------------------------------------------------------------

/// Выбор пользователя в настройках.
///
/// По проводу идёт строкой через `parse`/`slug`, а не через serde: у
/// LibreOffice там `libreoffice`, а `kebab-case` дал бы `libre-office`.
/// Подгонять одно под другое нельзя — см. комментарий выше.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OfficeEngineId {
    /// Первый подходящий из установленных.
    Auto,
    MsOffice,
    R7Office,
    LibreOffice,
    Wps,
    MyOffice,
}

impl Default for OfficeEngineId {
    fn default() -> Self {
        OfficeEngineId::Auto
    }
}

impl OfficeEngineId {
    pub fn parse(value: Option<&str>) -> OfficeEngineId {
        match value.unwrap_or("auto").trim().to_lowercase().as_str() {
            "ms-office" | "msoffice" | "microsoft" => OfficeEngineId::MsOffice,
            "r7-office" | "r7" | "onlyoffice" => OfficeEngineId::R7Office,
            "libreoffice" | "libre" => OfficeEngineId::LibreOffice,
            "wps" => OfficeEngineId::Wps,
            "my-office" | "myoffice" => OfficeEngineId::MyOffice,
            _ => OfficeEngineId::Auto,
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            OfficeEngineId::Auto => "auto",
            OfficeEngineId::MsOffice => "ms-office",
            OfficeEngineId::R7Office => "r7-office",
            OfficeEngineId::LibreOffice => "libreoffice",
            OfficeEngineId::Wps => "wps",
            OfficeEngineId::MyOffice => "my-office",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            OfficeEngineId::Auto => "Автоматически",
            OfficeEngineId::MsOffice => "Microsoft Office",
            OfficeEngineId::R7Office => "Р7-Офис / ONLYOFFICE",
            OfficeEngineId::LibreOffice => "LibreOffice",
            OfficeEngineId::Wps => "WPS Office",
            OfficeEngineId::MyOffice => "МойОфис",
        }
    }
}

/// Состояние движка в системе — показывается на экране внешних модулей.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeEngineInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// Как именно вызывается: `com`, `cli`, `none`.
    pub kind: &'static str,
    pub found: bool,
    pub path: Option<String>,
    /// Умеет ли пакет конвертировать без показа окон.
    pub headless: bool,
    pub note: Option<String>,
    pub download_url: &'static str,
}

/// Найденный движок вместе со всем, что нужно для запуска.
#[derive(Debug, Clone)]
enum Located {
    /// COM-автоматизация: три ProgID для текста, таблиц и презентаций.
    Com {
        id: OfficeEngineId,
        word: &'static str,
        excel: &'static str,
        powerpoint: &'static str,
    },
    /// `soffice --headless`.
    LibreOffice { path: PathBuf },
    /// `x2t.exe` с XML-заданием.
    X2t { path: PathBuf },
}

impl Located {
    fn id(&self) -> OfficeEngineId {
        match self {
            Located::Com { id, .. } => *id,
            Located::LibreOffice { .. } => OfficeEngineId::LibreOffice,
            Located::X2t { .. } => OfficeEngineId::R7Office,
        }
    }
}

// ---------------------------------------------------------------------------
// Поиск установленных пакетов
// ---------------------------------------------------------------------------

/// Значение по умолчанию у ключа реестра.
///
/// Отдельный крейт для реестра в дерево не тащим — по всему проекту принят
/// приём «спросить `reg query`». Имя значения по умолчанию локализовано
/// («(По умолчанию)»), поэтому режем строку по константе типа, а не по имени.
#[cfg(windows)]
fn registry_default(key: &str) -> Option<String> {
    let output = util::quiet_command("reg")
        .args(["query", key, "/ve"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let dump = String::from_utf8_lossy(&output.stdout);
    for line in dump.lines() {
        if let Some((_, rest)) = line
            .split_once("REG_SZ")
            .or_else(|| line.split_once("REG_EXPAND_SZ"))
        {
            let value = rest.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn registry_default(_key: &str) -> Option<String> {
    None
}

/// Есть ли в системе такой COM-класс.
fn progid_registered(progid: &str) -> bool {
    #[cfg(windows)]
    {
        let key = format!(r"HKEY_CLASSES_ROOT\{progid}\CLSID");
        return registry_default(&key).is_some();
    }
    #[cfg(not(windows))]
    {
        let _ = progid;
        false
    }
}

/// Путь к программе из раздела `App Paths`.
fn app_path(exe: &str) -> Option<PathBuf> {
    for root in [
        r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths",
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths",
    ] {
        if let Some(value) = registry_default(&format!(r"{root}\{exe}")) {
            let path = PathBuf::from(value.trim_matches('"'));
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn find_ms_office() -> Option<PathBuf> {
    if !progid_registered("Word.Application")
        && !progid_registered("Excel.Application")
        && !progid_registered("PowerPoint.Application")
    {
        return None;
    }
    app_path("Winword.exe")
        .or_else(|| app_path("Excel.exe"))
        .or_else(|| app_path("powerpnt.exe"))
        .or_else(|| {
            util::find_executable(
                &[
                    r"C:\Program Files\Microsoft Office\root\Office16\WINWORD.EXE",
                    r"C:\Program Files\Microsoft Office\Office16\WINWORD.EXE",
                    r"C:\Program Files (x86)\Microsoft Office\root\Office16\WINWORD.EXE",
                ],
                &[],
            )
        })
        // ProgID есть, а файла не нашли: автоматизация всё равно поднимется —
        // COM сам знает, где лежит сервер.
        .or_else(|| Some(PathBuf::from("Word.Application")))
}

fn find_wps() -> Option<PathBuf> {
    if !progid_registered("KWPS.Application") && !progid_registered("KET.Application") {
        return None;
    }
    app_path("wps.exe")
        .or_else(|| app_path("et.exe"))
        .or_else(|| Some(PathBuf::from("KWPS.Application")))
}

pub(crate) fn find_libreoffice() -> Option<PathBuf> {
    util::find_executable(
        &[
            r"C:\Program Files\LibreOffice\program\soffice.exe",
            r"C:\Program Files (x86)\LibreOffice\program\soffice.exe",
            "/usr/bin/soffice",
            "/Applications/LibreOffice.app/Contents/MacOS/soffice",
        ],
        &["soffice.exe", "soffice", "libreoffice"],
    )
}

/// Конвертер Р7-Офиса и ONLYOFFICE — это один и тот же `x2t.exe`: Р7 собран из
/// той же кодовой базы под другим брендом.
fn find_x2t() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = vec![
        r"C:\Program Files\ONLYOFFICE\DesktopEditors\converter\x2t.exe".into(),
        r"C:\Program Files (x86)\ONLYOFFICE\DesktopEditors\converter\x2t.exe".into(),
        r"C:\Program Files\R7-Office\DesktopEditors\converter\x2t.exe".into(),
        r"C:\Program Files\R7-Office\Desktop\converter\x2t.exe".into(),
        r"C:\Program Files (x86)\R7-Office\DesktopEditors\converter\x2t.exe".into(),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(&local)
                .join(r"Programs\ONLYOFFICE\DesktopEditors\converter\x2t.exe"),
        );
    }
    for candidate in &candidates {
        if candidate.is_file() {
            return Some(candidate.clone());
        }
    }

    // Установщик разрешает выбрать другой каталог. Спрашиваем, где лежит сам
    // редактор, и смотрим `converter` рядом с ним.
    for exe in ["DesktopEditors.exe", "R7-Office.exe", "ONLYOFFICE.exe"] {
        if let Some(path) = app_path(exe) {
            if let Some(dir) = path.parent() {
                let x2t = dir.join("converter").join("x2t.exe");
                if x2t.is_file() {
                    return Some(x2t);
                }
            }
        }
    }
    None
}

/// МойОфис ищем по каталогу установки: интерфейса автоматизации у него нет,
/// но показать пакет в списке и объяснить положение дел мы обязаны.
fn find_myoffice() -> Option<PathBuf> {
    let roots = [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Programs")),
    ];
    for root in roots.into_iter().flatten() {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.contains("myoffice") || name.contains("мойофис") {
                return Some(entry.path());
            }
        }
    }
    None
}

/// Что из офисных пакетов доступно прямо сейчас.
pub fn engines() -> Vec<OfficeEngineInfo> {
    let ms = find_ms_office();
    let r7 = find_x2t();
    let libre = find_libreoffice();
    let wps = find_wps();
    let my = find_myoffice();

    vec![
        OfficeEngineInfo {
            id: "ms-office",
            name: "Microsoft Office",
            kind: "com",
            found: ms.is_some(),
            path: ms.map(|p| util::path_str(&p)),
            headless: true,
            note: None,
            download_url: "https://www.microsoft.com/microsoft-365",
        },
        OfficeEngineInfo {
            id: "r7-office",
            name: "Р7-Офис / ONLYOFFICE",
            kind: "cli",
            found: r7.is_some(),
            path: r7.map(|p| util::path_str(&p)),
            headless: true,
            note: Some(
                "Конвертирует встроенный x2t — тот же движок, что в веб-редакторах.".into(),
            ),
            download_url: "https://r7-office.ru/",
        },
        OfficeEngineInfo {
            id: "libreoffice",
            name: "LibreOffice",
            kind: "cli",
            found: libre.is_some(),
            path: libre.map(|p| util::path_str(&p)),
            headless: true,
            note: Some("Родной движок для форматов OpenDocument.".into()),
            download_url: "https://ru.libreoffice.org/download/",
        },
        OfficeEngineInfo {
            id: "wps",
            name: "WPS Office",
            kind: "com",
            found: wps.is_some(),
            path: wps.map(|p| util::path_str(&p)),
            headless: true,
            note: Some("Автоматизация повторяет интерфейс Microsoft Office.".into()),
            download_url: "https://www.wps.com/",
        },
        OfficeEngineInfo {
            id: "my-office",
            name: "МойОфис",
            kind: "none",
            found: my.is_some(),
            path: my.map(|p| util::path_str(&p)),
            headless: false,
            note: Some(
                "Фоновая конвертация не поддерживается: у настольных редакций МойОфис \
                 нет ни интерфейса командной строки, ни COM-автоматизации. \
                 Документ придётся сохранить в PDF из самого редактора."
                    .into(),
            ),
            download_url: "https://myoffice.ru/",
        },
    ]
}

// ---------------------------------------------------------------------------
// Маршрутизация
// ---------------------------------------------------------------------------

/// Форматы OpenDocument: их лучше всех открывает LibreOffice — это его родной
/// формат, остальные пакеты читают его с потерями.
const OPENDOCUMENT: &[&str] = &["odt", "ods", "odp", "odg", "fodt", "fods", "odf"];

fn extension_of(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn locate(id: OfficeEngineId) -> Option<Located> {
    match id {
        OfficeEngineId::MsOffice => find_ms_office().map(|_| Located::Com {
            id: OfficeEngineId::MsOffice,
            word: "Word.Application",
            excel: "Excel.Application",
            powerpoint: "PowerPoint.Application",
        }),
        OfficeEngineId::Wps => find_wps().map(|_| Located::Com {
            id: OfficeEngineId::Wps,
            word: "KWPS.Application",
            excel: "KET.Application",
            powerpoint: "KWPP.Application",
        }),
        OfficeEngineId::R7Office => find_x2t().map(|path| Located::X2t { path }),
        OfficeEngineId::LibreOffice => find_libreoffice().map(|path| Located::LibreOffice { path }),
        OfficeEngineId::MyOffice | OfficeEngineId::Auto => None,
    }
}

/// Порядок автоматического выбора.
///
/// Зависит от формата, а не только от того, что установлено: OpenDocument
/// отдаём LibreOffice, всё остальное — Microsoft Office, который для OOXML
/// является эталоном вёрстки.
fn preference_order(extension: &str) -> [OfficeEngineId; 4] {
    if OPENDOCUMENT.contains(&extension) {
        [
            OfficeEngineId::LibreOffice,
            OfficeEngineId::R7Office,
            OfficeEngineId::MsOffice,
            OfficeEngineId::Wps,
        ]
    } else {
        [
            OfficeEngineId::MsOffice,
            OfficeEngineId::R7Office,
            OfficeEngineId::LibreOffice,
            OfficeEngineId::Wps,
        ]
    }
}

fn choose(requested: OfficeEngineId, extension: &str) -> AppResult<Located> {
    if requested != OfficeEngineId::Auto {
        if requested == OfficeEngineId::MyOffice {
            return Err(AppError::ToolMissing(
                "МойОфис не умеет конвертировать документы в фоне — у настольных редакций \
                 нет ни командной строки, ни COM-автоматизации. Выберите в настройках другой \
                 движок или сохраните файл в PDF из самого редактора."
                    .into(),
            ));
        }
        return locate(requested).ok_or_else(|| {
            AppError::ToolMissing(format!(
                "{} не найден. Выберите другой движок в настройках или переключитесь на \
                 автоматический выбор.",
                requested.title()
            ))
        });
    }

    for candidate in preference_order(extension) {
        if let Some(found) = locate(candidate) {
            return Ok(found);
        }
    }
    Err(AppError::ToolMissing(
        "ни одного офисного пакета. Установите LibreOffice (https://ru.libreoffice.org/download/), \
         Р7-Офис или Microsoft Office — конвертация вёрстки без них невозможна."
            .into(),
    ))
}

// ---------------------------------------------------------------------------
// Запуск процессов
// ---------------------------------------------------------------------------

/// Ждать дольше десяти минут бессмысленно: столько не конвертируется даже
/// книга на тысячу страниц, а вот зависший на диалоге редактор молчит вечно.
const TIMEOUT: Duration = Duration::from_secs(600);

struct RunResult {
    success: bool,
    output: String,
}

/// Запускает процесс с ограничением по времени.
///
/// Потоки вывода уводим в файлы, а не в трубы: читать трубу и одновременно
/// следить за таймером — это отдельный поток на каждый поток вывода, а файлы
/// дают то же самое даром и переживают принудительное завершение.
fn run_limited(mut command: std::process::Command, work: &Path, label: &str) -> AppResult<RunResult> {
    let log = work.join("engine.log");
    let file = std::fs::File::create(&log)?;
    let errors = file.try_clone()?;
    command.stdout(file).stderr(errors);

    let mut child = command
        .spawn()
        .map_err(|e| AppError::msg(format!("Не удалось запустить {label}: {e}")))?;
    // Задание Windows: по таймауту `kill` остановит не только верхний процесс,
    // но и всех, кого он поднял. Дескриптор держим до конца функции.
    let _job = super::jobobject::Job::attach(&child);

    let started = Instant::now();
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if started.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(AppError::msg(format!(
                    "{label} не ответил за {} минут и был остановлен. Обычно это значит, \
                     что редактор показал диалог: проверьте, не защищён ли документ паролем.",
                    TIMEOUT.as_secs() / 60
                )));
            }
            None => std::thread::sleep(Duration::from_millis(120)),
        }
    };

    let text = std::fs::read(&log)
        .map(|bytes| decode_console(&bytes))
        .unwrap_or_default();
    Ok(RunResult {
        success: status.success(),
        output: text,
    })
}

/// Вывод консольных программ на русской Windows приходит в кодировке OEM.
///
/// Разбирать её честно — значит тащить таблицу перекодировки ради сообщений об
/// ошибках. Пробуем UTF-8, а если не вышло — оставляем только печатаемый ASCII:
/// имена файлов и коды ошибок сохранятся, а кракозябр не будет.
fn decode_console(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes
            .iter()
            .map(|b| {
                if b.is_ascii_graphic() || *b == b' ' || *b == b'\n' || *b == b'\r' {
                    *b as char
                } else {
                    '.'
                }
            })
            .collect(),
    }
}

fn tail(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= limit {
        return trimmed.to_string();
    }
    trimmed
        .chars()
        .rev()
        .take(limit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

// ---------------------------------------------------------------------------
// COM-автоматизация через PowerShell
// ---------------------------------------------------------------------------

/// Скрипт автоматизации.
///
/// Написан так, чтобы **гарантированно** отпустить редактор: `.Quit()` стоит в
/// `finally`, а сразу за ним — освобождение COM-объектов. Иначе после десятка
/// конвертаций в системе висел бы десяток невидимых процессов Word.
const AUTOMATION: &str = r#"
param(
    [Parameter(Mandatory=$true)][string]$In,
    [Parameter(Mandatory=$true)][string]$Out,
    [Parameter(Mandatory=$true)][ValidateSet('word','excel','powerpoint')][string]$Kind,
    [Parameter(Mandatory=$true)][string]$ProgId
)

$ErrorActionPreference = 'Stop'
# Заведомо неверный пароль: у обычного документа он игнорируется, а защищённый
# сразу падает с ошибкой вместо ожидания ввода в невидимом окне.
$junkPassword = 'marinpdf-not-a-password'
$app = $null
$doc = $null

try {
    # Файл из интернета иначе открылся бы в защищённом просмотре.
    try { Unblock-File -Path $In -ErrorAction SilentlyContinue } catch {}

    $app = New-Object -ComObject $ProgId

    switch ($Kind) {
        'word' {
            try { $app.Visible = $false } catch {}
            try { $app.DisplayAlerts = 0 } catch {}
            try { $app.AutomationSecurity = 3 } catch {}
            $doc = $app.Documents.Open($In, $false, $true, $false, $junkPassword, '', $true)
            try {
                # Тринадцатый аргумент — BitmapMissingFonts. Он должен быть
                # выключен: иначе Word рисует отсутствующий шрифт картинкой,
                # и в PDF вместо текста оказывается растр, который мыло на
                # любом увеличении. Остальные аргументы: печать, не «для экрана»
                # (иначе картинки уезжают в 96 точек на дюйм), все страницы,
                # содержимое документа, закладки по заголовкам и теги
                # структуры — по ним PDF ищут и читают.
                $doc.ExportAsFixedFormat($Out, 17, $false, 0, 0, 1, 1, 0, $true, $true, 1, $true, $false, $false)
            } catch {
                # У WPS Writer этого метода может не быть — сохраняем обычным путём.
                $doc.SaveAs2($Out, 17)
            }
            $doc.Close(0)
        }
        'excel' {
            try { $app.Visible = $false } catch {}
            try { $app.DisplayAlerts = $false } catch {}
            try { $app.AskToUpdateLinks = $false } catch {}
            try { $app.EnableEvents = $false } catch {}
            try { $app.AutomationSecurity = 3 } catch {}
            $doc = $app.Workbooks.Open($In, 0, $true, [Type]::Missing, $junkPassword)
            try {
                $doc.ExportAsFixedFormat(0, $Out)
            } catch {
                $doc.SaveAs($Out, 57)
            }
            $doc.Close($false)
        }
        'powerpoint' {
            # PowerPoint встречает `Visible = $false` ошибкой: окно подавляется
            # последним аргументом `Open`.
            try { $app.DisplayAlerts = 1 } catch {}
            try { $app.AutomationSecurity = 3 } catch {}
            $doc = $app.Presentations.Open($In, $true, $false, $false)
            try {
                $doc.SaveAs($Out, 32)
            } catch {
                $doc.ExportAsFixedFormat($Out, 2)
            }
            $doc.Close()
        }
    }

    if (-not (Test-Path -LiteralPath $Out)) {
        throw 'Редактор отработал, но файл PDF не появился.'
    }
    exit 0
}
catch {
    Write-Output ("ОШИБКА: " + $_.Exception.Message)
    exit 1
}
finally {
    if ($doc -ne $null) {
        try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($doc) } catch {}
        $doc = $null
    }
    if ($app -ne $null) {
        try { $app.Quit() } catch {}
        try { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($app) } catch {}
        $app = $null
    }
    [GC]::Collect()
    [GC]::WaitForPendingFinalizers()
}
"#;

/// Записывает скрипт PowerShell **с меткой порядка байтов**.
///
/// Без BOM Windows PowerShell 5.1 читает `.ps1` не как UTF-8, а в системной
/// кодировке — на русской Windows это cp1251. Кириллица разваливается на пары
/// байтов, и часть из них попадает в диапазон типографских кавычек: у буквы
/// «т» (U+0442 → D1 82) второй байт даёт U+201A. А PowerShell считает
/// типографские кавычки полноценными ограничителями строк наравне с ASCII.
///
/// Итог: строка `throw 'Редактор отработал…'` обрывалась на первой же «т»,
/// дальше сыпались `UnexpectedToken` и `MissingEndCurlyBrace`, и пользователь
/// видел разбор скрипта вместо результата конвертации. BOM снимает вопрос:
/// по нему интерпретатор однозначно выбирает UTF-8.
fn write_script(path: &Path, body: &str) -> AppResult<()> {
    let mut bytes = Vec::with_capacity(body.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(body.as_bytes());
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Какое приложение открывает этот формат.
fn automation_kind(extension: &str) -> Option<&'static str> {
    match extension {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "rtf" | "odt" | "txt" | "wps" => {
            Some("word")
        }
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "ods" | "csv" | "et" => Some("excel"),
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" | "odp" | "dps" => {
            Some("powerpoint")
        }
        _ => None,
    }
}

fn convert_com(
    engine: &Located,
    input: &Path,
    output: &Path,
    work: &Path,
) -> AppResult<&'static str> {
    let Located::Com {
        id,
        word,
        excel,
        powerpoint,
    } = engine
    else {
        unreachable!("вызов COM-ветки не для COM-движка");
    };

    let extension = extension_of(input);
    let kind = automation_kind(&extension).ok_or_else(|| {
        AppError::msg(format!(
            "{} не открывает файлы «.{extension}»",
            id.title()
        ))
    })?;
    let progid = match kind {
        "word" => *word,
        "excel" => *excel,
        _ => *powerpoint,
    };

    let script = work.join("convert.ps1");
    // Скрипт кладём файлом, а не передаём через `-Command`: пути с пробелами,
    // кавычками и кириллицей в командной строке PowerShell разбираются
    // непредсказуемо, а `-File` принимает их как есть.
    write_script(&script, AUTOMATION.trim_start())?;

    let mut command = util::quiet_command("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &util::path_str(&script),
        "-In",
        &util::path_str(input),
        "-Out",
        &util::path_str(output),
        "-Kind",
        kind,
        "-ProgId",
        progid,
    ]);

    let result = run_limited(command, work, id.title())?;
    if !result.success || !output.is_file() {
        return Err(AppError::msg(format!(
            "{} не смог преобразовать документ. {}",
            id.title(),
            tail(&result.output, 400)
        )));
    }
    Ok(match id {
        OfficeEngineId::Wps => "Преобразовано через WPS Office",
        _ => "Преобразовано через Microsoft Office",
    })
}

// ---------------------------------------------------------------------------
// LibreOffice
// ---------------------------------------------------------------------------

/// Фильтр экспорта в PDF для каждого модуля LibreOffice.
///
/// У движка свой фильтр на каждый модуль: текст, таблицы, слайды, чертежи,
/// формулы. Фильтр выбирают по расширению — иначе движок возьмёт фильтр по
/// умолчанию, а для документа из другого модуля он не тот: таблица уедет в
/// PDF как страница текста, и вёрстка развалится.
fn libreoffice_filter(extension: &str) -> Option<&'static str> {
    match extension {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "dotm" | "rtf" | "odt" | "txt" | "wps" => {
            Some("writer_pdf_Export")
        }
        "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "ods" | "csv" | "et" => {
            Some("calc_pdf_Export")
        }
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx" | "odp" | "dps" => {
            Some("impress_pdf_Export")
        }
        "odg" | "otg" | "fodg" => Some("draw_pdf_Export"),
        "odf" | "mml" => Some("math_pdf_Export"),
        _ => None,
    }
}

/// Параметры экспорта в PDF: картинки не уменьшать, качество — повыше.
///
/// По умолчанию LibreOffice уменьшает картинки до трёхсот точек на дюйм и
/// жмёт JPEG до семидесяти пяти процентов. Для «как в оригинале» это ровно то,
/// что нужно убрать: уменьшенная картинка назад не увеличивается, и скан или
/// фотография в PDF оказываются мыльнее оригинала.
const PDF_EXPORT_OPTIONS: &str = r#"{"ReduceImageResolution":{"type":"boolean","value":"false"},"Quality":{"type":"long","value":"95"}}"#;

fn convert_libreoffice(
    soffice: &Path,
    input: &Path,
    output: &Path,
    work: &Path,
) -> AppResult<&'static str> {
    // Свой профиль обязателен. Без него `--headless` присоединяется к уже
    // запущенному LibreOffice пользователя, тихо ничего не делает и возвращает
    // нулевой код возврата — самый неприятный вид отказа.
    let profile = work.join("profile");
    let profile_url = format!(
        "-env:UserInstallation=file:///{}",
        util::path_str(&profile).replace('\\', "/")
    );

    // Имя результата LibreOffice выбирает сам — по имени исходника.
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".into());
    let produced = work.join(format!("{stem}.pdf"));

    // Сначала — с фильтром модуля и параметрами качества. Если движок их не
    // понял (старая версия, незнакомый формат), повторяем обычным «pdf»:
    // конверсия без параметров работает всегда, и лучше обычный PDF, чем
    // никакого.
    let extension = extension_of(input);
    let mut targets: Vec<String> = Vec::new();
    if let Some(filter) = libreoffice_filter(&extension) {
        targets.push(format!("pdf:{filter}:{PDF_EXPORT_OPTIONS}"));
    }
    targets.push("pdf".to_string());

    let mut report = String::new();
    for target in &targets {
        // LibreOffice не перезаписывает результат: если файл с таким именем
        // уже есть, он молча его пропускает. Перед повтором старый убираем —
        // иначе повторная попытка «успешно» возьмёт результат прошлой.
        let _ = std::fs::remove_file(&produced);

        let mut command = util::quiet_command(soffice);
        command
            .arg(&profile_url)
            .arg("--headless")
            .arg("--norestore")
            .arg("--invisible")
            .arg("--nolockcheck")
            .arg("--nodefault")
            .arg("--nofirststartwizard")
            .arg("--convert-to")
            .arg(target)
            .arg("--outdir")
            .arg(util::path_str(work))
            .arg(util::path_str(input));

        let result = run_limited(command, work, "LibreOffice")?;
        report = tail(&result.output, 400);
        if result.success && produced.is_file() {
            util::copy_atomic(&produced, output)?;
            return Ok("Преобразовано через LibreOffice");
        }
    }

    Err(AppError::msg(format!(
        "LibreOffice отработал, но PDF на выходе не появился. {report}"
    )))
}

// ---------------------------------------------------------------------------
// Р7-Офис / ONLYOFFICE
// ---------------------------------------------------------------------------

/// Код формата PDF в таблице форматов x2t — `0x0201`.
const X2T_PDF: u32 = 0x0201;

fn convert_x2t(x2t: &Path, input: &Path, output: &Path, work: &Path) -> AppResult<&'static str> {
    // Каталог со шрифтами и файл AllFonts.js лежат рядом с самим конвертером;
    // без них x2t рисует текст «квадратами».
    let root = x2t.parent().and_then(Path::parent);
    let fonts = root.map(|r| r.join("fonts"));

    let task = work.join("params.xml");
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    xml.push_str("<TaskQueueDataConvert xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" ");
    xml.push_str("xmlns:xsd=\"http://www.w3.org/2001/XMLSchema\">\n");
    xml.push_str(&format!("  <m_sKey>marinpdf</m_sKey>\n"));
    xml.push_str(&format!(
        "  <m_sFileFrom>{}</m_sFileFrom>\n",
        escape_xml(&util::path_str(input))
    ));
    xml.push_str(&format!(
        "  <m_sFileTo>{}</m_sFileTo>\n",
        escape_xml(&util::path_str(output))
    ));
    xml.push_str(&format!("  <m_nFormatTo>{X2T_PDF}</m_nFormatTo>\n"));
    xml.push_str("  <m_bIsNoBase64>true</m_bIsNoBase64>\n");
    xml.push_str(&format!(
        "  <m_sTempDir>{}</m_sTempDir>\n",
        escape_xml(&util::path_str(work))
    ));
    if let Some(fonts) = fonts.filter(|p| p.is_dir()) {
        xml.push_str(&format!(
            "  <m_sFontDir>{}</m_sFontDir>\n",
            escape_xml(&util::path_str(&fonts))
        ));
    }
    xml.push_str("</TaskQueueDataConvert>\n");
    std::fs::write(&task, xml.as_bytes())?;

    let mut command = util::quiet_command(x2t);
    command.arg(util::path_str(&task));

    let result = run_limited(command, work, "Р7-Офис")?;
    if !result.success || !output.is_file() {
        return Err(AppError::msg(format!(
            "Конвертер Р7-Офиса не справился. {}",
            tail(&result.output, 400)
        )));
    }
    Ok("Преобразовано через Р7-Офис")
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// Точка входа
// ---------------------------------------------------------------------------

/// Форматы, которые умеет принимать хотя бы один из движков.
pub const OFFICE_EXTENSIONS: &[&str] = &[
    "doc", "docx", "docm", "dot", "dotx", "dotm", "rtf", "odt", "txt", "xls", "xlsx", "xlsm",
    "xlsb", "xlt", "xltx", "ods", "csv", "ppt", "pptx", "pptm", "pps", "ppsx", "pot", "potx",
    "odp",
];

/// Преобразует офисный документ в PDF выбранным (или подобранным) движком.
pub fn convert(input: &Path, output: &Path, requested: OfficeEngineId) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    if !input.is_file() {
        return Err(AppError::msg(format!(
            "Файл не найден: {}",
            util::path_str(input)
        )));
    }

    let extension = extension_of(input);
    let engine = choose(requested, &extension)?;
    let work = util::scratch_dir("office")?;

    let result = (|| -> AppResult<OpOutcome> {
        let note = match &engine {
            Located::Com { .. } => convert_com(&engine, input, output, &work)?,
            Located::LibreOffice { path } => convert_libreoffice(path, input, output, &work)?,
            Located::X2t { path } => convert_x2t(path, input, output, &work)?,
        };

        let pages = pdfdoc::load(output, None)
            .map(|d| pdfdoc::page_count(&d))
            .unwrap_or(0);
        Ok(OpOutcome::single(output, pages, timer.ms()).note(note))
    })();

    let _ = std::fs::remove_dir_all(&work);

    // Осечка выбранного движка — не повод сдаваться, если рядом есть другой.
    // Но пробуем запасной только при автоматическом выборе: явный выбор
    // пользователя молча подменять нельзя.
    match result {
        Ok(outcome) => Ok(outcome),
        Err(error) if requested == OfficeEngineId::Auto => {
            match fallback(&engine, input, output, &extension) {
                Some(Ok(outcome)) => Ok(outcome),
                _ => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

/// Второй заход другим движком — на случай, если первый оказался сломан.
fn fallback(
    failed: &Located,
    input: &Path,
    output: &Path,
    extension: &str,
) -> Option<AppResult<OpOutcome>> {
    let failed_id = failed.id();
    for candidate in preference_order(extension) {
        if candidate == failed_id {
            continue;
        }
        if locate(candidate).is_some() {
            return Some(convert(input, output, candidate));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_ids_round_trip() {
        for id in [
            OfficeEngineId::Auto,
            OfficeEngineId::MsOffice,
            OfficeEngineId::R7Office,
            OfficeEngineId::LibreOffice,
            OfficeEngineId::Wps,
            OfficeEngineId::MyOffice,
        ] {
            assert_eq!(OfficeEngineId::parse(Some(id.slug())), id);
        }
        assert_eq!(OfficeEngineId::parse(None), OfficeEngineId::Auto);
        assert_eq!(OfficeEngineId::parse(Some("чепуха")), OfficeEngineId::Auto);
    }

    #[test]
    fn opendocument_prefers_libreoffice() {
        assert_eq!(preference_order("odt")[0], OfficeEngineId::LibreOffice);
        assert_eq!(preference_order("docx")[0], OfficeEngineId::MsOffice);
    }

    #[test]
    fn automation_routes_by_extension() {
        assert_eq!(automation_kind("docx"), Some("word"));
        assert_eq!(automation_kind("xlsx"), Some("excel"));
        assert_eq!(automation_kind("pptx"), Some("powerpoint"));
        assert_eq!(automation_kind("pdf"), None);
    }

    #[test]
    fn libreoffice_filter_follows_the_module() {
        // Фильтр выбирается по модулю, а не «по умолчанию»: документ из
        // чужого модуля под фильтром по умолчанию уезжает в PDF с развалившейся
        // вёрсткой.
        assert_eq!(
            libreoffice_filter("docx"),
            Some("writer_pdf_Export"),
            "текст — фильтр модуля текста"
        );
        assert_eq!(
            libreoffice_filter("odt"),
            Some("writer_pdf_Export"),
            "OpenDocument текста — тоже модуль текста"
        );
        assert_eq!(
            libreoffice_filter("xlsx"),
            Some("calc_pdf_Export"),
            "таблица — фильтр модуля таблиц"
        );
        assert_eq!(
            libreoffice_filter("ods"),
            Some("calc_pdf_Export"),
            "OpenDocument таблиц — тоже модуль таблиц"
        );
        assert_eq!(
            libreoffice_filter("pptx"),
            Some("impress_pdf_Export"),
            "слайды — фильтр модуля презентаций"
        );
        assert_eq!(
            libreoffice_filter("pdf"),
            None,
            "у PDF нет фильтра экспорта: его не нужно и конвертировать"
        );
    }

    #[test]
    fn export_options_keep_the_pictures() {
        // Параметры качества — это ровно то, что отличает «как в оригинале» от
        // «картинки ужаты до 300 dpi и семидесяти пяти процентов». Проверяем
        // их текстом: движка на машине может не быть, а строка должна быть
        // ровно такой.
        assert!(PDF_EXPORT_OPTIONS.contains("ReduceImageResolution"));
        assert!(PDF_EXPORT_OPTIONS.contains("false"));
        assert!(PDF_EXPORT_OPTIONS.contains("Quality"));
        assert!(PDF_EXPORT_OPTIONS.contains("95"));
    }

    #[test]
    fn engine_probe_never_panics() {
        // На машине сборки может не быть ни одного пакета — опрос обязан это
        // пережить и всё равно перечислить все пять со статусами.
        let list = engines();
        assert_eq!(list.len(), 5);
        for engine in &list {
            assert!(!engine.name.is_empty());
        }
    }

    #[test]
    fn myoffice_is_never_chosen() {
        // Даже если МойОфис установлен, отдавать ему задание нельзя.
        let error = choose(OfficeEngineId::MyOffice, "docx").unwrap_err();
        assert!(error.to_string().contains("МойОфис"));
    }

    #[test]
    fn xml_escapes_special_characters() {
        assert_eq!(escape_xml(r#"a&b<c>"d""#), "a&amp;b&lt;c&gt;&quot;d&quot;");
    }

    #[test]
    fn automation_script_is_written_with_bom() {
        // Регрессия. Без BOM Windows PowerShell 5.1 читает файл в cp1251, и
        // кириллица разваливается на байты, часть которых — типографские
        // кавычки. Для интерпретатора это настоящие ограничители строк:
        // `throw 'Редактор…'` обрывался на первой же «т», и вместо конвертации
        // пользователь получал `UnexpectedToken`.
        let dir = std::env::temp_dir().join(format!("marinpdf-bom-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("convert.ps1");
        write_script(&path, AUTOMATION.trim_start()).unwrap();

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF], "метка порядка байтов обязательна");
        assert_eq!(&bytes[3..], AUTOMATION.trim_start().as_bytes());

        // И убеждаемся, что сам скрипт действительно содержит кириллицу —
        // иначе тест защищал бы пустоту.
        assert!(AUTOMATION.chars().any(|c| ('А'..='я').contains(&c)));

        std::fs::remove_dir_all(&dir).ok();
    }
}
