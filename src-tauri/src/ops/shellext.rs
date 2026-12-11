//! Пункт контекстного меню в **новом** меню Проводника (Windows 11).
//!
//! ## Два меню — две разные регистрации
//!
//! Классическое меню («Показать дополнительные параметры», `Shift+F10`) читает
//! глагол из реестра — за это отвечает [`crate::ops::explorer`].
//!
//! Новое меню (правый щелчок без `Shift`) показывает только команды,
//! зарегистрированные через `IExplorerCommand` в пакете MSIX: оболочка грузит
//! COM-класс из пакета. Реестр здесь не помогает — нужен пакет.
//!
//! Поэтому здесь три вещи: поставить пакет, снять его и узнать, стоит ли он.
//!
//! ## Что нужно Windows
//!
//! Пакет подписан своим сертификатом (см. `scripts\build-shellext.ps1`), и
//! Windows признаёт подпись, только если издатель доверен **для всего
//! компьютера**: сертификат должен лежать в «Доверенных людях»
//! (TrustedPeople) на уровне компьютера. А это права администратора —
//! поэтому установка идёт в повышенном процессе, и человек видит окно UAC.
//!
//! Отказ Windows переводится в понятный человеку текст: [`AppError`] с
//! подсказкой, что делать.
//!
//! ## Куда что кладётся
//!
//! DLL расширения лежит **внутри пакета**: COM-сервер пакета должен быть в
//! пакете, а путь к нему в манифесте — относительный, от корня пакета. Если
//! оставить DLL снаружи (пакет «разреженный», `AllowExternalContent`), COM
//! получает относительный путь, не находит файл и отвечает `0x80070003`, а
//! оболочка молча пропускает пункт меню.
//!
//! Программу запускает сам расширитель: путь к ней он берёт из реестра — его
//! пишет установка пакета.
//!
//! ## Кодировка вывода
//!
//! Программа запускает PowerShell без консоли (`CREATE_NO_WINDOW`), и тогда
//! PowerShell 5.1 пишет в OEM-кодировке — cp866 на русской Windows. Кириллица
//! оттуда приезжает ломкими байтами, и читать её как UTF-8 бессмысленно:
//! человек видит «��» вместо текста.
//!
//! Поэтому скрипт переводит свой вывод в UTF-8, а текст ошибки отдаёт в
//! base64: доезжают одни ASCII-байты, и кодировка вывода не важна. Так же
//! сделано в [`crate::ops::explorer`].

use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};
use crate::util;

/// Имя пакета MSIX с расширением оболочки.
pub const PACKAGE: &str = "marinPDFShellExt";

/// Имя файла пакета рядом с программой.
pub const MSIX: &str = "marinpdf-shell.msix";

/// Имя файла сертификата рядом с программой.
pub const CER: &str = "marinpdf-shell.cer";

/// Стоит ли пакет.
pub fn status() -> AppResult<bool> {
    let output = run_script("read", &[])?;
    Ok(last_line(&output) == "1")
}

/// Ключ запуска: поставить пакет (им зовёт установщик).
pub const REGISTER_FLAG: &str = "--register-shellext";

/// Ключ запуска: снять пакет.
pub const UNREGISTER_FLAG: &str = "--unregister-shellext";

/// Ключ запуска: поставить пакет, подняв права.
///
/// Служба развёртывания Windows признаёт подпись издателя, только если тот
/// доверен **для всего компьютера**, а это хранилище «Доверенные люди»
/// (TrustedPeople) на уровне компьютера — без прав администратора туда не
/// попасть. Поэтому программа зовёт себя повышенно и ждёт, что скажет.
pub const ELEVATE_FLAG: &str = "--register-shellext-elevated";

/// Ключ запуска: записать результат в файл. За ним — путь в base64.
pub const REPORT_FLAG: &str = "--shellext-report";

