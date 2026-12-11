//! Пункты контекстного меню в **классическом** меню Проводника.
//!
//! ## Где живут пункты
//!
//! Всё пишется в `HKCU` — права администратора не нужны, а снимается всё
//! одним движением: удаляем ветку. Глагол заводится в ветке самого типа
//! файла: `HKCU\Software\Classes\.docx\shell\marinPDF_ConvertToPDF`. Именно её
//! проводник читает, собирая меню для файла, и она работает одинаково для
//! всех типов — своими или отданными другой программе.
//!
//! ## Почему только одно место
//!
//! Раньше глагол писался в два места: ещё и в
//! `HKCU\Software\Classes\SystemFileAssociations\.docx\shell\…` — на случай,
//! если ассоциация типа отдана другой программе.
//!
//! Так пункт **показывался дважды**: проводник собирает меню и из ветки типа,
//! и из ветки ассоциаций, и обе записи о нём знали. Человек видел два
//! одинаковых пункта («Объединить поддерживаемые файлы» — дважды), и это
//! выглядело как сбой.
//!
//! Теперь пишем только в ветку типа, а старую ветку снимаем: она осталась
//! бы от прежних версий и дублировала бы пункт до следующего переключателя
//! в настройках.
//!
//! ## Два пункта, а не один
//!
//! * «Конвертировать в PDF (marinPDF)» — каждый выделенный файл превращается
//!   в PDF рядом с собой. Команда получает один файл: `%1`.
//! * «Объединить поддерживаемые файлы» — всё выделение сливается в один PDF.
//!   Чтобы программа получила сразу все файлы, глагол объявлен с
//!   `MultiSelectModel=Player`, а команда берёт список: `%L`.
//!
//! ## Включено по умолчанию
//!
//! Пункты ставятся сами при обычном запуске программы: человеку не нужно идти
//! в настройки, чтобы они появились. Но выбор человека уважается — выключил
//! переключатель, и запись об этом остаётся в реестре, а умолчание его
//! больше не трогает. Пока выбора нет, расхождение с реестром лечится само:
//! программу перенесли в другую папку или вышло обновление с новыми
//! форматами — пункты перепишутся.
//!
//! ## Почему через PowerShell
//!
//! Внутри обоих есть кавычки, а `reg.exe` на такой строке спотыкается: он
//! срезает внешние кавычки и теряет часть значения. .NET-реестр внутри
//! PowerShell кавычки не трогает, поэтому пишем через него.
//!
//! И читать через `reg.exe` тоже нельзя: его вывод уходит в OEM-кодировку
//! (cp866 на русской Windows), и кириллическая подпись приходит ломкими
//! байтами — сравнение молча ложилось бы. Поэтому и чтение идёт через
//! PowerShell, а значения приходят в base64: ASCII доезжает целиком, и
//! кодировка вывода не важна.

use std::path::Path;

use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::ops::merge_to_pdf;
use crate::ops::shell_job;
use crate::util;

// ---------------------------------------------------------------------------
// Пункты меню
// ---------------------------------------------------------------------------

/// Что пункт меню делает с выделенными файлами.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Каждый выделенный файл превращается в PDF рядом с собой.
    ConvertEach,
    /// Всё выделение сливается в один PDF.
    Merge,
}

/// Пункт меню, который мы заводим в проводнике.
#[derive(Debug, Clone, Copy)]
pub struct Verb {
    /// Имя ветки глагола в реестре.
    pub id: &'static str,
    /// Подпись пункта.
    pub label: &'static str,
    /// Расширения, для которых показываем пункт.
    pub extensions: &'static [&'static str],
    /// Что пункт делает с файлами.
    pub action: Action,
    /// Отдать программе всё выделение сразу (`MultiSelectModel=Player`).
    ///
    /// Без этого Windows зовёт команду по разу на каждый выделенный файл —
    /// а объединять нужно всё выделение разом.
    pub whole_selection: bool,
}

/// Форматы Microsoft Office, для которых показывается «Конвертировать в PDF».
///
/// Список охватывает все три семейства — Word, Excel и PowerPoint, — потому
/// что конвертирует их один и тот же движок ([`crate::ops::office`]) и человек
/// ждёт от пункта меню одного: «сделай PDF». Шаблоны (`.dot`, `.xlt`,
/// `.pot`) тоже включены: редакторы их открывают так же, как обычные
/// документы.
///
/// Форматов OpenDocument и простого текста здесь нет: их открывает в первую
/// очередь LibreOffice, и в меню они уже есть у пункта «Объединить».
pub const OFFICE_EXTENSIONS: &[&str] = &[
    // Word
    "doc", "docx", "docm", "dot", "dotx", "dotm", "rtf",
    // Excel
    "xls", "xlsx", "xlsm", "xlsb", "xlt", "xltx",
    // PowerPoint
    "ppt", "pptx", "pptm", "pps", "ppsx", "pot", "potx",
];

