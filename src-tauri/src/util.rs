//! Вспомогательные утилиты: разбор диапазонов страниц, генерация имён файлов,
//! запуск внешних процессов без всплывающего консольного окна.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{AppError, AppResult};

/// Разбирает строку диапазонов вида `"1-3, 5, 8-"` в отсортированный список
/// номеров страниц (1-based, без дубликатов).
///
/// Поддерживаются:
/// * одиночные номера — `5`
/// * закрытые диапазоны — `2-7`
/// * открытые справа — `10-` (до конца документа)
/// * ключевые слова — `all`, `odd` (нечётные), `even` (чётные), `last`
pub fn parse_page_ranges(spec: &str, total: u32) -> AppResult<Vec<u32>> {
    let spec = spec.trim();
    if total == 0 {
        return Ok(Vec::new());
    }
    if spec.is_empty() || spec.eq_ignore_ascii_case("all") || spec == "*" {
        return Ok((1..=total).collect());
    }
    if spec.eq_ignore_ascii_case("odd") {
        return Ok((1..=total).filter(|p| p % 2 == 1).collect());
    }
    if spec.eq_ignore_ascii_case("even") {
        return Ok((1..=total).filter(|p| p % 2 == 0).collect());
    }

    let mut pages: Vec<u32> = Vec::new();
    for raw in spec.split([',', ';']) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if part.eq_ignore_ascii_case("last") {
            pages.push(total);
            continue;
        }
        match part.split_once('-') {
            Some((from, to)) => {
                let from = parse_index(from.trim(), total, 1)?;
                let to = parse_index(to.trim(), total, total)?;
                let (lo, hi) = if from <= to { (from, to) } else { (to, from) };
                pages.extend(lo..=hi);
            }
            None => pages.push(parse_index(part, total, 1)?),
        }
    }

    pages.retain(|p| *p >= 1 && *p <= total);
    pages.sort_unstable();
    pages.dedup();
    if pages.is_empty() {
        return Err(AppError::msg(format!(
            "Диапазон «{spec}» не содержит ни одной страницы (в документе {total})"
        )));
    }
    Ok(pages)
}

fn parse_index(token: &str, total: u32, fallback: u32) -> AppResult<u32> {
    if token.is_empty() {
        return Ok(fallback);
    }
    if token.eq_ignore_ascii_case("last") || token == "n" {
        return Ok(total);
    }
    token
        .parse::<u32>()
        .map_err(|_| AppError::msg(format!("Не удалось разобрать номер страницы: «{token}»")))
}

/// Тот же разбор, но результат — 0-based индексы (удобно для PDFium).
pub fn parse_page_indices(spec: &str, total: u32) -> AppResult<Vec<u32>> {
    Ok(parse_page_ranges(spec, total)?
        .into_iter()
        .map(|p| p - 1)
        .collect())
}

/// Схлопывает список страниц в непрерывные отрезки: `[1,2,3,7,8]` → `[(1,3),(7,8)]`.
pub fn to_contiguous_ranges(pages: &[u32]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for &p in pages {
        match out.last_mut() {
            Some(last) if last.1 + 1 == p => last.1 = p,
            _ => out.push((p, p)),
        }
    }
    out
}

/// Имена устройств Windows: файлом с таким именем нельзя стать.
///
/// `CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9` — это не папки и
/// не файлы, а устройства. Windows отдаёт для такого имени ошибку ввода-вывода,
/// и человек вместо результата получает непонятное сообщение.
const RESERVED_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL",
    "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9",
    "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Зарезервировано ли имя устройством Windows.
///
/// Сравнение без учёта регистра и до первой точки: Windows смотрит на имя
/// до расширения, поэтому `CON.txt` — это тот же `CON`, а `CONSOL` — обычное
/// имя.
fn is_reserved_device_name(name: &str) -> bool {
    let head = name.split('.').next().unwrap_or(name).trim();
    RESERVED_DEVICE_NAMES
        .iter()
        .any(|reserved| head.eq_ignore_ascii_case(reserved))
}

/// Убирает из имени символы, недопустимые в путях Windows.
pub fn sanitize_file_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() {
        "document".to_string()
    } else if is_reserved_device_name(&trimmed) {
        // Подчёркивание делает имя обычным: результат появляется на диске, и
        // человек узнаёт в нём своё имя.
        format!("_{trimmed}")
    } else {
        trimmed
    }
}

/// Приводит расширение к безопасному виду.
///
/// Расширение тоже может прийти извне — имя файла в P2P-передаче приходит
/// по сети, — и без очистки в нём оказался бы разделитель пути:
/// `отчёт.txt\..\..\подмена.exe`. Оставляем буквы, цифры и точки: точка
/// внутри нужна составным расширениям вроде `tar.gz`.
fn sanitize_extension(ext: &str) -> String {
    let cleaned: String = ext
        .chars()
        .map(|c| if c.is_alphanumeric() || c == '.' { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "bin".to_string()
    } else {
        trimmed
    }
}

/// Формирует путь для результата: `<каталог исходника>/<имя>_<суффикс>.<ext>`,
/// добавляя числовой хвост, если файл уже существует. Ничего не перезаписываем
/// без явного указания пользователя.
pub fn derive_output_path(source: &Path, suffix: &str, ext: &str) -> PathBuf {
    let dir = source.parent().unwrap_or_else(|| Path::new("."));
    unique_path(dir, &output_stem(source, suffix), ext)
}

/// Имя результата без каталога и расширения: `<имя>_<суффикс>`.
fn output_stem(source: &Path, suffix: &str) -> String {
    let stem = source
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".into());
    if suffix.is_empty() {
        sanitize_file_stem(&stem)
    } else {
        sanitize_file_stem(&format!("{stem}_{suffix}"))
    }
}

/// Возвращает свободное имя в каталоге: `base.ext`, `base (2).ext`, …
pub fn unique_path(dir: &Path, base: &str, ext: &str) -> PathBuf {
    let base = sanitize_file_stem(base);
    let ext = sanitize_extension(ext);
    let mut candidate = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while candidate.exists() {
        candidate = dir.join(format!("{base} ({n}).{ext}"));
        n += 1;
        if n > 9999 {
            break;
        }
    }
    candidate
}

/// То же, но с учётом имён, которые уже заняты в этом задании.
///
/// Пакетная обработка идёт параллельно: два потока могут одновременно решить,
/// что имя свободно, и один результат затирает другой. Поэтому набор занятых
/// имён передаётся снаружи, под замком, а выбранный путь сразу в него попадает.
pub fn unique_path_reserved(
    dir: &Path,
    base: &str,
    ext: &str,
    taken: &mut std::collections::HashSet<PathBuf>,
) -> PathBuf {
    let base = sanitize_file_stem(base);
    let ext = sanitize_extension(ext);
    let mut candidate = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while candidate.exists() || taken.contains(&candidate) {
        candidate = dir.join(format!("{base} ({n}).{ext}"));
        n += 1;
        if n > 9999 {
            break;
        }
    }
    taken.insert(candidate.clone());
    candidate
}

/// Если фронтенд прислал явный путь — используем его, иначе выводим сами.
pub fn resolve_output(
    explicit: Option<String>,
    source: &Path,
    suffix: &str,
    ext: &str,
) -> AppResult<PathBuf> {
    let path = match explicit {
        Some(p) if !p.trim().is_empty() => PathBuf::from(p.trim()),
        _ => derive_output_path(source, suffix, ext),
    };
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent)?;
        }
    }
    Ok(path)
}