/// Что попросил установщик или человек.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellRequest {
    /// Что сделать с пакетом.
    pub action: ShellAction,
    /// Куда писать результат: файл, который потом прочитает звавший.
    pub report: Option<PathBuf>,
    /// Поднять права и позвать себя повышенным.
    pub elevate: bool,
}

/// Действие с пакетом расширения оболочки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellAction {
    /// Поставить пакет.
    Register,
    /// Снять пакет.
    Unregister,
}

/// Разбирает аргументы запуска (без имени программы).
pub fn shell_request<I: IntoIterator<Item = String>>(args: I) -> Option<ShellRequest> {
    let mut action = None;
    let mut report = None;
    let mut elevate = false;
    let mut arguments = args.into_iter();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            REGISTER_FLAG => action = Some(ShellAction::Register),
            UNREGISTER_FLAG => action = Some(ShellAction::Unregister),
            ELEVATE_FLAG => {
                action = Some(ShellAction::Register);
                elevate = true;
            }
            REPORT_FLAG => {
                // За флагом — путь в base64: в пути есть кириллица и пробелы.
                if let Some(value) = arguments.next() {
                    report = decode_path(&value);
                }
            }
            _ => {}
        }
    }
    action.map(|action| ShellRequest {
        action,
        report,
        elevate,
    })
}

/// Выполняет просьбу установщика и возвращает код выхода.
///
/// `0` — пакет стоит (или снят), `1` — Windows отказала. Установщику нужен
/// код, человеку — текст ошибки: он уходит в stderr установщика и в настройки
/// программы. Если просят отчёт — результат пишется ещё и в файл: его читает
/// процесс, который звал повышенного.
pub fn run_from_shell(request: &ShellRequest) -> i32 {
    let result = if request.elevate {
        install_elevated()
    } else {
        match request.action {
            ShellAction::Register => match std::env::current_exe() {
                Ok(exe) => install(&exe),
                Err(error) => Err(AppError::msg(format!(
                    "Не удалось определить путь к программе: {error}"
                ))),
            },
            ShellAction::Unregister => uninstall(),
        }
    };
    match result {
        Ok(()) => {
            write_report(request.report.as_deref(), "ok");
            0
        }
        Err(error) => {
            eprintln!("[marinPDF] {error}");
            write_report(request.report.as_deref(), &error.to_string());
            1
        }
    }
}

/// Ставит пакет в повышенном процессе и ждёт результата.
///
/// Windows признаёт подпись издателя, только если сертификат доверен для всего
/// компьютера, — а это права администратора. Поэтому программа зовёт себя
/// повышенно (окно UAC) и читает отчёт, который тот оставил.
pub fn install_elevated() -> AppResult<()> {
    let exe = std::env::current_exe().map_err(|error| {
        AppError::msg(format!("Не удалось определить путь к программе: {error}"))
    })?;

    // Отчёт пишет повышенный процесс — отдельный файл на случай, если его
    // звали из установщика: тот ждёт кода возврата, а текст ошибки читать
    // неоткуда.
    let work = util::scratch_dir("shellext")?;
    let child_report = work.join("report.txt");
    let parameters = format!(
        "{REGISTER_FLAG} {REPORT_FLAG} {}",
        b64(&util::path_str(&child_report))
    );
    let code = spawn_elevated(&exe, &parameters)?;
    let text = std::fs::read_to_string(&child_report).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&work);

    let text = text.trim();
    if !text.is_empty() && text != "ok" {
        return Err(AppError::msg(text.to_string()));
    }
    if code != 0 {
        return Err(AppError::msg(format!(
            "Не удалось зарегистрировать пункт меню Windows 11 (код {code})"
        )));
    }
    // Пакет мог поставить не тот, кем мы считаем: при повышении прав учётная
    // запись меняется. Проверяем, что пакет виден нам.
    if !status()? {
        return Err(AppError::msg(
            "Пакет установлен, но не под вашей учётной записью: пункт в меню \
             появится у того, кто его ставил.",
        ));
    }
    Ok(())
}