/// Все пункты меню.
pub const VERBS: &[Verb] = &[
    Verb {
        id: "marinPDF_ConvertToPDF",
        label: "Конвертировать в PDF (marinPDF)",
        extensions: OFFICE_EXTENSIONS,
        action: Action::ConvertEach,
        whole_selection: false,
    },
    Verb {
        id: "marinPDF_MergeToPDF",
        label: "Объединить поддерживаемые файлы",
        extensions: merge_to_pdf::MENU_EXTENSIONS,
        action: Action::Merge,
        whole_selection: true,
    },
];

/// Имя глагола в реестре.
pub const VERB: &str = "marinPDF_ConvertToPDF";

/// Подпись пункта меню.
pub const LABEL: &str = "Конвертировать в PDF (marinPDF)";

/// Корень веток, где живут ассоциации типов файлов.
const CLASSES: &str = r"Software\Classes";

/// Ключ глагола в ветке ассоциаций типов.
///
/// Туда мы больше не пишем: проводник собирает меню и из этой ветки, и из
/// ветки типа, — и пункт показывался дважды. Ветка нужна только чтобы
/// снять то, что осталось от прежних версий.
pub fn legacy_system_key(verb: &Verb, extension: &str) -> String {
    format!(r"{CLASSES}\SystemFileAssociations\.{extension}\shell\{}", verb.id)
}

/// Ключ глагола в ветке самого типа файла.
pub fn type_key(verb: &Verb, extension: &str) -> String {
    format!(r"{CLASSES}\.{extension}\shell\{}", verb.id)
}

/// Все ключи глагола для расширения: одно место — ветка типа.
pub fn keys_for(verb: &Verb, extension: &str) -> Vec<String> {
    vec![type_key(verb, extension)]
}

/// Старые ключи глагола: их снимаем, чтобы пункт не двоился.
pub fn legacy_keys_for(verb: &Verb, extension: &str) -> Vec<String> {
    vec![legacy_system_key(verb, extension)]
}

/// Все ключи всех глаголов по всем расширениям.
fn all_keys() -> Vec<String> {
    VERBS
        .iter()
        .flat_map(|verb| {
            verb.extensions
                .iter()
                .flat_map(|extension| keys_for(verb, extension))
        })
        .collect()
}

/// Все старые ключи: их надо снять, а читать — чтобы узнать, не осталось ли
/// их от прежней версии.
fn all_legacy_keys() -> Vec<String> {
    VERBS
        .iter()
        .flat_map(|verb| {
            verb.extensions
                .iter()
                .flat_map(|extension| legacy_keys_for(verb, extension))
        })
        .collect()
}

/// Команда запуска: `"<путь к программе>" --convert-to-pdf "%1"`.
///
/// `%1` Проводник подставляет сам — это выбранный файл. Кавычки обязательны:
/// путь к документу почти всегда содержит пробелы.
///
/// Для объединения нужны все выделенные файлы сразу — это `%L` (список путей),
/// и глагол объявлен с `MultiSelectModel=Player`: иначе Windows зовёт команду
/// по разу на файл.
///
/// Про `%L` стоит знать: Microsoft документирует для глаголов только `%1`, а
/// подстановку списка в `%L` описывает сообщество (её используют приложения,
/// которым нужно получить всё выделение разом). Поэтому разбор на стороне
/// программы терпим к обеим формам — и к отдельным аргументам, и к одному
/// списку в кавычках, — а заглушку, дошедшую неподставленной, отбрасывает.
pub fn command_line(verb: &Verb, exe: &Path) -> String {
    match verb.action {
        Action::ConvertEach => {
            format!("\"{}\" --convert-to-pdf \"%1\"", util::path_str(exe))
        }
        Action::Merge => format!("\"{}\" --merge-to-pdf \"%L\"", util::path_str(exe)),
    }
}

/// Значение `Icon`: `"<путь к программе>",0`.
pub fn icon_value(exe: &Path) -> String {
    format!("\"{}\",0", util::path_str(exe))
}

// ---------------------------------------------------------------------------
// Состояние
// ---------------------------------------------------------------------------

/// Что записано в реестре для одной ветки глагола.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerbValues {
    /// Подпись пункта — значение по умолчанию ветки глагола.
    pub label: Option<String>,
    /// Значок пункта.
    pub icon: Option<String>,
    /// Команда запуска.
    pub command: Option<String>,
    /// Модель выделения: `Player` — программа получает всё выделение сразу.
    pub multi: Option<String>,
}