pub fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

pub fn path_str(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

/// Создаёт `Command`, который на Windows не открывает чёрное окно консоли.
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Ищет исполняемый файл: сначала по списку известных путей, затем в PATH.
pub fn find_executable(candidates: &[&str], path_names: &[&str]) -> Option<PathBuf> {
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in path_names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Ресурсы, положенные рядом с приложением
// ---------------------------------------------------------------------------

/// Каталог ресурсов бандла. Заполняется один раз из `setup` Tauri.
static RESOURCE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub fn set_resource_dir(dir: PathBuf) {
    let _ = RESOURCE_DIR.set(dir);
    // Приложение встало и знает, где ресурсы, — логгер к этому моменту уже
    // поднят. Всё, что случилось раньше и осталось незамеченным, разбираем
    // здесь.
    flush_startup_problems();
}

/// Проблемы, о которых нельзя было сообщить сразу.
///
/// Логгер поднимается в начале `run`, а до этого программа успевает сделать
/// несколько важных вещей — в том числе закрыть порядок поиска DLL. Если
/// что-то пошло не так, сообщить некуда: логгера ещё нет. Поэтому такие
/// сообщения копятся здесь, а приложение разбирает их при старте.
static STARTUP_PROBLEMS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Запоминает проблему, о которой нельзя сообщить сразу.
pub fn note_startup_problem(message: impl Into<String>) {
    if let Ok(mut problems) = STARTUP_PROBLEMS.lock() {
        problems.push(message.into());
    }
}

/// Разбирает накопленные проблемы. Вызывается, когда логгер уже поднят.
pub fn flush_startup_problems() {
    let problems = match STARTUP_PROBLEMS.lock() {
        Ok(mut problems) => std::mem::take(&mut *problems),
        Err(_) => return,
    };
    for problem in problems {
        log::error!("[marinPDF] {problem}");
    }
}

pub fn resource_dir() -> Option<&'static PathBuf> {
    RESOURCE_DIR.get()
}

/// Где стоит искать приложенные к программе файлы.
///
/// Порядок отражает степень доверия: сначала то, что явно назвал Tauri, потом
/// каталог самой программы. Текущий каталог в список не входит: он задаётся
/// тем, кто запустил программу, и в собранном приложении может оказаться
/// папкой, куда положил злоумышленник (подмена `pdfium.dll`).
pub fn resource_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(dir) = resource_dir() {
        out.push(dir.join("resources"));
        out.push(dir.clone());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.to_path_buf());
            out.push(dir.join("resources"));
        }
    }
    // Текущий каталог задаёт тот, кто запустил программу, и в собранном
    // приложении это может оказаться папкой, куда положил злоумышленник:
    // `pdfium.dll`, подложенный рядом, загрузился бы вместо нашего. Поэтому
    // сам каталог в списке нет, а в режиме разработки остаются только
    // каталоги ресурсов.
    #[cfg(debug_assertions)]
    {
        if let Ok(cwd) = std::env::current_dir() {
            // Режим разработки: `cargo tauri dev` стартует из каталога src-tauri.
            out.push(cwd.join("resources"));
            out.push(cwd.join("src-tauri").join("resources"));
        }
    }
    out
}