/// Запускает программу с повышенными правами и ждёт её.
///
/// Глагол «runas» — это окно UAC. Отказ человека приходит ошибкой с кодом
/// ERROR_CANCELLED: это не поломка, а решение, и говорить надо о нём.
#[cfg(windows)]
fn spawn_elevated(exe: &Path, parameters: &str) -> AppResult<u32> {
    use std::os::windows::ffi::OsStrExt;

    use windows::core::{HRESULT, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, HWND, HINSTANCE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{ShellExecuteExW, SHELLEXECUTEINFOW, SEE_MASK_NOCLOSEPROCESS};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let args: Vec<u16> = parameters.encode_utf16().chain(Some(0)).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        // Без этого флага не будет дескриптора процесса — а он нужен, чтобы
        // дождаться повышенного.
        fMask: SEE_MASK_NOCLOSEPROCESS,
        hwnd: HWND(std::ptr::null_mut()),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR::null(),
        nShow: SW_HIDE.0,
        hInstApp: HINSTANCE(std::ptr::null_mut()),
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|error| {
        // 1223 — человек закрыл окно UAC, отказав в правах.
        if error.code() == HRESULT(0x8007_04C7u32 as i32) {
            return AppError::msg(
                "Без прав администратора пакет не поставить: Windows не признаёт \
                 подпись издателя. Попробуйте ещё раз и подтвердите запрос.",
            );
        }
        AppError::msg(format!(
            "Не удалось запустить программу с правами администратора: {error}"
        ))
    })?;

    let handle = info.hProcess;
    let mut code = 0u32;
    unsafe {
        let _ = WaitForSingleObject(handle, INFINITE);
        let _ = GetExitCodeProcess(handle, &mut code);
        let _ = CloseHandle(handle);
    }
    Ok(code)
}

/// Повышение прав есть только в Windows.
#[cfg(not(windows))]
fn spawn_elevated(_exe: &Path, _parameters: &str) -> AppResult<u32> {
    Err(AppError::msg(
        "Права администратора можно поднять только в Windows",
    ))
}

/// Пишет результат в файл: его читает процесс, который звал повышенного.
fn write_report(path: Option<&Path>, text: &str) {
    let Some(path) = path else {
        return;
    };
    if let Err(error) = std::fs::write(path, text.as_bytes()) {
        eprintln!("[marinPDF] не удалось записать отчёт: {error}");
    }
}

/// Путь из base64: в пути есть кириллица и пробелы, а в командной строке
/// кавычки съедаются.
fn decode_path(value: &str) -> Option<PathBuf> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    Some(PathBuf::from(text))
}

/// Ставит пакет: пункт появляется в новом меню Проводника.
///
/// `exe` — путь к программе: он записывается в реестр (расширение оболочки
/// читает его оттуда, когда рисует значок пункта и запускает конвертацию).
/// Сама DLL лежит внутри пакета: COM-сервер пакета должен быть в пакете, и
/// путь к нему в манифесте — относительный, от корня пакета.
pub fn install(exe: &Path) -> AppResult<()> {
    let msix = package_path().ok_or_else(|| {
        AppError::msg(format!(
            "Не найден файл пакета {MSIX}. Он ставится вместе с программой; \
             соберите программу заново (scripts\\build-shellext.ps1)."
        ))
    })?;
    let cert = cert_path().ok_or_else(|| {
        AppError::msg(format!(
            "Не найден файл сертификата {CER}. Он ставится вместе с программой; \
             соберите программу заново (scripts\\build-shellext.ps1)."
        ))
    })?;

    let output = run_script(
        "on",
        &[
            ("Msix", util::path_str(&msix)),
            ("Exe", util::path_str(exe)),
            ("Cer", util::path_str(&cert)),
        ],
    )?;
    if last_line(&output) == "ok" {
        Ok(())
    } else {
        Err(decode_error(&output))
    }
}

/// Снимает пакет: пункт исчезает из нового меню.
pub fn uninstall() -> AppResult<()> {
    run_script("off", &[])?;
    Ok(())
}