impl VerbValues {
    /// Пуста ли ветка: ничего не записано — значит, её нет.
    pub fn is_empty(&self) -> bool {
        self.label.is_none()
            && self.icon.is_none()
            && self.command.is_none()
            && self.multi.is_none()
    }
}

/// Зарегистрированы ли пункты меню — и указывают ли они на текущую программу.
///
/// Совпадение пути проверяется не зря: программу перенесли в другую папку —
/// глагол остался, но зовёт несуществующий файл. Человек должен увидеть
/// выключатель и включить его снова, и тогда путь обновится.
/// Зарегистрированы ли пункты меню — и указывают ли они на текущую программу.
///
/// Совпадение пути проверяется не зря: программу перенесли в другую папку —
/// глагол остался, но зовёт несуществующий файл. Человек должен увидеть
/// переключатель и включить его снова, и тогда путь обновится.
///
/// И старые ветки проверяются: если они остались от прежней версии, пункт
/// показывается в меню дважды, и это тоже не «зарегистрировано как надо».
pub fn status(exe: &Path) -> AppResult<bool> {
    let state = read_state()?;
    let expected = expected_values(exe);
    if state.current.len() != expected.len() {
        return Ok(false);
    }
    let matched = state
        .current
        .iter()
        .zip(expected.iter())
        .all(|(value, expected)| {
            value.label.as_deref() == Some(expected.label.as_str())
                && value.icon.as_deref() == Some(expected.icon.as_str())
                && value.command.as_deref() == Some(expected.run.as_str())
                && value.multi.as_deref().unwrap_or("") == expected.multi
        });
    if !matched {
        return Ok(false);
    }
    Ok(state.legacy.iter().all(|value| value.is_empty()))
}

// ---------------------------------------------------------------------------
// Запись и снятие
// ---------------------------------------------------------------------------

/// Заводит пункты меню для всех расширений.
///
/// Заодно снимаются старые ветки — от прежней версии, где глагол писался
/// ещё и в ветку ассоциаций типов. Пока они есть, пункт в меню двоится.
pub fn install(exe: &Path) -> AppResult<()> {
    run_script("on", &verbs_spec(Some(exe)), &all_legacy_keys())?;
    // Запись могла не пристать: ветку перехватил другой процесс, значения
    // переписал сторонний установщик. Проверяем и говорим честно.
    if !status(exe)? {
        return Err(AppError::msg(
            "Пункт меню записан, но Windows его не видит. Проверьте, что программа \
             запускается из этого пути, и попробуйте включить переключатель ещё раз.",
        ));
    }
    Ok(())
}

/// Снимает пункты меню: ветки удаляются целиком — и нынешние, и старые.
pub fn uninstall() -> AppResult<()> {
    run_script("off", &verbs_spec(None), &all_legacy_keys())
}

// ---------------------------------------------------------------------------
// Умолчание: пункты включены, пока человек их не выключил
// ---------------------------------------------------------------------------

/// Ветка реестра, где лежит выбор человека.
const PREFS_KEY: &str = r"Software\marinPDF\ExplorerMenu";

/// Имя значения: `1` — пункты включены, `0` — выключены.
const ENABLED_VALUE: &str = "Enabled";

/// Что делать при обычном запуске программы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Startup {
    /// Ничего не делать: пункты на месте, или человек их выключил.
    Leave,
    /// Поставить пункты.
    Install,
}

/// Решение при запуске — чистая функция, чтобы её можно было проверить тестом
/// без реестра.
///
/// `chosen` — что человек выбрал переключателем (`None` — не трогал),
/// `registered` — совпадают ли пункты с тем, что должно быть записано.
fn startup_step(chosen: Option<bool>, registered: bool) -> Startup {
    match (chosen, registered) {
        (Some(false), _) => Startup::Leave,
        (_, true) => Startup::Leave,
        (_, false) => Startup::Install,
    }
}