/// Ищет приложенный файл по имени.
pub fn find_resource(name: &str) -> Option<PathBuf> {
    resource_dirs()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

/// Общая временная папка приложения: `%TEMP%\marinpdf`.
pub fn scratch_root() -> PathBuf {
    std::env::temp_dir().join("marinpdf")
}

/// Временный каталог приложения: `%TEMP%\marinpdf\<метка>-<uuid>`.
///
/// Промежуточное операции убирают за собой сами. Остаются результаты, у
/// которых своего места ещё нет: черновики правок «на месте», новый документ,
/// копия DjVu или .docx в PDF. Их удаляет интерфейс через [`discard_drafts`],
/// когда документу они больше не нужны, а брошенное при сбое —
/// [`sweep_scratch`] при следующем запуске.
pub fn scratch_dir(tag: &str) -> AppResult<PathBuf> {
    let dir = scratch_root().join(format!("{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Документ открыт на этом файле: лежит ли файл во временной папке
/// приложения — где угодно под [`scratch_root`], с меткой или без.
///
/// Такой файл человеку не принадлежит, даже если открыт вкладкой как обычный:
/// скан, сохранённый туда, куда указывал диалог, или черновик, открытый из
/// проводника. Найти его там человек не сможет, а очистка диска Windows рано или поздно
/// удалит. Интерфейс по этому признаку ведёт документ как ещё не сохранённый.
///
/// Метка значения не имеет — в отличие от удаления ([`discard_drafts`]), где
/// важно, **чей** это файл. Здесь вопрос только «где», а из временной папки
/// человеку одинаково не достать файл с любой меткой. Пути сравниваются после
/// `canonicalize`, по той же причине, что при удалении: `..` и точка
/// соединения ведут не туда, куда выглядят.
///
/// Отвечая «да», функция продлевает файлу срок: время правки ставится на
/// «сейчас». Уборка при запуске ([`sweep_scratch`]) судит о каталоге по самому
/// свежему, что в нём есть, и файл, на котором вкладка стоит сегодня, проживёт
/// свои сутки с этого открытия, а не с создания. Поэтому зовут её, когда
/// вкладка встаёт на файл, а не для справки. Продлить не вышло — ответ тот же:
/// он о месте файла, а не о сроке.
pub fn claim_scratch(path: &Path) -> bool {
    claim_within(&scratch_root(), path, std::time::SystemTime::now())
}

fn claim_within(root: &Path, path: &Path, now: std::time::SystemTime) -> bool {
    let Some(file) = scratch_file_within(root, path) else {
        return false;
    };
    if let Err(error) = touch(&file, now) {
        log::debug!("срок временного файла не продлён: {}: {error}", file.display());
    }
    true
}

fn in_scratch_within(root: &Path, path: &Path) -> bool {
    scratch_file_within(root, path).is_some()
}

/// Канонический путь файла, если он лежит под `root`.
fn scratch_file_within(root: &Path, path: &Path) -> Option<PathBuf> {
    let (Ok(root), Ok(file)) = (std::fs::canonicalize(root), std::fs::canonicalize(path)) else {
        // Нет временной папки или самого файла — значит, и спрашивать не о чем.
        return None;
    };
    // `starts_with` у путей сравнивает компоненты: `…\marinpdf-чужое` под
    // `…\marinpdf` не попадёт.
    (file != root && file.starts_with(&root)).then_some(file)
}

/// Ставит файлу время правки, не открывая его на запись.
///
/// Просится одно право — менять атрибуты (`FILE_WRITE_ATTRIBUTES`). Совместный
/// доступ Windows сверяет по чтению, записи и удалению **данных**, и программа,
/// открывшая книгу без права писать соседям, продлению не мешает. Открытие на
/// запись получило бы отказ ровно тогда, когда книгу кто-то читает, — и срок
/// не продлился бы у той, которой пользуются.
fn touch(path: &Path, when: std::time::SystemTime) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
        options.access_mode(FILE_WRITE_ATTRIBUTES);
    }
    #[cfg(not(windows))]
    options.write(true);
    options.open(path)?.set_modified(when)
}

/// Куда предложить сохранить результат: рядом с исходником — но не во
/// временную папку.
///
/// Исходник там бывает часто: черновик правки «на месте», снимок со сканера,
/// копия DjVu в PDF. Предложить его каталог — значит позвать человека сохранить
/// результат туда, где он его не найдёт и откуда файл удалит очистка диска;
/// а по Enter в диалоге это и случилось бы. Вместо этого — `instead`
/// (папка «Документы»), а если её нет — то же имя без каталога: диалог
/// Windows откроется там, где человек сохранял в последний раз.
pub fn suggest_output_path(source: &Path, suffix: &str, ext: &str, instead: Option<&Path>) -> PathBuf {
    suggest_within(&scratch_root(), source, suffix, ext, instead)
}

fn suggest_within(root: &Path, source: &Path, suffix: &str, ext: &str, instead: Option<&Path>) -> PathBuf {
    if !in_scratch_within(root, source) {
        return derive_output_path(source, suffix, ext);
    }
    // Имя — заново, а не от `derive_output_path`: свободное оно было бы в
    // каталоге исходника, где занято самим исходником, и снимок «скан.pdf»
    // предлагался бы как «скан (2).pdf».
    let stem = output_stem(source, suffix);
    match instead.filter(|dir| dir.is_dir()) {
        Some(dir) => unique_path(dir, &stem, ext),
        None => PathBuf::from(format!("{stem}.{ext}")),
    }
}

// ---------------------------------------------------------------------------
// Запись файла целиком
// ---------------------------------------------------------------------------

/// Пишет файл через временный: цель остаётся нетронутой, пока содержимое не
/// готово целиком.
///
/// ## Зачем
///
/// Обычная запись обрезает цель сразу: `File::create` создаёт пустой файл, и
/// дальше пишется в него. Если запись упадёт на середине — кончится диск,
/// файл заберёт антивирус, — у человека останется обрезанный документ вместо
/// прежнего. Для PDF это особенно обидно: оригинал, который человек открыл и
/// правил, после неудачного сохранения уже не открывается.
///
/// ## Как
///
/// Содержимое пишется во временный файл **рядом** с целью: тот же каталог —
/// значит тот же том, и переименование не упрётся в границу тома. Дальше
/// временный файл занимает место цели переименованием, и это единственный
/// шаг, на котором человек видит файл целиком.
///
/// Если переименование не вышло — файл держит другая программа, а Windows не
/// даёт чужой файл удалять, — содержимое переписывается на месте. Это уже не
/// атомарно, но не хуже, чем было до.
pub fn write_via_temp<T, F>(target: &Path, write: F) -> AppResult<T>
where
    F: FnOnce(&Path) -> AppResult<T>,
{
    let temp = temp_sibling(target)?;
    let result = write(&temp).and_then(|value| {
        replace_file(&temp, target)?;
        Ok(value)
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

/// Копирует файл через временный: цель не обрезается, пока копия не готова.
pub fn copy_atomic(from: &Path, to: &Path) -> AppResult<()> {
    write_via_temp(to, |temp| {
        std::fs::copy(from, temp)?;
        Ok(())
    })
}

/// Временный файл рядом с целью.
///
/// Имя начинается с точки, а расширение у временного файла — то же, что у
/// цели: по нему код, догадывающийся о формате по расширению, работает так же.
/// Иначе «скан_01.jpg» превратился бы в файл без расширения, и его не понял бы
/// ни одна программа, которая откроет результат по имени.
fn temp_sibling(target: &Path) -> AppResult<PathBuf> {
    let dir = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !dir.is_dir() {
        std::fs::create_dir_all(dir)?;
    }
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let path = Path::new(&name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let id = uuid::Uuid::new_v4();
    let temp_name = match path.extension() {
        Some(extension) => format!(
            ".{stem}.marintmp-{id}.{}",
            extension.to_string_lossy()
        ),
        None => format!(".{stem}.marintmp-{id}"),
    };
    Ok(dir.join(temp_name))
}

/// Ставит временный файл на место цели.
fn replace_file(temp: &Path, target: &Path) -> AppResult<()> {
    match std::fs::rename(temp, target) {
        Ok(()) => Ok(()),
        Err(error) => {
            log::warn!(
                "Переименование не вышло ({}: {error}), переписываю на месте",
                target.display()
            );
            std::fs::copy(temp, target)?;
            let _ = std::fs::remove_file(temp);
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Уборка временных файлов
// ---------------------------------------------------------------------------

/// Чем кончилась попытка удалить черновик.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discard {
    Removed,
    /// Файла уже нет: удалять нечего.
    Missing,
    /// Путь не наш, и он не тронут.
    Refused,
    /// Файл держит другая программа. Попробуем позже.
    Busy,
}

/// Метки каталогов с черновиками документов: правка «на месте», новый
/// документ, копия DjVu или .docx в PDF при открытии. Только из них интерфейс
/// и вправе удалять ([`discard_drafts`]).
const DRAFT_TAGS: &[&str] = &["edit", "new", "converted"];

/// Что убирается при запуске: черновики и промежуточное операций, которое
/// бросил сбой, и снимки сессии сканера — она живёт в памяти и с процессом
/// кончилась.
///
/// Списком, а не «всё подряд», потому что не всё во временной папке —
/// черновик. Незнакомая метка не трогается: новая операция, кладущая сюда
/// результат, иначе теряла бы его через сутки, и молча. Так остаются и книги,
/// собранные модулями прежних версий (`module-<uuid>`): PDF из них открывался
/// прямо оттуда, и другой копии у человека может не быть.
const SWEEP_TAGS: &[&str] = &[
    "edit",
    "new",
    "converted",
    "markup",
    "redact",
    "translate",
    "ocr-images",
    "office",
    "batch",
    "chromium",
    "scan",
    // Метки появились позже списка, но уборщик о них не знал: каталоги
    // брошенных операций копились во временной папке месяцами.
    "target-size",
    "merge",
    "explorer",
    "shellext",
];

/// Метка каталога, который создал [`scratch_dir`]: `<метка>-<uuid>`.
///
/// Каталог без uuid в имени — не наш вовсе, и ни уборка, ни удаление
/// черновиков его не трогают.
fn scratch_tag(name: &str) -> Option<&str> {
    // `get`, а не срез: не режет посреди буквы, если имя чужое.
    let split = name.len().checked_sub(37).filter(|&split| split > 0)?;
    let id = name.get(split + 1..)?;
    (name.get(split..split + 1) == Some("-") && uuid::Uuid::try_parse(id).is_ok())
        .then(|| &name[..split])
}

/// Лежит ли `path` внутри каталога, созданного [`scratch_dir`] с одной из
/// меток `tags`.
///
/// Оба пути уже канонические. Сравнение — по компонентам, а не по строке:
/// строкой `…\marinpdf-чужое` начинается так же, как `…\marinpdf`.
fn inside_scratch(root: &Path, path: &Path, tags: &[&str]) -> bool {
    let Ok(rest) = path.strip_prefix(root) else {
        return false;
    };
    rest.components()
        .next()
        .and_then(|first| first.as_os_str().to_str())
        .and_then(scratch_tag)
        .is_some_and(|tag| tags.contains(&tag))
}

/// Удаляет черновик — файл внутри `root\<метка>-<uuid>\…` с меткой из
/// [`DRAFT_TAGS`] — и опустевшие каталоги над ним.
///
/// Путь приходит из интерфейса, и доверять ему нельзя: в истории правок
/// первым шагом лежит **файл пользователя**, а у ошибки в сторе цена —
/// удалённый документ. Поэтому путь сначала приводится к каноническому виду:
/// `..` раскрываются, а ссылка или точка соединения ведёт туда, куда ведёт на
/// самом деле, — и проверяется уже он. Каталоги этой функцией не удаляются
/// вовсе, только файлы; каталог над файлом уходит, лишь когда он пуст.
fn discard_within(root: &Path, path: &Path) -> Discard {
    let Ok(root) = std::fs::canonicalize(root) else {
        // Временной папки нет — значит, нет и наших файлов.
        return Discard::Missing;
    };
    let file = match std::fs::canonicalize(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // Файла нет, а каталог под него мог остаться: `scratch_document`
            // создаёт каталог сразу, а правка, которая в него не записала,
            // оставляет его пустым.
            if let Some(dir) = path.parent().and_then(|dir| std::fs::canonicalize(dir).ok()) {
                if inside_scratch(&root, &dir, DRAFT_TAGS) {
                    prune_empty(&root, &dir);
                }
            }
            return Discard::Missing;
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Discard::Busy,
        // Негодный путь — не наш по определению.
        Err(_) => return Discard::Refused,
    };
    if !inside_scratch(&root, &file, DRAFT_TAGS) || !file.is_file() {
        return Discard::Refused;
    }
    match std::fs::remove_file(&file) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Discard::Missing,
        Err(_) => return Discard::Busy,
    }
    if let Some(dir) = file.parent() {
        prune_empty(&root, dir);
    }
    Discard::Removed
}

/// Снимает пустые каталоги от `dir` вверх, не выше корня. `remove_dir`
/// непустой каталог не удаляет — на этом подъём и останавливается.
fn prune_empty(root: &Path, dir: &Path) {
    let mut current = Some(dir);
    while let Some(dir) = current {
        if dir == root || !dir.starts_with(root) || std::fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

/// Черновики, которые не удалось удалить сразу, — до следующей попытки.
fn deferred() -> &'static std::sync::Mutex<Vec<PathBuf>> {
    static DEFERRED: std::sync::OnceLock<std::sync::Mutex<Vec<PathBuf>>> = std::sync::OnceLock::new();
    DEFERRED.get_or_init(Default::default)
}

/// Удаляет черновики, выпавшие из истории правок, и возвращает, сколько ушло.
///
/// Чужие пути не трогаются молча: интерфейсу не нужно знать, где лежит
/// временная папка, он отдаёт всё, что документу больше не нужно, а файл
/// пользователя отсеивается здесь.
///
/// Занятый файл откладывается и удаляется при следующем вызове или на
/// выходе из приложения ([`retry_deferred_drafts`]). Свои чтения удалению не
/// мешают — `std::fs::File::open` (через него читает и `pdfium-render`) на
/// Windows разрешает удаление открытого файла. Мешает чужая программа,
/// открывшая файл без такого права: антивирус, проверяющий свежий файл, или
/// окно «Поделиться». Среди черновиков есть и версии документа **до**
/// цензуры, поэтому «не вышло — и ладно» здесь не годится.
pub fn discard_drafts(paths: &[PathBuf]) -> usize {
    discard_with(&scratch_root(), paths, deferred())
}

/// Последняя попытка удалить отложенное — когда приложение закрывается.
pub fn retry_deferred_drafts() -> usize {
    discard_drafts(&[])
}

fn discard_with(root: &Path, paths: &[PathBuf], later: &std::sync::Mutex<Vec<PathBuf>>) -> usize {
    let mut queue = std::mem::take(&mut *later.lock().unwrap_or_else(|e| e.into_inner()));
    queue.extend(paths.iter().cloned());
    let mut removed = 0;
    let mut busy = Vec::new();
    for path in queue {
        match discard_within(root, &path) {
            Discard::Removed => removed += 1,
            Discard::Missing => {}
            Discard::Refused => {
                // Для файла пользователя это обычное дело — он в истории
                // первым шагом. Поэтому не ошибка, а запись для отладки.
                log::debug!("не черновик, не удаляется: {}", path.display());
            }
            Discard::Busy => busy.push(path),
        }
    }
    if !busy.is_empty() {
        log::warn!("черновики заняты, удалим позже: {}", busy.len());
        let mut later = later.lock().unwrap_or_else(|e| e.into_inner());
        for path in busy {
            // Интерфейс может прислать тот же путь ещё раз — копить его незачем.
            if !later.contains(&path) {
                later.push(path);
            }
        }
    }
    removed
}

/// Убирает брошенные временные каталоги с меткой из [`SWEEP_TAGS`] — старше
/// `max_age` целиком.
///
/// Черновики живут, пока открыт документ, и удаляет их интерфейс. Но после
/// сбоя или снятой задачи удалять их некому, а среди них бывают и версии
/// документа до цензуры. Отсюда уборка при запуске.
///
/// Возраст каталога — по самому свежему, что в нём есть: время самого
/// каталога меняется, только когда в нём создают или удаляют файлы, а не
/// когда в них пишут. Сутки — с большим запасом: копия приложения, собранная
/// отдельно (разработка рядом с установленной), делит ту же папку, и её
/// открытый документ трогать нельзя.
///
/// Каталог, из которого этот запуск открывает файл (`opening` — аргументы
/// запуска), не трогается при любом возрасте. Файл из временной папки
/// открывают и двойным щелчком в проводнике, а уборка идёт сразу при старте:
/// она удалила бы его за секунду до того, как до него доберётся интерфейс.
/// Дальше срок ему продлевает само открытие ([`claim_scratch`]).
pub fn sweep_scratch(max_age: std::time::Duration, opening: &[PathBuf]) -> usize {
    // Уборку запускают при старте приложения, когда логгер уже поднят. Это
    // второй край, где разбираются накопленные при запуске проблемы: первый
    // — `set_resource_dir`, но он срабатывает не всегда.
    flush_startup_problems();
    sweep_within(&scratch_root(), max_age, std::time::SystemTime::now(), opening)
}

fn sweep_within(
    root: &Path,
    max_age: std::time::Duration,
    now: std::time::SystemTime,
    opening: &[PathBuf],
) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    // Сверяются канонические пути, по компонентам: аргумент запуска мог прийти
    // коротким именем 8.3 или через `..`.
    let opening: Vec<PathBuf> = opening
        .iter()
        .filter_map(|path| std::fs::canonicalize(path).ok())
        .collect();
    let mut removed = 0;
    for entry in entries.flatten() {
        let named_ours = entry
            .file_name()
            .to_str()
            .and_then(scratch_tag)
            .is_some_and(|tag| SWEEP_TAGS.contains(&tag));
        // `is_dir` у ссылки и точки соединения ложен: за ними не ходим.
        let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if !named_ours || !is_dir {
            continue;
        }
        let path = entry.path();
        let Some(newest) = newest_change(&path) else {
            continue;
        };
        let stale = now.duration_since(newest).is_ok_and(|age| age >= max_age);
        if !stale {
            continue;
        }
        let wanted = std::fs::canonicalize(&path)
            .is_ok_and(|dir| opening.iter().any(|file| file.starts_with(&dir)));
        // Занятый файл не удалится, и каталог останется до следующего раза.
        if !wanted && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Самое позднее время правки в дереве — без перехода по ссылкам.
fn newest_change(path: &Path) -> Option<std::time::SystemTime> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mut newest = meta.modified().ok()?;
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).ok()?.flatten() {
            // Не прочли время — считаем каталог свежим: удалять вслепую нельзя.
            let changed = newest_change(&entry.path())?;
            newest = newest.max(changed);
        }
    }
    Some(newest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(parse_page_ranges("1-3,5", 10).unwrap(), vec![1, 2, 3, 5]);
        assert_eq!(parse_page_ranges("8-", 10).unwrap(), vec![8, 9, 10]);
        assert_eq!(parse_page_ranges("3-1", 10).unwrap(), vec![1, 2, 3]);
        assert_eq!(parse_page_ranges("odd", 5).unwrap(), vec![1, 3, 5]);
        assert_eq!(parse_page_ranges("", 3).unwrap(), vec![1, 2, 3]);
        assert_eq!(parse_page_ranges("last", 4).unwrap(), vec![4]);
        assert!(parse_page_ranges("99", 5).is_err());
    }

    #[test]
    fn contiguous() {
        assert_eq!(to_contiguous_ranges(&[1, 2, 3, 7, 8]), vec![(1, 3), (7, 8)]);
    }

    #[test]
    fn windows_device_names_are_renamed() {
        // Такое имя на диске не создаётся: Windows отдаёт ошибку ввода-вывода.
        for name in [
            "CON", "con", "Con", "PRN", "prn", "AUX", "aux", "NUL", "nul",
            "COM1", "com1", "COM9", "LPT1", "lpt1", "LPT9",
        ] {
            let cleaned = sanitize_file_stem(name);
            assert!(
                cleaned.starts_with('_'),
                "«{name}» должно быть переименовано, а получилось «{cleaned}»"
            );
            assert!(
                !is_reserved_device_name(&cleaned),
                "«{cleaned}» всё ещё зарезервировано"
            );
        }

        // Расширение не спасает: Windows смотрит на имя до точки.
        assert_eq!(sanitize_file_stem("CON.txt"), "_CON.txt");
        assert_eq!(sanitize_file_stem("lpt1.pdf"), "_lpt1.pdf");
        assert_eq!(sanitize_file_stem("CON."), "_CON");

        // Похожие имена — обычные: зарезервированы только ровно эти.
        assert_eq!(sanitize_file_stem("CONSOL"), "CONSOL");
        assert_eq!(sanitize_file_stem("COM0"), "COM0");
        assert_eq!(sanitize_file_stem("COM10"), "COM10");
        assert_eq!(sanitize_file_stem("договор"), "договор");
    }

    /// Песочница для уборки: свой корень вместо `%TEMP%\marinpdf`, а рядом с
    /// ним — «чужое». Настоящая временная папка в этих тестах не трогается.
    struct Sandbox {
        base: PathBuf,
        root: PathBuf,
    }

    impl Sandbox {
        fn new(name: &str) -> Self {
            let base = std::env::temp_dir()
                .join(format!("marinpdf-cleanup-{name}-{}", uuid::Uuid::new_v4().simple()));
            let root = base.join("marinpdf");
            std::fs::create_dir_all(&root).unwrap();
            Self { base, root }
        }

        /// Каталог того же вида, что даёт `scratch_dir`.
        fn scratch(&self, tag: &str) -> PathBuf {
            let dir = self.root.join(format!("{tag}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn file(path: PathBuf) -> PathBuf {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"%PDF-1.7\n").unwrap();
            path
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    #[test]
    fn scratch_directories_are_recognised_by_name() {
        let made = scratch_dir("проверка").unwrap();
        let name = made.file_name().unwrap().to_str().unwrap().to_string();
        std::fs::remove_dir(&made).unwrap();
        assert_eq!(scratch_tag(&name), Some("проверка"), "{name}");

        let id = uuid::Uuid::new_v4();
        assert_eq!(scratch_tag(&format!("ocr-images-{id}")), Some("ocr-images"));
        // Без метки, без uuid, с uuid без дефисов — не наше.
        assert_eq!(scratch_tag(&id.to_string()), None);
        assert_eq!(scratch_tag(&format!("-{id}")), None);
        assert_eq!(scratch_tag("profile"), None);
        assert_eq!(scratch_tag(&format!("edit-{}", id.simple())), None);
        assert_eq!(scratch_tag(&format!("edit-{id}.pdf")), None);
    }

    #[test]
    fn nothing_outside_a_scratch_directory_is_discarded() {
        let sandbox = Sandbox::new("refuse");

        // Файл пользователя — он лежит в истории правок первым шагом.
        let user = Sandbox::file(sandbox.base.join("Мои документы").join("договор.pdf"));
        assert_eq!(discard_within(&sandbox.root, &user), Discard::Refused);

        // Строкой этот путь начинается так же, как корень, а компонентами — нет.
        let lookalike = Sandbox::file(
            sandbox
                .base
                .join("marinpdf-чужое")
                .join(format!("edit-{}", uuid::Uuid::new_v4()))
                .join("документ.pdf"),
        );
        assert_eq!(discard_within(&sandbox.root, &lookalike), Discard::Refused);

        // Выход наверх через `..` из настоящего каталога черновика.
        let escape = sandbox
            .scratch("edit")
            .join("..")
            .join("..")
            .join("Мои документы")
            .join("договор.pdf");
        assert_eq!(discard_within(&sandbox.root, &escape), Discard::Refused);

        // В самой временной папке, но не в каталоге черновика.
        let loose = Sandbox::file(sandbox.root.join("лежит-в-корне.pdf"));
        assert_eq!(discard_within(&sandbox.root, &loose), Discard::Refused);
        let profile = Sandbox::file(sandbox.root.join("profile").join("Cookies"));
        assert_eq!(discard_within(&sandbox.root, &profile), Discard::Refused);
        // Наш каталог, но не черновик: книга, которую собрал модуль прежней
        // версии.
        let book = Sandbox::file(sandbox.scratch("module").join("собрано.pdf"));
        assert_eq!(discard_within(&sandbox.root, &book), Discard::Refused);

        // Каталоги не удаляются — ни черновика, ни сам корень.
        let directory = sandbox.scratch("edit");
        assert_eq!(discard_within(&sandbox.root, &directory), Discard::Refused);
        assert_eq!(discard_within(&sandbox.root, &sandbox.root), Discard::Refused);

        for kept in [&user, &lookalike, &loose, &profile, &book] {
            assert!(kept.is_file(), "удалён чужой файл {}", kept.display());
        }
        assert!(directory.is_dir());
        assert!(sandbox.root.is_dir());
    }

    #[test]
    fn a_draft_goes_together_with_its_empty_directory() {
        let sandbox = Sandbox::new("remove");

        let dir = sandbox.scratch("edit");
        let draft = Sandbox::file(dir.join("документ.pdf"));
        assert_eq!(discard_within(&sandbox.root, &draft), Discard::Removed);
        assert!(!draft.exists());
        assert!(!dir.exists(), "пустой каталог черновика остался");
        assert!(sandbox.root.is_dir(), "корень удалять нельзя");

        // Сосед в том же каталоге держит каталог на месте.
        let shared = sandbox.scratch("converted");
        let first = Sandbox::file(shared.join("вложено").join("первый.pdf"));
        let second = Sandbox::file(shared.join("второй.pdf"));
        assert_eq!(discard_within(&sandbox.root, &first), Discard::Removed);
        assert!(!shared.join("вложено").exists());
        assert!(second.is_file());

        // Правка, которая так и не записала файл, оставила пустой каталог.
        let empty = sandbox.scratch("edit");
        assert_eq!(discard_within(&sandbox.root, &empty.join("нет.pdf")), Discard::Missing);
        assert!(!empty.exists());
    }

    #[test]
    fn a_file_anywhere_in_the_scratch_folder_is_recognised_as_temporary() {
        let sandbox = Sandbox::new("place");

        // Скан, сохранённый туда, куда указывал диалог. Метка значения не
        // имеет: и черновик, и файл в корне, и каталог без uuid человеку
        // одинаково недоступны.
        let scan = Sandbox::file(sandbox.scratch("scan").join("скан.pdf"));
        let draft = Sandbox::file(sandbox.scratch("edit").join("договор.pdf"));
        let loose = Sandbox::file(sandbox.root.join("лежит-в-корне.pdf"));
        let nested = Sandbox::file(sandbox.root.join("profile").join("вложено").join("x.pdf"));
        for temporary in [&scan, &draft, &loose, &nested] {
            assert!(in_scratch_within(&sandbox.root, temporary), "{}", temporary.display());
        }
        // Путь с `..`, который всё равно ведёт внутрь.
        let roundabout = sandbox.root.join("profile").join("..").join("лежит-в-корне.pdf");
        assert!(in_scratch_within(&sandbox.root, &roundabout));

        // Файл пользователя, похожий по строке каталог, выход через `..`.
        let user = Sandbox::file(sandbox.base.join("Мои документы").join("договор.pdf"));
        let lookalike = Sandbox::file(sandbox.base.join("marinpdf-чужое").join("собрано.pdf"));
        let escape = sandbox.scratch("scan").join("..").join("..").join("Мои документы").join("договор.pdf");
        for own in [&user, &lookalike, &escape] {
            assert!(!in_scratch_within(&sandbox.root, own), "{}", own.display());
        }
        // Сама папка — не файл в ней; несуществующего файла нет нигде.
        assert!(!in_scratch_within(&sandbox.root, &sandbox.root));
        assert!(!in_scratch_within(&sandbox.root, &sandbox.root.join("нет.pdf")));
        // Временной папки нет вовсе.
        assert!(!in_scratch_within(&sandbox.base.join("нет-такой"), &user));

        // И настоящая временная папка — та, куда пишет `scratch_dir`.
        let real = scratch_dir("проверка").unwrap();
        let file = Sandbox::file(real.join("собрано.pdf"));
        let found = claim_scratch(&file);
        std::fs::remove_dir_all(&real).unwrap();
        assert!(found, "{}", file.display());
    }

    #[test]
    fn a_save_is_not_suggested_into_the_scratch_folder() {
        let sandbox = Sandbox::new("suggest");
        let documents = sandbox.base.join("Документы");
        std::fs::create_dir_all(&documents).unwrap();

        // Снимок сканера: предлагается в «Документах», с тем же именем — а не
        // «скан (2).pdf», как вышло бы рядом с ним самим.
        let scan = Sandbox::file(sandbox.scratch("scan").join("скан.pdf"));
        let suggested = suggest_within(&sandbox.root, &scan, "", "pdf", Some(documents.as_path()));
        assert_eq!(suggested, documents.join("скан.pdf"));
        // Занятое имя обходится уже в новой папке.
        Sandbox::file(documents.join("скан.pdf"));
        let suggested = suggest_within(&sandbox.root, &scan, "", "pdf", Some(documents.as_path()));
        assert_eq!(suggested, documents.join("скан (2).pdf"));
        // Суффикс инструмента сохраняется: черновик правки, который сжимают.
        let draft = Sandbox::file(sandbox.scratch("edit").join("отчёт.pdf"));
        let suggested = suggest_within(&sandbox.root, &draft, "сжато", "pdf", Some(documents.as_path()));
        assert_eq!(suggested, documents.join("отчёт_сжато.pdf"));

        // «Документов» нет — одно имя, без каталога: диалог откроется там, где
        // сохраняли в последний раз, но не во временной папке.
        let missing = sandbox.base.join("нет-такой");
        let suggested = suggest_within(&sandbox.root, &scan, "", "pdf", Some(missing.as_path()));
        assert_eq!(suggested, PathBuf::from("скан.pdf"));
        assert_eq!(suggest_within(&sandbox.root, &scan, "", "pdf", None), PathBuf::from("скан.pdf"));

        // Файл пользователя — как раньше, рядом с ним.
        let user = Sandbox::file(sandbox.base.join("Мои документы").join("договор.pdf"));
        let suggested = suggest_within(&sandbox.root, &user, "копия", "pdf", Some(documents.as_path()));
        assert_eq!(suggested, user.with_file_name("договор_копия.pdf"));
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_out_of_the_scratch_directory_is_not_followed() {
        let sandbox = Sandbox::new("junction");
        let outside = Sandbox::file(sandbox.base.join("outside").join("keep.pdf"));
        let link = sandbox.root.join(format!("edit-{}", uuid::Uuid::new_v4()));
        // Точку соединения создают без прав администратора — в отличие от
        // символической ссылки, которой нужен режим разработчика.
        let made = Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(outside.parent().unwrap())
            .output()
            .is_ok_and(|out| out.status.success());
        if !made {
            eprintln!("точку соединения создать не удалось — проверка пропущена");
            return;
        }
        assert_eq!(discard_within(&sandbox.root, &link.join("keep.pdf")), Discard::Refused);
        assert!(outside.is_file());
        // На деле файл лежит снаружи — и временным не считается.
        assert!(!in_scratch_within(&sandbox.root, &link.join("keep.pdf")));

        // И уборка при запуске за точку соединения не ходит.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3 * 86_400);
        sweep_within(&sandbox.root, std::time::Duration::from_secs(86_400), later, &[]);
        assert!(outside.is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_busy_draft_is_removed_on_the_next_attempt() {
        use std::os::windows::fs::OpenOptionsExt;

        let sandbox = Sandbox::new("busy");
        let draft = Sandbox::file(sandbox.scratch("edit").join("рисуется.pdf"));
        let later = std::sync::Mutex::new(Vec::new());

        // Чужая программа держит файл: чтение и запись соседям можно,
        // удаление — нет (FILE_SHARE_READ | FILE_SHARE_WRITE).
        let hold = std::fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2).open(&draft).unwrap();
        assert_eq!(discard_with(&sandbox.root, &[draft.clone()], &later), 0);
        assert_eq!(*later.lock().unwrap(), vec![draft.clone()]);
        // Повторно присланный путь не копится.
        assert_eq!(discard_with(&sandbox.root, &[draft.clone()], &later), 0);
        assert_eq!(later.lock().unwrap().len(), 1);

        drop(hold);
        assert_eq!(discard_with(&sandbox.root, &[], &later), 1);
        assert!(later.lock().unwrap().is_empty());
        assert!(!draft.exists());
    }

    #[test]
    fn the_startup_sweep_takes_only_stale_scratch_directories() {
        let sandbox = Sandbox::new("sweep");
        let day = std::time::Duration::from_secs(86_400);
        let now = std::time::SystemTime::now();
        // Вместо старых файлов — часы, переведённые вперёд.
        let later = now + 2 * day;

        let stale = sandbox.scratch("redact");
        Sandbox::file(stale.join("до-цензуры.pdf"));

        // Свежее внутри — значит, каталогом ещё пользуются, хотя сам он старый.
        let busy = sandbox.scratch("translate");
        Sandbox::file(busy.join("старое.pdf"));
        let fresh = Sandbox::file(busy.join("вложено").join("пишется.pdf"));
        std::fs::OpenOptions::new()
            .write(true)
            .open(&fresh)
            .unwrap()
            .set_modified(later)
            .unwrap();

        // Старое, но не наше или не черновик: книга модуля прежней версии,
        // незнакомая метка, профиль без uuid, файл в корне.
        let book = Sandbox::file(sandbox.scratch("module").join("собрано.pdf"));
        let unknown = Sandbox::file(sandbox.scratch("что-то-новое").join("итог.pdf"));
        let profile = Sandbox::file(sandbox.root.join("profile").join("Cookies"));
        let loose = Sandbox::file(sandbox.root.join("лежит-в-корне.pdf"));

        assert_eq!(sweep_within(&sandbox.root, day, now, &[]), 0, "свежее не трогается");
        assert!(stale.is_dir());

        assert_eq!(sweep_within(&sandbox.root, day, later, &[]), 1);
        assert!(!stale.exists());
        for kept in [&fresh, &book, &unknown, &profile, &loose] {
            assert!(kept.is_file(), "уборка удалила {}", kept.display());
        }
    }

    #[test]
    fn a_file_opened_in_a_tab_gets_its_day_from_the_opening() {
        let sandbox = Sandbox::new("claim");
        let day = std::time::Duration::from_secs(86_400);
        let hour = std::time::Duration::from_secs(3_600);
        let now = std::time::SystemTime::now();

        // Два черновика одного возраста; один из них потом открыли вкладкой.
        let opened = sandbox.scratch("edit");
        let draft = Sandbox::file(opened.join("правка.pdf"));
        let forgotten = sandbox.scratch("edit");
        Sandbox::file(forgotten.join("правка.pdf"));
        // Файл пользователя: открытие не должно трогать его время правки.
        let user = Sandbox::file(sandbox.base.join("Мои документы").join("книга.pdf"));
        let user_time = std::fs::metadata(&user).unwrap().modified().unwrap();

        // Через полдня вкладка встала на черновик — его сутки начались заново.
        assert!(claim_within(&sandbox.root, &draft, now + day / 2));
        assert!(!claim_within(&sandbox.root, &user, now + day / 2));
        assert_eq!(std::fs::metadata(&user).unwrap().modified().unwrap(), user_time);

        // Сутки с создания: забытый ушёл, открытый на месте.
        assert_eq!(sweep_within(&sandbox.root, day, now + day + hour, &[]), 1);
        assert!(!forgotten.exists());
        assert!(draft.is_file());

        // Сутки с открытия: за час до них каталог на месте, через час — нет.
        assert_eq!(sweep_within(&sandbox.root, day, now + day + day / 2 - hour, &[]), 0);
        assert_eq!(sweep_within(&sandbox.root, day, now + day + day / 2 + hour, &[]), 1);
        assert!(!opened.exists());
        assert!(user.is_file());
    }

    #[test]
    fn the_directory_the_app_is_launched_to_open_is_left_alone() {
        let sandbox = Sandbox::new("opening");
        let day = std::time::Duration::from_secs(86_400);
        let later = std::time::SystemTime::now() + 30 * day;

        let wanted = sandbox.scratch("edit");
        let draft = Sandbox::file(wanted.join("правка.pdf"));
        let scan = sandbox.scratch("scan");
        let page = Sandbox::file(scan.join("вложено").join("лист.pdf"));
        let other = sandbox.scratch("edit");
        Sandbox::file(other.join("правка.pdf"));

        // Аргумент запуска приходит в любом виде — здесь через `..`. И среди
        // аргументов бывает несуществующее.
        let roundabout = other.join("..").join(wanted.file_name().unwrap()).join("правка.pdf");
        let opening = [roundabout, page.clone(), sandbox.base.join("нет.pdf")];
        assert_eq!(sweep_within(&sandbox.root, day, later, &opening), 1);
        assert!(draft.is_file());
        assert!(page.is_file());
        assert!(!other.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_file_another_program_is_reading_is_still_claimed() {
        use std::os::windows::fs::OpenOptionsExt;

        let sandbox = Sandbox::new("held");
        let draft = Sandbox::file(sandbox.scratch("edit").join("правка.pdf"));
        let opened = std::time::SystemTime::now() + std::time::Duration::from_secs(6 * 86_400);

        // Читалка держит файл и пускает соседей только читать
        // (FILE_SHARE_READ). На запись его сейчас не открыть — поэтому
        // продление записи и не просит.
        let hold = std::fs::OpenOptions::new().read(true).share_mode(0x1).open(&draft).unwrap();
        assert!(std::fs::OpenOptions::new().write(true).open(&draft).is_err());
        assert!(claim_within(&sandbox.root, &draft, opened));
        drop(hold);

        // NTFS хранит время с точностью до 100 нс — сверяем с запасом.
        let modified = std::fs::metadata(&draft).unwrap().modified().unwrap();
        let gap = opened.duration_since(modified).unwrap_or_else(|error| error.duration());
        assert!(gap < std::time::Duration::from_millis(1), "время правки не продлено: {gap:?}");
    }

    /// Песочница для записи: отдельный каталог, настоящие файлы не трогаем.
    fn write_sandbox(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("marinpdf-write-{name}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Неудачная запись оставляет прежний файл целым.
    ///
    /// Это и есть смысл записи через временный файл: человек не должен
    /// остаться с обрезанным документом из-за того, что диск кончился на
    /// середине.
    #[test]
    fn a_failed_write_leaves_the_previous_file_intact() {
        let dir = write_sandbox("failed");
        let target = dir.join("договор.pdf");
        std::fs::write(&target, "прежнее содержимое".as_bytes()).unwrap();

        let error = write_via_temp(&target, |_temp| -> AppResult<()> {
            Err(AppError::msg("диск кончился"))
        })
        .unwrap_err();
        assert!(error.to_string().contains("диск кончился"), "{error}");

        assert_eq!(
            std::fs::read(&target).unwrap(),
            "прежнее содержимое".as_bytes(),
            "прежний файл должен остаться целым"
        );
        // Временного файла после неудачи тоже не остаётся.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name != "договор.pdf")
            .collect();
        assert!(leftovers.is_empty(), "остались временные файлы: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Успешная запись заменяет файл целиком и не оставляет мусора.
    #[test]
    fn a_successful_write_replaces_the_file() {
        let dir = write_sandbox("ok");
        let target = dir.join("договор.pdf");
        std::fs::write(&target, "прежнее содержимое".as_bytes()).unwrap();

        write_via_temp(&target, |temp| {
            std::fs::write(temp, "новое содержимое".as_bytes())?;
            Ok(())
        })
        .unwrap();

        assert_eq!(
            std::fs::read(&target).unwrap(),
            "новое содержимое".as_bytes()
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name != "договор.pdf")
            .collect();
        assert!(leftovers.is_empty(), "остались временные файлы: {leftovers:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Копирование через временный файл: цель не обрезается, пока копия не
    /// готова.
    #[test]
    fn a_copy_does_not_truncate_the_target() {
        let dir = write_sandbox("copy");
        let from = dir.join("источник.pdf");
        let to = dir.join("копия.pdf");
        std::fs::write(&from, "содержимое источника".as_bytes()).unwrap();
        std::fs::write(&to, "прежняя копия".as_bytes()).unwrap();

        copy_atomic(&from, &to).unwrap();

        assert_eq!(
            std::fs::read(&to).unwrap(),
            "содержимое источника".as_bytes()
        );
        assert_eq!(
            std::fs::read(&from).unwrap(),
            "содержимое источника".as_bytes()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