/// Где лежит файл пакета.
pub fn package_path() -> Option<PathBuf> {
    util::resource_dirs()
        .into_iter()
        .map(|dir| dir.join(MSIX))
        .find(|path| path.is_file())
}

/// Где лежит файл сертификата.
pub fn cert_path() -> Option<PathBuf> {
    util::resource_dirs()
        .into_iter()
        .map(|dir| dir.join(CER))
        .find(|path| path.is_file())
}

/// Разбирает ответ скрипта установки в ошибку с подсказкой.
///
/// Скрипт отдаёт `err|<код>|<текст в base64>`: код — HRESULT, текст — что
/// именно Windows не увидела. Текст приходит в base64, потому что PowerShell
/// запущен без консоли и пишет в OEM-кодировке — напрямую кириллица доехала
/// бы ломкими байтами. Подсказка — то, что человек может сделать.
fn decode_error(output: &str) -> AppError {
    let line = last_line(output);
    let mut parts = line.splitn(3, '|');
    let _ = parts.next();
    let code = parts.next().unwrap_or("").trim();
    let detail = decode_detail(parts.next().unwrap_or(""));

    let hint = match code.to_ascii_lowercase().as_str() {
        "0x80073cff" => {
            "Windows не пускает пакеты без подписи. Включите «Режим разработчика» \
             (Параметры → Система → Для разработчиков)."
        }
        "0x80073d2c" => {
            "Издатель пакета не верен: подпись и издатель в манифесте должны \
             совпадать. Пересоберите пакет (scripts\\build-shellext.ps1)."
        }
        "0x80073d2b" => {
            "Windows не принимает неподписанные пакеты с расширениями оболочки: \
             пакет должен быть подписан."
        }
        "0x800b0109" => {
            "Windows не доверяет подписи пакета: сертификат издателя должен быть \
             доверенным для всего компьютера, а «Доверенные люди» (TrustedPeople) \
             на уровне компьютера требуют прав администратора. Добавьте туда \
             marinpdf-shell.cer из папки программы и включите пункт ещё раз."
        }
        _ => "",
    };
    if hint.is_empty() && detail.contains("UI is not allowed") {
        return AppError::msg(
            "Windows не смогла показать окно подтверждения сертификата. \
             Включите пункт из обычного сеанса Windows, а не из сервиса.",
        );
    }

    let mut text = format!("Не удалось зарегистрировать пункт меню Windows 11 ({code})");
    if !detail.is_empty() {
        text.push_str(": ");
        text.push_str(&detail);
    }
    if !hint.is_empty() {
        // Текст Windows часто кончится точкой — ещё одна получилась бы
        // «доверия..».
        if !text.ends_with('.') {
            text.push('.');
        }
        text.push(' ');
        text.push_str(hint);
    }
    AppError::msg(text)
}

/// Текст ошибки из base64.
///
/// Если это не base64 — берём как есть: так понимаются и вручную собранные
/// строки, и вывод, оставшийся от прежних сборок.
fn decode_detail(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    use base64::Engine;
    let engine = base64::engine::general_purpose::STANDARD;
    let text = match engine.decode(raw) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => raw.to_string(),
        },
        Err(_) => raw.to_string(),
    };
    // Текст ошибки Windows многострочный, а нужен первый абзац: дальше идёт
    // служебный текст PowerShell, который человеку ничего не говорит.
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("")
        .to_string()
}

/// Последняя непустая строка вывода.
///
/// PowerShell рядом с результатом может напечатать что-то ещё — предупреждение
/// или отладочную строку. Результат всегда последний.
fn last_line(text: &str) -> &str {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim)
        .unwrap_or("")
}