/// Выбор человека: включены ли пункты меню.
///
/// `None` — человек переключателем не пользовался, и решать нам.
fn chosen() -> Option<bool> {
    #[cfg(windows)]
    {
        shell_job::read_dword(PREFS_KEY, ENABLED_VALUE).map(|value| value != 0)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Запомнить выбор человека: его делает переключатель в настройках.
pub fn remember(value: bool) -> AppResult<()> {
    #[cfg(windows)]
    {
        shell_job::write_dword(PREFS_KEY, ENABLED_VALUE, u32::from(value))
    }
    #[cfg(not(windows))]
    {
        let _ = value;
        Ok(())
    }
}

/// Ставит пункты меню, если человек их не выключал, а в реестре их нет или
/// они устарели.
///
/// Вызывается в фоне при обычном запуске: работа запускает PowerShell, а окно
/// должно появиться сразу. Умолчание не запоминается как выбор — поэтому
/// переезд папки и новые форматы лечатся сами, а выключенные пункты
/// остаются выключенными.
pub fn ensure_default(exe: &Path) -> AppResult<()> {
    let chosen = chosen();
    // Выключил человек — реестр даже не читаем: запуск PowerShell на каждом
    // старте ни к чему.
    if chosen == Some(false) {
        return Ok(());
    }
    match startup_step(chosen, status(exe)?) {
        Startup::Leave => Ok(()),
        Startup::Install => install(exe),
    }
}

/// Глагол в том виде, в каком его видит скрипт.
#[derive(Debug, Clone, Serialize)]
struct VerbSpec {
    /// Ветки реестра, где живёт глагол.
    keys: Vec<String>,
    /// Подпись пункта.
    label: String,
    /// Значок пункта.
    icon: String,
    /// Команда запуска.
    run: String,
    /// Модель выделения: `Player` — программа получает всё выделение сразу.
    #[serde(skip_serializing_if = "Option::is_none")]
    multi: Option<String>,
}

/// Описание всех глаголов для скрипта.
///
/// `exe` нужен только для записи: при снятии ветки просто удаляются, и путь к
/// программе в реестре не участвует.
fn verbs_spec(exe: Option<&Path>) -> Vec<VerbSpec> {
    VERBS
        .iter()
        .map(|verb| VerbSpec {
            keys: verb
                .extensions
                .iter()
                .flat_map(|extension| keys_for(verb, extension))
                .collect(),
            label: verb.label.to_string(),
            icon: exe.map(icon_value).unwrap_or_default(),
            run: exe
                .map(|exe| command_line(verb, exe))
                .unwrap_or_default(),
            multi: verb
                .whole_selection
                .then(|| "Player".to_string()),
        })
        .collect()
}

/// Что должно быть записано в каждой ветке: подпись, значок, команда и модель
/// выделения.
struct Expected {
    label: String,
    icon: String,
    run: String,
    multi: String,
}

/// Ожидаемые значения для всех веток — в том же порядке, что и ключи.
fn expected_values(exe: &Path) -> Vec<Expected> {
    VERBS
        .iter()
        .flat_map(|verb| {
            let count = verb.extensions.len();
            (0..count).map(move |_| Expected {
                label: verb.label.to_string(),
                icon: icon_value(exe),
                run: command_line(verb, exe),
                multi: if verb.whole_selection {
                    "Player".to_string()
                } else {
                    String::new()
                },
            })
        })
        .collect()
}

/// Скрипт регистрации, снятия и чтения глаголов.
///
/// Всё приходит одной строкой в base64 — и список глаголов, и значения:
/// в подписи и команде есть кавычки, а PowerShell разбирает командную строку
/// своими правилами и режет такой аргумент на части. В base64 нет ни
/// пробелов, ни кавычек, ни знаков, которые PowerShell принял бы за что-то
/// ещё. Кириллица не страдает: base64 от UTF-8.
const SCRIPT: &str = r#"
param(
    [Parameter(Mandatory=$true)][string]$VerbsB64,
    [Parameter(Mandatory=$true)][ValidateSet('on','off','read')][string]$Mode,
    [string]$LegacyB64 = ''
)

$ErrorActionPreference = 'Stop'

function Decode([string]$value) {
    return [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($value))
}

function Encode([string]$value) {
    return [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($value))
}

$verbs = (Decode $VerbsB64) | ConvertFrom-Json

# Старые ветки — те, куда глагол писался прежней версией. Их снимаем: пока
# они есть, пункт в меню показывается дважды.
$legacy = @()
if ($LegacyB64) { $legacy = (Decode $LegacyB64) | ConvertFrom-Json }

function Read-Key([string]$path) {
    $label = ''
    $icon = ''
    $run = ''
    $multi = ''
    try {
        $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($path)
        if ($null -ne $key) {
            $label = [string]$key.GetValue('')
            $icon = [string]$key.GetValue('Icon')
            $multi = [string]$key.GetValue('MultiSelectModel')
            $key.Close()
        }
        $command = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey($path + '\command')
        if ($null -ne $command) {
            $run = [string]$command.GetValue('')
            $command.Close()
        }
    } catch {}
    return @($label, $icon, $run, $multi)
}

if ($Mode -eq 'read') {
    # Читаем всё, что нужно, и отдаём блоками: четыре строки на ветку —
    # подпись, значок, команда, модель выделения. Блок кодируется целиком,
    # чтобы не разбирать вывод PowerShell построчно: кодировка вывода тут ни
    # при чём. Блоков два: нынешние ветки и старые (в них не должно быть
    # ничего).
    $parts = New-Object System.Collections.Generic.List[string]
    foreach ($verb in $verbs) {
        foreach ($path in $verb.keys) {
            $values = Read-Key $path
            $parts.Add((Encode $values[0]))
            $parts.Add((Encode $values[1]))
            $parts.Add((Encode $values[2]))
            $parts.Add((Encode $values[3]))
        }
    }
    Write-Output (Encode ($parts -join "`n"))

    $old = New-Object System.Collections.Generic.List[string]
    foreach ($path in $legacy) {
        $values = Read-Key $path
        $old.Add((Encode $values[0]))
        $old.Add((Encode $values[1]))
        $old.Add((Encode $values[2]))
        $old.Add((Encode $values[3]))
    }
    Write-Output (Encode ($old -join "`n"))
    exit 0
}

if ($Mode -eq 'off') {
    foreach ($verb in $verbs) {
        foreach ($path in $verb.keys) {
            # Второй параметр — «не ругаться, если ветки нет»: снимать то, чего
            # нет, — обычное дело, а не ошибка.
            try {
                [void][Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($path, $false)
            } catch {}
        }
    }
    foreach ($path in $legacy) {
        try {
            [void][Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($path, $false)
        } catch {}
    }
    exit 0
}

# Старые ветки снимаем до записи новых: иначе пункт какое-то время двоится.
foreach ($path in $legacy) {
    try {
        [void][Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree($path, $false)
    } catch {}
}

foreach ($verb in $verbs) {
    foreach ($path in $verb.keys) {
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($path)
        if ($null -eq $key) { throw ("Не удалось создать ветку " + $path) }
        # Пустое имя значения — это значение по умолчанию, то есть подпись пункта.
        $key.SetValue('', $verb.label)
        $key.SetValue('Icon', $verb.icon)
        # `MultiSelectModel=Player` — программа получает всё выделение сразу,
        # а не по одному файлу.
        if ($verb.multi) { $key.SetValue('MultiSelectModel', $verb.multi) }
        $key.Close()

        $command = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($path + '\command')
        if ($null -eq $command) { throw ("Не удалось создать ветку " + $path + '\command') }
        $command.SetValue('', $verb.run)
        $command.Close()
    }
}

exit 0
"#;

/// Значение в base64: только буквы, цифры и `+`, `/`, `=` — ни одного символа,
/// который PowerShell принял бы за что-то ещё.
fn b64(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

/// Обратное преобразование: пустая строка — «значения нет».
fn b64_field(text: &str) -> AppResult<Option<String>> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(text.trim())
        .map_err(|error| AppError::msg(format!("Не удалось прочитать данные из реестра: {error}")))?;
    if bytes.is_empty() {
        return Ok(None);
    }
    Ok(Some(String::from_utf8(bytes).map_err(|error| {
        AppError::msg(format!("Данные из реестра оказались не текстом: {error}"))
    })?))
}

/// Состояние веток глаголов в реестре: нынешние и старые.
struct RegistryState {
    /// Значения в ветках, куда мы пишем.
    current: Vec<VerbValues>,
    /// Значения в старых ветках: там должно быть пусто.
    legacy: Vec<VerbValues>,
}

/// Читает ветки глаголов из реестра — нынешние и старые одним заходом.
fn read_state() -> AppResult<RegistryState> {
    let output = run_read()?;
    let mut lines = output.lines();
    let current = decode_values(lines.next().unwrap_or_default())?;
    let legacy = decode_values(lines.next().unwrap_or_default())?;
    Ok(RegistryState { current, legacy })
}

/// Разбирает блок значений: четыре строки на ветку — подпись, значок, команда,
/// модель выделения.
fn decode_values(blob: &str) -> AppResult<Vec<VerbValues>> {
    if blob.trim().is_empty() {
        return Ok(Vec::new());
    }
    use base64::Engine;
    let text = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(blob.trim())
            .map_err(|error| {
                AppError::msg(format!("Не удалось прочитать данные из реестра: {error}"))
            })?,
    )
    .map_err(|error| AppError::msg(format!("Данные из реестра оказались не текстом: {error}")))?;

    let parts: Vec<&str> = text.split('\n').collect();
    if parts.len() % 4 != 0 {
        return Err(AppError::msg("Реестр вернул неожиданные данные"));
    }
    let mut values = Vec::with_capacity(parts.len() / 4);
    for chunk in parts.chunks(4) {
        values.push(VerbValues {
            label: b64_field(chunk[0])?,
            icon: b64_field(chunk[1])?,
            command: b64_field(chunk[2])?,
            multi: b64_field(chunk[3])?,
        });
    }
    Ok(values)
}

/// Запускает скрипт в режиме чтения и возвращает его вывод.
fn run_read() -> AppResult<String> {
    let work = util::scratch_dir("explorer")?;
    let script = work.join("menu.ps1");
    write_script(&script, SCRIPT.trim_start())?;

    let mut command = util::quiet_command("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &util::path_str(&script),
        "-VerbsB64",
        &b64(&read_spec(&all_keys())),
        "-LegacyB64",
        &b64(&legacy_spec()),
        "-Mode",
        "read",
    ]);

    let result = command.output();
    let _ = std::fs::remove_dir_all(&work);

    let output = result.map_err(|error| {
        AppError::msg(format!(
            "Не удалось запустить PowerShell для чтения реестра: {error}"
        ))
    })?;
    if !output.status.success() {
        let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if detail.is_empty() {
            detail = String::from_utf8_lossy(&output.stdout).trim().to_string();
        }
        return Err(AppError::msg(format!(
            "Не удалось прочитать реестр{}{}",
            if detail.is_empty() { "" } else { ": " },
            detail
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Описание глаголов для чтения: скрипту нужны только ветки.
fn read_spec(keys: &[String]) -> String {
    let spec = vec![VerbSpec {
        keys: keys.to_vec(),
        label: String::new(),
        icon: String::new(),
        run: String::new(),
        multi: None,
    }];
    serde_json::to_string(&spec).unwrap_or_else(|_| "[]".to_string())
}

/// Старые ветки — простым списком путей.
fn legacy_spec() -> String {
    legacy_json(&all_legacy_keys())
}

/// Старые ветки списком путей — в том виде, в каком их ждёт скрипт.
fn legacy_json(keys: &[String]) -> String {
    serde_json::to_string(keys).unwrap_or_else(|_| "[]".to_string())
}

/// Запускает скрипт регистрации.
fn run_script(mode: &str, verbs: &[VerbSpec], legacy: &[String]) -> AppResult<()> {
    if verbs.is_empty() {
        return Err(AppError::msg("Нет расширений для регистрации пункта меню"));
    }
    let work = util::scratch_dir("explorer")?;
    let script = work.join("menu.ps1");
    write_script(&script, SCRIPT.trim_start())?;

    let json = serde_json::to_string(verbs)
        .map_err(|error| AppError::msg(format!("Не удалось подготовить данные меню: {error}")))?;

    let mut command = util::quiet_command("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &util::path_str(&script),
        "-VerbsB64",
        &b64(&json),
        "-LegacyB64",
        &b64(&legacy_json(legacy)),
        "-Mode",
        mode,
    ]);

    let result = command.output();
    let _ = std::fs::remove_dir_all(&work);

    let output = result.map_err(|error| {
        AppError::msg(format!(
            "Не удалось запустить PowerShell для записи в реестр: {error}"
        ))
    })?;
    if !output.status.success() {
        let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if detail.is_empty() {
            detail = String::from_utf8_lossy(&output.stdout).trim().to_string();
        }
        return Err(AppError::msg(format!(
            "Реестр не изменён{}{}",
            if detail.is_empty() { "" } else { ": " },
            detail
        )));
    }
    Ok(())
}

/// Записывает скрипт PowerShell **с меткой порядка байтов**.
///
/// Windows PowerShell 5.1 читает `.ps1` без BOM в системной кодировке, а на
/// русской Windows это cp1251: кириллица разваливается на байты, часть из
/// которых попадает в диапазон типографских кавычек — а для интерпретатора
/// это полноценные ограничители строк.
fn write_script(path: &Path, body: &str) -> AppResult<()> {
    let mut bytes = Vec::with_capacity(body.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(body.as_bytes());
    std::fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verb(id: &str) -> &'static Verb {
        VERBS.iter().find(|verb| verb.id == id).expect("глагол есть")
    }

    /// Расширения, объявленные в манифесте пакета для указанного глагола.
    ///
    /// Манифест — данные, которые читает оболочка: расширение, которого в
    /// нём нет, в новом меню Windows 11 просто не появится. Поэтому список
    /// расширений проверяется против манифеста, а не наоборот.
    fn manifest_extensions(verb: &str) -> Vec<String> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("windows")
            .join("shellext")
            .join("AppxManifest.xml");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("не прочитан манифест пакета: {error}"));

        let mut out = Vec::new();
        let mut rest = text.as_str();
        while let Some(start) = rest.find("<desktop5:ItemType") {
            let after = &rest[start..];
            let Some(end) = after.find("</desktop5:ItemType>") else {
                break;
            };
            let block = &after[..end];
            if block.contains(&format!("Id=\"{verb}\"")) {
                if let Some(at) = block.find("Type=\".") {
                    let tail = &block[at + "Type=\".".len()..];
                    if let Some(quote) = tail.find('"') {
                        out.push(tail[..quote].to_string());
                    }
                }
            }
            rest = &after[end + "</desktop5:ItemType>".len()..];
        }
        out
    }

    #[test]
    fn the_manifest_knows_every_office_format() {
        // Новое меню Windows 11 берёт список расширений из манифеста
        // пакета. Формат, которого в манифесте нет, в меню не появится —
        // и человек не увидит пункта, который в ядре есть.
        let declared = manifest_extensions("marinPDFConvertToPDF");
        for extension in OFFICE_EXTENSIONS {
            assert!(
                declared.iter().any(|item| item == extension),
                "формат .{extension} не объявлен в манифесте пакета"
            );
        }
    }

    #[test]
    fn the_manifest_knows_every_mergeable_format() {
        let declared = manifest_extensions("marinPDFMergeToPDF");
        for extension in merge_to_pdf::MENU_EXTENSIONS {
            assert!(
                declared.iter().any(|item| item == extension),
                "формат .{extension} не объявлен в манифесте пакета"
            );
        }
    }

    #[test]
    fn the_office_list_covers_all_three_families() {
        // Word, Excel и PowerPoint — по несколько форматов каждого.
        for family in [
            &["doc", "docx", "rtf"][..],
            &["xls", "xlsx"][..],
            &["ppt", "pptx"][..],
        ] {
            for extension in family {
                assert!(
                    OFFICE_EXTENSIONS.contains(extension),
                    "{extension} должен быть в списке"
                );
            }
        }
    }

    #[test]
    fn the_verb_lives_in_the_type_branch_only() {
        // Глагол пишется в ветку типа файла — и только в неё. Ветка ассоциаций
        // типов, куда он писался прежней версией, в меню давала вторую копию
        // пункта: проводник собирает меню и оттуда, и оттуда.
        let convert = verb("marinPDF_ConvertToPDF");
        assert_eq!(
            type_key(convert, "docx"),
            r"Software\Classes\.docx\shell\marinPDF_ConvertToPDF"
        );
        assert_eq!(
            keys_for(convert, "docx"),
            vec![r"Software\Classes\.docx\shell\marinPDF_ConvertToPDF".to_string()]
        );
    }

    #[test]
    fn the_old_branch_is_only_cleaned_up() {
        // Старая ветка нужна ровно для снятия: её значения читаются, чтобы
        // узнать, не осталось ли её от прежней версии.
        let convert = verb("marinPDF_ConvertToPDF");
        assert_eq!(
            legacy_system_key(convert, "docx"),
            r"Software\Classes\SystemFileAssociations\.docx\shell\marinPDF_ConvertToPDF"
        );
        assert_eq!(legacy_keys_for(convert, "docx").len(), 1);
        assert_eq!(all_legacy_keys().len(), all_keys().len());
    }

    #[test]
    fn the_merge_verb_lives_in_its_own_branch() {
        let merge = verb("marinPDF_MergeToPDF");
        assert_eq!(
            type_key(merge, "pdf"),
            r"Software\Classes\.pdf\shell\marinPDF_MergeToPDF"
        );
        assert_eq!(
            legacy_system_key(merge, "pdf"),
            r"Software\Classes\SystemFileAssociations\.pdf\shell\marinPDF_MergeToPDF"
        );
    }

    #[test]
    fn command_line_quotes_path_and_file() {
        let exe = Path::new(r"C:\Program Files\marinPDF\marinpdf.exe");
        assert_eq!(
            command_line(verb("marinPDF_ConvertToPDF"), exe),
            r#""C:\Program Files\marinPDF\marinpdf.exe" --convert-to-pdf "%1""#
        );
    }

    #[test]
    fn the_merge_command_takes_the_whole_selection() {
        // `%L` — список выделенных путей, а `%1` — один файл. С моделью
        // `Player` Windows отдаёт всё выделение разом.
        let exe = Path::new(r"C:\Program Files\marinPDF\marinpdf.exe");
        let line = command_line(verb("marinPDF_MergeToPDF"), exe);
        assert!(line.ends_with(r#" --merge-to-pdf "%L""#), "{line}");
        assert!(verb("marinPDF_MergeToPDF").whole_selection);
    }

    #[test]
    fn icon_keeps_quotes_around_path() {
        let exe = Path::new(r"C:\Program Files\marinPDF\marinpdf.exe");
        assert_eq!(icon_value(exe), r#""C:\Program Files\marinPDF\marinpdf.exe",0"#);
    }

    #[test]
    fn command_line_keeps_cyrillic_and_spaces() {
        let exe = Path::new(r"C:\Мои документы\marin PDF\marinpdf.exe");
        let line = command_line(verb("marinPDF_ConvertToPDF"), exe);
        assert!(line.contains("Мои документы"));
        assert!(line.ends_with(r#" --convert-to-pdf "%1""#));
    }

    #[test]
    fn base64_survives_the_round_trip() {
        // Через base64 проходят и кавычки, и кириллица — ровно то, что не
        // пережило бы командную строку PowerShell.
        let value = format!("{} {}", LABEL, icon_value(Path::new(r"C:\Программы\marinpdf.exe")));
        let encoded = b64(&value);
        assert!(encoded
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)));
        assert_eq!(b64_field(&encoded).unwrap().as_deref(), Some(value.as_str()));
    }

    #[test]
    fn the_script_takes_the_verbs_as_one_blob() {
        // Список глаголов едет в base64: в подписи и команде есть кавычки,
        // а PowerShell режет такой аргумент на части.
        let spec = verbs_spec(Some(Path::new(r"C:\Program Files\marinPDF\marinpdf.exe")));
        let json = serde_json::to_string(&spec).expect("json собран");
        let encoded = b64(&json);
        assert!(encoded
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)));
        assert!(json.contains("marinPDF_MergeToPDF"));
        assert!(json.contains("MultiSelectModel") || json.contains("Player"));
    }

    #[test]
    fn expected_values_match_the_keys() {
        let exe = Path::new(r"C:\Program Files\marinPDF\marinpdf.exe");
        assert_eq!(expected_values(exe).len(), all_keys().len());
    }

    #[test]
    fn the_menu_is_on_by_default_but_respects_the_person() {
        // Человек переключателем не пользовался: пункты должны появиться сами.
        assert_eq!(startup_step(None, false), Startup::Install);
        assert_eq!(startup_step(None, true), Startup::Leave);
        // Включил — расхождение с реестром лечим, совпадение не трогаем.
        assert_eq!(startup_step(Some(true), false), Startup::Install);
        assert_eq!(startup_step(Some(true), true), Startup::Leave);
        // Выключил — не трогаем вовсе: умолчание не должно включать обратно.
        assert_eq!(startup_step(Some(false), false), Startup::Leave);
        assert_eq!(startup_step(Some(false), true), Startup::Leave);
    }

    /// Путь к установленной программе — из той ветки, куда её кладёт
    /// установщик.
    ///
    /// Путь в тесте не зашит: на другой машине он другой, и проверка молча
    /// ставила бы пункты меню на несуществующую программу.
    fn installed_program() -> Option<std::path::PathBuf> {
        #[cfg(windows)]
        {
            use std::ffi::c_void;

            use windows::core::{HSTRING, PCWSTR};
            use windows::Win32::Foundation::ERROR_SUCCESS;
            use windows::Win32::System::Registry::{
                RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ,
            };

            let key = HSTRING::from("Software\\marinPDF");
            let name = HSTRING::from("ProgramPath");
            // Размер спрашивается отдельным вызовом: с пустым указателем на
            // данные `RegGetValueW` отдаёт именно размер значения.
            let mut length: u32 = 0;
            let status = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(name.as_ptr()),
                    RRF_RT_REG_SZ,
                    None,
                    None,
                    Some(&mut length),
                )
            };
            if status != ERROR_SUCCESS || length == 0 {
                return None;
            }
            let mut buffer = vec![0u16; (length as usize / 2) + 1];
            let mut written = (buffer.len() * 2) as u32;
            let status = unsafe {
                RegGetValueW(
                    HKEY_CURRENT_USER,
                    PCWSTR(key.as_ptr()),
                    PCWSTR(name.as_ptr()),
                    RRF_RT_REG_SZ,
                    None,
                    Some(buffer.as_mut_ptr() as *mut c_void),
                    Some(&mut written),
                )
            };
            if status != ERROR_SUCCESS {
                return None;
            }
            let text = String::from_utf16_lossy(&buffer);
            let text = text.trim_end_matches('\0').trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(std::path::PathBuf::from(text))
            }
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    /// Проверка на живой машине: пункты ставятся, в реестре остаётся одна
    /// ветка на глагол, а старые ветки пусты.
    ///
    /// Меняет состояние системы — поэтому запускается вручную:
    /// `cargo test --lib ops::explorer -- --ignored`.
    #[test]
    #[ignore]
    fn live_registry_layout() {
        let exe = installed_program().expect("программа не установлена: нет ProgramPath");
        install(&exe).expect("пункты поставлены");
        assert!(status(&exe).expect("состояние прочитано"), "пункты на месте");
        let state = read_state().expect("состояние прочитано");
        assert!(
            state.legacy.iter().all(|value| value.is_empty()),
            "старые ветки не убраны — пункт в меню будет двоиться"
        );
        println!("веток: {} старых: {}", state.current.len(), state.legacy.len());
    }
}