/// Скрипт регистрации, снятия и чтения пакета.
///
/// Значения приходят в base64 — в путях есть пробелы и кириллица, а
/// PowerShell разбирает командную строку своими правилами. В base64 нет ни
/// пробелов, ни кавычек, ни знаков, которые он принял бы за что-то ещё.
const SCRIPT: &str = r#"
param(
    [Parameter(Mandatory=$true)][ValidateSet('on','off','read')][string]$Mode,
    [string]$MsixB64 = '',
    [string]$ExeB64 = '',
    [string]$CerB64 = '',
    [string]$Package = 'marinPDFShellExt'
)

$ErrorActionPreference = 'Stop'

# PowerShell запущен без консоли, и тогда он пишет в OEM-кодировке (cp866 на
# русской Windows): кириллица приехала бы ломкими байтами. Переводим вывод
# в UTF-8, а текст ошибки отдаём в base64 — одни ASCII-байты, кодировка вывода
# не важна.
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false

function Decode([string]$value) {
    return [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($value))
}

function Encode([string]$value) {
    return [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($value))
}

# HRESULT не всегда лежит во внешнем исключении: у Add-AppxPackage внешний —
# общий System.Exception (0x80131500), а настоящий код — во внутреннем
# AppxException. Обходим цепочку и берём первый код, который не «общий»:
# по нему приложение узнаёт, что именно не так, и подсказывает, что делать.
function Get-ErrorCode($exception, [string]$message) {
    $generic = @('0x80131500', '0x80004005', '0x8000139F')
    $current = $exception
    for ($i = 0; $i -lt 5 -and $current -ne $null; $i++) {
        $code = '0x' + ('{0:X8}' -f $current.HResult)
        if (-not $generic.Contains($code)) { return $code }
        $current = $current.InnerException
    }
    # Код есть и в самом сообщении: «Ошибка 0x800B0109: ...».
    $found = [regex]::Match($message, '0x[0-9A-Fa-f]{8}')
    if ($found.Success) { return $found.Value.ToUpperInvariant() }
    return ''
}

if ($Mode -eq 'read') {
    $found = Get-AppxPackage -Name $Package -ErrorAction SilentlyContinue
    if ($found) { Write-Output '1' } else { Write-Output '0' }
    exit 0
}

if ($Mode -eq 'off') {
    Get-AppxPackage -Name $Package -ErrorAction SilentlyContinue |
        Remove-AppxPackage -ErrorAction SilentlyContinue
    exit 0
}

$msix = Decode $MsixB64
$exe = Decode $ExeB64
$cer = Decode $CerB64

try {
    # Путь к программе: его читает расширение оболочки, когда рисует значок
    # пункта и запускает конвертацию.
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Software\marinPDF')
    if ($null -eq $key) { throw 'Не удалось создать ветку реестра Software\marinPDF' }
    $key.SetValue('ProgramPath', $exe)
    $key.Close()

    # Доверие издателю. Пакет подписан своим сертификатом, и служба
    # развёртывания Windows проверяет подпись в машинном контексте: сертификат
    # должен лежать в «Доверенных людях» (TrustedPeople) на уровне компьютера.
    # Без прав администратора остаётся пользовательское хранилище — подсказка
    # об ошибке тогда объясняет, что нужно сделать.
    if ($cer -and (Test-Path $cer)) {
        $certificate = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($cer)
        $thumbprint = $certificate.Thumbprint
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $isAdmin = (New-Object Security.Principal.WindowsPrincipal($identity)).IsInRole(
            [Security.Principal.WindowsBuiltInRole]::Administrator)
        $scopes = if ($isAdmin) { @('LocalMachine', 'CurrentUser') } else { @('CurrentUser') }
        foreach ($scope in $scopes) {
            $trusted = Get-ChildItem "Cert:\$scope\TrustedPeople" -ErrorAction SilentlyContinue |
                Where-Object { $_.Thumbprint -eq $thumbprint }
            if (-not $trusted) {
                # В «Доверенных людях» Windows не спрашивает подтверждения —
                # в отличие от «Доверенных корней», где диалог пугает человека.
                Import-Certificate -FilePath $cer -CertStoreLocation "Cert:\$scope\TrustedPeople" | Out-Null
            }
        }
    }

    # DLL лежит внутри пакета, поэтому внешнее расположение не нужно: без
    # него COM получает относительный путь к DLL и не находит файл
    # (`0x80070003`), а оболочка молча пропускает пункт меню.
    #
    # `-ForceApplicationShutdown` снимает вопрос «ресурсы используются»:
    # оболочка держит загруженной DLL расширения, и без этого флага пакет
    # той же версии не переустанавливается (`0x80073D02`).
    try {
        Add-AppxPackage -Path $msix -ForceUpdateFromAnyVersion -ForceApplicationShutdown -ErrorAction Stop
    } catch {
        $code = Get-ErrorCode $_.Exception $_.Exception.Message
        # Два отказа, оба — про одну и ту же причину: пакет уже стоит.
        #   `0x80073D02` — Windows держит его ресурсы;
        #   `0x80073CFB` — та же версия и тот же издатель, но содержимое
        #     другое (пересобрали пакет с новой DLL).
        # В обоих случаях помогает только одно: снять пакет и поставить
        # заново. Иначе новая DLL в меню не попадёт, а обновление пакета
        # будет отбиваться до следующей смены версии программы.
        if ($code.ToUpperInvariant() -notin @('0X80073D02', '0X80073CFB')) { throw }
        Get-AppxPackage -Name $Package -ErrorAction SilentlyContinue |
            Remove-AppxPackage -ErrorAction SilentlyContinue
        Add-AppxPackage -Path $msix -ForceUpdateFromAnyVersion -ForceApplicationShutdown -ErrorAction Stop
    }
    Write-Output 'ok'
    exit 0
} catch {
    $message = $_.Exception.Message
    # Сообщение исключения многострочное: за первой строкой идёт служебный
    # текст PowerShell («System.Management.Automation.RemoteException»,
    # подсказка с ActivityId). Человеку нужен первый абзац — что именно
    # Windows не приняла; остальное — шум.
    $first = ($message -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)
    if ($first) { $message = $first.Trim() }
    $code = Get-ErrorCode $_.Exception $message
    # Текст едет в base64: см. про кодировку вывода в шапке модуля.
    Write-Output ("err|" + $code + "|" + (Encode $message))
    exit 1
}
"#;

/// Запускает скрипт и возвращает его вывод.
fn run_script(mode: &str, args: &[(&str, String)]) -> AppResult<String> {
    let work = util::scratch_dir("shellext")?;
    let script = work.join("package.ps1");
    write_script(&script, SCRIPT.trim_start())?;

    let mut command = util::quiet_command("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &util::path_str(&script),
        "-Mode",
        mode,
        "-Package",
        PACKAGE,
    ]);
    for (name, value) in args {
        command.args([&format!("-{name}B64"), &b64(value)]);
    }

    let result = command.output();
    let _ = std::fs::remove_dir_all(&work);

    let output = result.map_err(|error| {
        AppError::msg(format!(
            "Не удалось запустить PowerShell для работы с пакетом меню: {error}"
        ))
    })?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        return Ok(text);
    }
    // Скрипт сам отдал описание ошибки — оно полезнее сообщения PowerShell.
    if last_line(&text).starts_with("err|") {
        return Ok(text);
    }
    let mut detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if detail.is_empty() {
        detail = last_line(&text).to_string();
    }
    Err(AppError::msg(format!(
        "Не удалось выполнить операцию с пакетом меню Windows 11{}: {}",
        if detail.is_empty() { "" } else { ": " },
        detail
    )))
}

/// Значение в base64.
fn b64(text: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

/// Пишет скрипт PowerShell **с меткой порядка байтов**.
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

    #[test]
    fn package_name_is_stable() {
        // Имя пакета стоит и в манифесте, и в скрипте: разойдутся — пакет
        // поставится не тот и снять его не получится.
        assert_eq!(PACKAGE, "marinPDFShellExt");
    }

    #[test]
    fn error_explains_the_sideload_requirement() {
        let error = decode_error("err|0x80073CFF|нужна лицензия разработчика");
        let text = error.to_string();
        assert!(text.contains("0x80073CFF"));
        assert!(text.contains("Режим разработчика"), "подсказка нужна: {text}");
    }

    #[test]
    fn error_without_a_known_code_still_says_something() {
        let error = decode_error("err||что-то пошло не так");
        let text = error.to_string();
        assert!(text.contains("что-то пошло не так"));
    }

    #[test]
    fn cyrillic_survives_the_console_encoding() {
        // Скрипт отдаёт текст в base64: программа запускает PowerShell без
        // консоли, и тот пишет в OEM-кодировке (cp866) — напрямую кириллица
        // приехала бы ломкими байтами.
        let message = "Не удалось установить пакет: издатель не верен";
        let payload = b64(message);
        let error = decode_error(&format!("err|0x80073D2C|{payload}"));
        let text = error.to_string();
        assert!(text.contains(message), "текст должен остаться читаемым: {text}");
        assert!(text.contains("0x80073D2C"), "код должен сохраниться: {text}");
    }

    #[test]
    fn plain_detail_is_kept_as_is() {
        // Не base64 — значит текст пришёл прямо: показываем как есть.
        let error = decode_error("err|0x80073CFF|нужна лицензия разработчика");
        let text = error.to_string();
        assert!(text.contains("нужна лицензия разработчика"), "{text}");
    }

    #[test]
    fn the_service_tail_is_cut_off() {
        // Текст ошибки Windows многострочный: за первой строкой идёт
        // служебный хвост PowerShell («System.Management.Automation.RemoteException»,
        // подсказка с ActivityId). Человеку нужен первый абзац.
        let message = "Сбой развёртывания с HRESULT: 0x800B0109, цепочка сертификатов обработана\r\nSystem.Management.Automation.RemoteException\r\nПРИМЕЧАНИЕ. Найдите [ActivityId] 37a3b87a в журнале";
        let payload = b64(message);
        let error = decode_error(&format!("err|0x800B0109|{payload}"));
        let text = error.to_string();
        assert!(text.contains("HRESULT"), "{text}");
        assert!(!text.contains("ActivityId"), "служебный хвост надо отрезать: {text}");
        assert!(!text.contains("RemoteException"), "служебный хвост надо отрезать: {text}");
    }

    #[test]
    fn the_sentence_is_not_doubled() {
        // Текст Windows кончается точкой — ещё одна получилась бы «доверия..».
        let payload = b64("Сбой развёртывания с HRESULT: 0x800B0109.");
        let error = decode_error(&format!("err|0x800B0109|{payload}"));
        let text = error.to_string();
        assert!(!text.contains(".."), "две точки подряд — опечатка: {text}");
    }

    #[test]
    fn result_is_the_last_line_of_the_output() {
        // Рядом с результатом PowerShell может напечатать предупреждение.
        let error = decode_error("Warning: лишняя строка\nerr|0x80073CFF|нет лицензии");
        let text = error.to_string();
        assert!(text.contains("0x80073CFF"), "{text}");
        assert!(!text.contains("Warning"), "предупреждение — не результат: {text}");
    }

    #[test]
    fn script_keeps_its_output_ascii() {
        // Регрессия: скрипт переводит вывод в UTF-8, а текст ошибки отдаёт в
        // base64. Если это убрать — кириллица снова приедет ломкими байтами.
        assert!(
            SCRIPT.contains("[Console]::OutputEncoding"),
            "вывод должен переводиться в UTF-8"
        );
        assert!(
            SCRIPT.contains("ToBase64String"),
            "текст ошибки должен отдаваться в base64"
        );
    }

    #[test]
    fn script_takes_the_code_from_the_inner_exception() {
        // У Add-AppxPackage внешнее исключение — общий System.Exception
        // (0x80131500), а настоящий HRESULT лежит во внутреннем. Если смотреть
        // только на внешний и только на COMException, код будет пустым, и
        // подсказка «что делать» не появится.
        assert!(
            SCRIPT.contains("Get-ErrorCode"),
            "код должен искаться по всей цепочке исключений"
        );
        assert!(
            !SCRIPT.contains("-is [System.Runtime.InteropServices.COMException]"),
            "одной проверки на COMException мало"
        );
    }

    #[test]
    fn script_replaces_an_installed_package() {
        // Windows не переустанавливает пакет той же версии, пока держит его
        // ресурсы (`0x80073D02`), и не берёт пакет той же версии с другим
        // содержимым (`0x80073CFB`). Значит, скрипт обязан снять старый пакет
        // и поставить новый — иначе новая DLL в меню не попадёт.
        assert!(
            SCRIPT.contains("Remove-AppxPackage"),
            "старый пакет надо снимать, а не ждать"
        );
        assert!(
            SCRIPT.contains("0X80073CFB"),
            "отказ «та же версия, другое содержимое» надо тоже обрабатывать"
        );
        assert!(
            SCRIPT.contains("-ForceApplicationShutdown"),
            "ресурсы пакета надо освобождать при установке"
        );
    }

    #[test]
    fn script_trusts_the_publisher_in_trusted_people() {
        // Служба развёртывания Windows проверяет подпись в машинном контексте:
        // сертификат издателя нужен в «Доверенных людях», а не в «Доверенных
        // корнях» — там Windows ещё и спрашивает подтверждение, пугая человека.
        assert!(
            SCRIPT.contains("TrustedPeople"),
            "издателя надо добавлять в «Доверенные люди»"
        );
        assert!(
            !SCRIPT.contains("Cert:\\CurrentUser\\Root"),
            "«Доверенные корни» — не то хранилище"
        );
    }

    #[test]
    fn untrusted_publisher_hint_says_what_to_do() {
        let error = decode_error("err|0x800B0109|корень не доверен");
        let text = error.to_string();
        assert!(text.contains("TrustedPeople"), "надо сказать, где сертификат: {text}");
        assert!(text.contains("администратора"), "надо сказать, что нужны права: {text}");
    }

    #[test]
    fn the_request_says_what_to_do() {
        let register = shell_request([REGISTER_FLAG.to_string()]).expect("запрос разобран");
        assert_eq!(register.action, ShellAction::Register);
        assert!(!register.elevate);
        assert!(register.report.is_none());

        let unregister = shell_request([UNREGISTER_FLAG.to_string()]).expect("запрос разобран");
        assert_eq!(unregister.action, ShellAction::Unregister);

        assert!(shell_request(["--что-то другое".to_string()]).is_none());
    }

    #[test]
    fn elevation_is_a_separate_request() {
        let request = shell_request([ELEVATE_FLAG.to_string()]).expect("запрос разобран");
        assert_eq!(request.action, ShellAction::Register);
        assert!(request.elevate, "повышение прав должно быть запрошено");
    }

    #[test]
    fn the_report_path_travels_in_base64() {
        // Путь с кириллицей и пробелами: в командной строке он бы развалился.
        let path = PathBuf::from(r"C:\Users\Человек\AppData\Local\Temp\marinpdf\отчёт.txt");
        let request = shell_request([
            REGISTER_FLAG.to_string(),
            REPORT_FLAG.to_string(),
            b64(&util::path_str(&path)),
        ])
        .expect("запрос разобран");
        assert_eq!(request.report.as_deref(), Some(path.as_path()));
    }

    #[test]
    fn base64_survives_cyrillic_and_spaces() {
        let value = r"C:\Мои документы\marinPDF\resources\marinpdf-shell.msix";
        let encoded = b64(value);
        assert!(encoded.chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)));
        use base64::Engine;
        let back = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .unwrap();
        assert_eq!(String::from_utf8(back).unwrap(), value);
    }
}
