//! Загрузка моделей с Hugging Face.
//!
//! Вынесено из `nmt` целиком: тот же код понадобился каталогу, а второй
//! экземпляр загрузчика разошёлся бы с первым на первой же правке.
//!
//! ## Почему во временный файл
//!
//! Оборванная на середине загрузка иначе оставляет обрубок, который выглядит
//! как готовая модель: файл есть, размер правдоподобный, проверка «файлы на
//! месте» проходит. Падает это уже при первом запуске модели, и виноватым
//! выглядит движок, а не сеть.
//!
//! Временное имя — полное имя файла плюс `.part`, а не замена расширения:
//! `tokenizer.json` и `tokenizer.model` иначе писали бы в один и тот же
//! `tokenizer.part`.
//!
//! ## Докачка
//!
//! Обрубок не выбрасывается: следующая загрузка просит у сервера остаток
//! заголовком `Range: bytes=N-`. Модель в сотню мегабайт на медленном канале
//! рвётся чаще, чем хотелось бы, и начинать её каждый раз с нуля — значит не
//! докачать её никогда.
//!
//! Сервер вправе проигнорировать `Range` и прислать файл целиком с кодом 200 —
//! тогда обрубок переписывается с начала. Код 206 принимается только вместе с
//! `Content-Range`, начинающимся ровно там, где кончился обрубок: иначе
//! склеились бы куски разных версий файла. Код 416 значит, что докачивать
//! нечего — или обрубок испорчен; это решает сверка размера.
//!
//! ## Место на диске проверяется до начала
//!
//! Нехватка места посреди загрузки — худший из исходов: полчаса скачивания и
//! обрубок, занявший последнее свободное место на системном диске. Поэтому
//! [`ensure_room`] требует свободного места с запасом в десятую часть сверх
//! недостающего объёма, и отказ приходит до первого байта.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{AppError, AppResult};

/// Полчаса на файл: модель в сотню мегабайт на медленном канале скачивается
/// дольше любого разумного таймаута по умолчанию.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1800);

/// Запас свободного места сверх объёма загрузки.
///
/// Десятая часть: файловой системе нужны кластеры под служебные данные, а
/// системному диску — место под подкачку и обновления. Заполнить его до
/// последнего байта ради модели — сломать машину.
pub const ROOM_MARGIN: f64 = 0.10;

fn client() -> AppResult<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|error| AppError::msg(format!("Не удалось создать HTTP-клиент: {error}")))
}

/// Адрес файла модели.
///
/// Без зеркала — обычная раскладка Hugging Face. С зеркалом файлы берутся из
/// `{base}/{repo}/{файл}`: тот же путь, что и у Hugging Face, но внутри
/// периметра. Одинаковая раскладка нужна, чтобы зеркало делалось простым
/// копированием, а не переименованием файлов.
fn url(base: Option<&str>, repo: &str, file: &str) -> String {
    match base {
        Some(base) => format!("{}/{repo}/{file}", base.trim_end_matches('/')),
        None => format!("https://huggingface.co/{repo}/resolve/main/{file}"),
    }
}

/// Временный файл для `file`: полное имя плюс `.part`.
fn part_path(destination: &Path) -> PathBuf {
    let mut name = destination
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    destination.with_file_name(name)
}

/// Сколько нужно свободного места, чтобы докачать `missing` байт.
pub fn room_needed(missing: u64) -> u64 {
    missing + (missing as f64 * ROOM_MARGIN).ceil() as u64
}

/// Отказывает, если на диске не хватит места под загрузку с запасом.
pub fn ensure_room(missing: u64, free: u64) -> AppResult<()> {
    let needed = room_needed(missing);
    if needed > free {
        return Err(AppError::msg(format!(
            "На диске не хватит места: нужно {} МБ с запасом, свободно {} МБ. \
             Освободите место или выберите для моделей другую папку.",
            needed.div_ceil(1024 * 1024),
            free / (1024 * 1024)
        )));
    }
    Ok(())
}

/// Скачивает недостающие файлы модели, сообщая о ходе загрузки.
///
/// Уже лежащие на месте файлы пропускаются, обрубки докачиваются.
///
/// `files` — путь файла и его ожидаемый объём в байтах. Объём берётся из
/// каталога, а не из запроса `HEAD`: некоторые зеркала его не отдают, и без
/// известного объёма полоса загрузки не знает, сколько ещё ждать, — а человек
/// видит пустую полосу и решает, что загрузка зависла.
///
/// `expected_total` — весь объём модели, каким его знает каталог. Он нужен
/// тогда, когда сервер не сказал ни про один файл: без него полоса не знает
/// знаменателя и стоит на нуле до самого конца загрузки.
pub fn fetch(
    base: Option<&str>,
    repo: &str,
    files: &[(&str, u64)],
    dir: &Path,
    expected_total: u64,
    mut progress: impl FnMut(u64, u64),
) -> AppResult<()> {
    let client = client()?;

    // Сначала общий объём и уже скачанное — иначе полоса загрузки дёргается:
    // каждый новый файл сбрасывал бы её в начало, а докачка начиналась бы с
    // нуля процентов.
    let mut pending: Vec<(&str, u64)> = Vec::new();
    let mut done = 0u64;
    // Сколько в точности известно о длинах файлов и есть ли файлы без длины.
    let mut known = 0u64;
    let mut unknown = false;
    for (file, expected) in files {
        let destination = dir.join(file);
        if destination.is_file() {
            // Готовый файл — его объём и есть его доля в модели: и в «уже
            // скачано», и в общем объёме.
            let size = std::fs::metadata(&destination).map(|meta| meta.len()).unwrap_or(0);
            done += size;
            known += size;
            continue;
        }
        let length = client
            .head(url(base, repo, file))
            .send()
            .ok()
            .and_then(|response| response.content_length())
            .filter(|size| *size > 0)
            .unwrap_or(*expected);
        // Обрубок засчитывается сразу — докачка продолжает полосу, а не
        // начинает её с нуля. Длиннее файла он быть не может, а если
        // оказался, это решит сверка размера в конце.
        let part = std::fs::metadata(part_path(&destination))
            .map(|meta| meta.len())
            .unwrap_or(0);
        done += if length > 0 { part.min(length) } else { part };
        pending.push((file, length));
        if length > 0 {
            known += length;
        } else {
            unknown = true;
        }
    }

    let total = total_size(known, unknown, expected_total);
    progress(done.min(total), total);

    for (file, expected) in pending {
        let destination = dir.join(file);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let address = url(base, repo, file);
        fetch_one(&client, &address, &destination, expected, &mut done, &mut |now| {
            progress(now.min(total), total)
        })?;
    }

    Ok(())
}

/// Какой объём считать общим для полосы загрузки.
/// Сервер сообщает длину файла не всегда: `HEAD` может остаться без ответа,
/// а зеркало может молча отдать файл целиком без заголовка. Тогда известна
/// только часть модели, и полоса делит «скачанное» на «весь объём» — либо
/// рисует больше ста процентов, либо не доходит до конца.
///
/// Каталог знает объём модели целиком: он и становится знаменателем, когда
/// сервер молчит. Когда сервер ответил по всем файлам, верим серверу: его
/// числа точнее округления из каталога.
fn total_size(known: u64, unknown: bool, expected: u64) -> u64 {
    match (unknown, known > 0) {
        // хоть один файл без длины — верим каталогу, если он знает больше
        (true, _) if expected > known => expected,
        // длины известны у всех файлов — верим им
        (false, true) => known,
        // иначе — сколько есть
        _ if known > 0 => known,
        _ => expected,
    }
}

/// Как часто сообщать о ходе загрузки.
///
/// Событий много — по одному на каждые 256 КБ, — поэтому шлём не чаще одного
/// на процент: интерфейс всё равно не перерисовывается быстрее, а очередь
/// событий забивается на раз.
///
/// Но процент — производная от объёма, а объём сервер сообщает не всегда.
/// Когда объём неизвестен, процент не меняется никогда, и фильтр съедает все
/// события: полоса стоит на нуле, пока модель качается. Второе условие
/// спасает — объём заметно вырос, тоже повод сообщить.
#[derive(Debug, Default)]
pub struct Ticker {
    percent: u64,
    bytes: u64,
}

impl Ticker {
    pub fn new() -> Self {
        Self {
            percent: u64::MAX,
            bytes: 0,
        }
    }

    /// Стоит ли слать событие с этими числами.
    pub fn changed(&mut self, done: u64, total: u64) -> bool {
        let percent = if total == 0 { 0 } else { done * 100 / total };
        let grown = done.saturating_sub(self.bytes) >= 256 * 1024;
        if percent == self.percent && !grown {
            return false;
        }
        self.percent = percent;
        self.bytes = done;
        true
    }
}

/// Скачивает один файл по прямому адресу — для обновления своих моделей.
///
/// Докачки здесь нет намеренно: обновление начинается ровно потому, что файл
/// на сервере **другой**, и дописывать новый хвост к старому обрубку значило
/// бы собрать из двух версий одну нерабочую.
///
/// Возвращает заголовки ответа: по ним запоминается подпись сервера, чтобы
/// следующая проверка знала, с чем сравнивать.
pub fn fetch_url(
    url: &str,
    destination: &Path,
    mut progress: impl FnMut(u64, u64),
) -> AppResult<reqwest::header::HeaderMap> {
    let client = client()?;
    let mut response = client
        .get(url)
        .send()
        .map_err(|error| AppError::msg(format!("Не удалось скачать обновление: {error}")))?;
    if !response.status().is_success() {
        return Err(AppError::msg(format!(
            "Источник обновлений ответил {}",
            response.status()
        )));
    }

    let total = response.content_length().unwrap_or(0);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
        if total > 0 {
            ensure_room(total, crate::ai::hardware::free_space(parent))?;
        }
    }

    let headers = response.headers().clone();
    let mut sink = std::fs::File::create(destination)?;
    let mut buffer = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    progress(0, total);
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| AppError::msg(format!("Обрыв загрузки обновления: {error}")))?;
        if read == 0 {
            break;
        }
        sink.write_all(&buffer[..read])?;
        done += read as u64;
        progress(done, total.max(done));
    }
    sink.flush()?;
    Ok(headers)
}

/// Одна попытка скачать файл, с докачкой обрубка, если он есть.
fn fetch_one(
    client: &reqwest::blocking::Client,
    address: &str,
    destination: &Path,
    expected: u64,
    done: &mut u64,
    report: &mut dyn FnMut(u64),
) -> AppResult<()> {
    let name = destination
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let temporary = part_path(destination);
    let already = std::fs::metadata(&temporary).map(|m| m.len()).unwrap_or(0);

    let mut request = client.get(address);
    if already > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={already}-"));
    }
    let mut response = request
        .send()
        .map_err(|error| AppError::msg(format!("Не удалось скачать {name}: {error}")))?;

    let status = response.status().as_u16();
    let content_range = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);

    let resume = match resume_decision(status, already, content_range.as_deref()) {
        Resume::Append => true,
        Resume::Restart => {
            // Обрубок уже засчитан в ходе загрузки, а теперь пойдёт в дело
            // заново. Не вычесть его — и полоса дойдёт до конца раньше файла.
            *done = done.saturating_sub(already);
            report(*done);
            false
        }
        Resume::AlreadyWhole => {
            // Обрубок и есть весь файл — оборвалось ровно перед переименованием.
            return finish(&temporary, destination, expected, &name);
        }
        Resume::Refused(206) => {
            // Кусок не с того места: файл на сервере сменился. Обрубок
            // бесполезен, и повторная попытка получила бы то же самое —
            // сбрасываем, чтобы следующая начала с нуля.
            let _ = std::fs::remove_file(&temporary);
            return Err(AppError::msg(format!(
                "Файл {name} на сервере сменился посреди загрузки — нажмите «Скачать» ещё раз"
            )));
        }
        Resume::Refused(code) => {
            return Err(AppError::msg(format!(
                "Сервер моделей ответил {code} на файл {name}"
            )));
        }
    };

    let mut sink = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resume)
        .truncate(!resume)
        .open(&temporary)?;

    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|error| AppError::msg(format!("Обрыв загрузки {name}: {error}")))?;
        if read == 0 {
            break;
        }
        sink.write_all(&buffer[..read])?;
        *done += read as u64;
        report(*done);
    }
    sink.flush()?;
    drop(sink);

    finish(&temporary, destination, expected, &name)
}

/// Сверяет размер и переименовывает обрубок в готовый файл.
fn finish(temporary: &Path, destination: &Path, expected: u64, name: &str) -> AppResult<()> {
    let actual = std::fs::metadata(temporary).map(|m| m.len()).unwrap_or(0);
    // Размер неизвестен (сервер не сказал) — сверять не с чем, верим потоку.
    if expected > 0 && actual != expected {
        // Испорченный обрубок стираем: иначе следующая попытка снова стала
        // бы докачивать его и снова получила бы не тот размер.
        let _ = std::fs::remove_file(temporary);
        return Err(AppError::msg(format!(
            "Файл {name} скачался не целиком: {actual} байт вместо {expected}. \
             Нажмите «Скачать» ещё раз."
        )));
    }
    std::fs::rename(temporary, destination)?;
    Ok(())
}

/// Что делать с ответом на запрос, возможно, с `Range`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resume {
    /// Сервер прислал ровно остаток — дописываем в обрубок.
    Append,
    /// Прислал файл целиком — обрубок переписывается с начала.
    Restart,
    /// Докачивать нечего: обрубок уже весь файл.
    AlreadyWhole,
    /// Ошибка сервера — с этим кодом.
    Refused(u16),
}

fn resume_decision(status: u16, already: u64, content_range: Option<&str>) -> Resume {
    match status {
        200 => Resume::Restart,
        206 if already > 0 => {
            // `Content-Range: bytes 1000-1999/2000`. Кусок обязан начинаться
            // ровно там, где кончился обрубок, — иначе файл на сервере
            // сменился, и склеились бы две разные версии.
            let start = content_range
                .and_then(|value| value.strip_prefix("bytes "))
                .and_then(|value| value.split('-').next())
                .and_then(|value| value.trim().parse::<u64>().ok());
            if start == Some(already) {
                Resume::Append
            } else {
                Resume::Refused(206)
            }
        }
        // 206 без обрубка — странно, но это весь файл с нуля.
        206 => Resume::Restart,
        416 if already > 0 => Resume::AlreadyWhole,
        code => Resume::Refused(code),
    }
}

/// Сколько уже лежит на диске из перечисленных файлов, включая обрубки.
pub fn installed_size(dir: &Path, files: &[&str]) -> u64 {
    files
        .iter()
        .map(|file| {
            let destination = dir.join(file);
            std::fs::metadata(&destination)
                .or_else(|_| std::fs::metadata(part_path(&destination)))
                .map(|meta| meta.len())
                .unwrap_or(0)
        })
        .sum()
}

/// Все ли файлы на месте.
pub fn is_complete(dir: &Path, files: &[&str]) -> bool {
    files.iter().all(|file| dir.join(file).is_file())
}

/// Есть ли следы начатой, но не доведённой загрузки.
pub fn is_partial(dir: &Path, files: &[&str]) -> bool {
    !is_complete(dir, files)
        && files.iter().any(|file| {
            let destination = dir.join(file);
            destination.is_file() || part_path(&destination).is_file()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_points_at_the_raw_file() {
        assert_eq!(
            url(None, "Xenova/opus-mt-en-ru", "onnx/encoder_model_quantized.onnx"),
            "https://huggingface.co/Xenova/opus-mt-en-ru/resolve/main/onnx/encoder_model_quantized.onnx"
        );
    }

    #[test]
    fn a_mirror_keeps_the_same_layout() {
        // Зеркало делается копированием папки, поэтому путь внутри тот же.
        assert_eq!(
            url(Some("https://mirror.corp/models/"), "Xenova/opus-mt-en-ru", "config.json"),
            "https://mirror.corp/models/Xenova/opus-mt-en-ru/config.json"
        );
    }

    #[test]
    fn a_part_file_keeps_the_whole_name() {
        // Замена расширения свела бы `tokenizer.json` и `tokenizer.model` в
        // один обрубок.
        let json = part_path(Path::new("m/tokenizer.json"));
        let model = part_path(Path::new("m/tokenizer.model"));
        assert_ne!(json, model);
        assert!(json.to_string_lossy().ends_with("tokenizer.json.part"));
    }

    #[test]
    fn half_a_model_is_neither_absent_nor_ready() {
        let dir = std::env::temp_dir().join("marinpdf-download-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("onnx")).unwrap();
        std::fs::write(dir.join("config.json"), b"{}").unwrap();

        let files = ["config.json", "onnx/model.onnx"];
        assert!(!is_complete(&dir, &files));
        assert!(is_partial(&dir, &files), "обрубок обязан опознаваться");

        std::fs::write(dir.join("onnx/model.onnx"), b"weights").unwrap();
        assert!(is_complete(&dir, &files));
        assert!(!is_partial(&dir, &files));
        assert_eq!(installed_size(&dir, &files), 2 + 7);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_lone_part_file_counts_as_a_started_download() {
        // Оборвалось на первом же файле: готовых нет, но обрубок есть — это
        // «докачать», а не «скачать с нуля», и прогресс должен это видеть.
        let dir = std::env::temp_dir().join("marinpdf-download-part");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json.part"), b"{\"a\"").unwrap();

        let files = ["config.json"];
        assert!(is_partial(&dir, &files));
        assert_eq!(installed_size(&dir, &files), 4);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_resumed_piece_must_start_where_the_part_ends() {
        assert_eq!(
            resume_decision(206, 1000, Some("bytes 1000-1999/2000")),
            Resume::Append
        );
        // Кусок с другого места — файл на сервере сменился. Склеивать нельзя.
        assert_eq!(
            resume_decision(206, 1000, Some("bytes 0-1999/2000")),
            Resume::Refused(206)
        );
        assert_eq!(resume_decision(206, 1000, None), Resume::Refused(206));
    }

    #[test]
    fn a_server_ignoring_range_restarts_the_file() {
        assert_eq!(resume_decision(200, 1000, None), Resume::Restart);
    }

    #[test]
    fn nothing_left_to_fetch_is_not_an_error() {
        assert_eq!(
            resume_decision(416, 2000, Some("bytes */2000")),
            Resume::AlreadyWhole
        );
        assert_eq!(resume_decision(404, 0, None), Resume::Refused(404));
    }

    #[test]
    fn a_wrong_size_is_refused_and_the_part_dropped() {
        let dir = std::env::temp_dir().join("marinpdf-download-size");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let destination = dir.join("model.onnx");
        std::fs::write(part_path(&destination), b"short").unwrap();

        let error = finish(&part_path(&destination), &destination, 100, "model.onnx")
            .unwrap_err()
            .to_string();
        assert!(error.contains("не целиком"), "{error}");
        assert!(!destination.exists(), "испорченный файл выдан за готовый");
        assert!(!part_path(&destination).exists(), "испорченный обрубок остался");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_disk_keeps_a_tenth_in_reserve() {
        let mb = 1024 * 1024;
        // Сто мегабайт с запасом — сто десять. Ровно сто свободных — мало.
        assert_eq!(room_needed(100 * mb), 110 * mb);
        assert!(ensure_room(100 * mb, 100 * mb).is_err());
        assert!(ensure_room(100 * mb, 110 * mb).is_ok());
    }

    #[test]
    fn a_silent_server_leaves_the_catalogue_with_the_denominator() {
        let mb = 1024 * 1024;
        // Сервер не сказал ни про один файл: знает только каталог. Без его
        // объёма полоса стояла бы на нуле до самого конца загрузки.
        assert_eq!(total_size(0, true, 118 * mb), 118 * mb);
        // Каталог знает меньше, чем известно по файлам, — верим файлам.
        assert_eq!(total_size(50 * mb, true, 10 * mb), 50 * mb);
    }

    #[test]
    fn the_catalogue_is_a_reserve_and_not_an_answer() {
        let mb = 1024 * 1024;
        // Длины известны у всех файлов: сервер ответил — верим ему, он точнее
        // округления из каталога.
        assert_eq!(total_size(112 * mb, false, 118 * mb), 112 * mb);
        // Файлов нет вовсе — остаётся объём из каталога.
        assert_eq!(total_size(0, false, 118 * mb), 118 * mb);
    }

    #[test]
    fn an_unknown_total_still_reports_the_bytes() {
        // Процент от неизвестного объёма не меняется никогда. Если бы фильтр
        // смотрел только на процент, полоса молчала бы до конца загрузки.
        let mut ticker = Ticker::new();
        assert!(ticker.changed(0, 0), "первое событие — всегда");
        assert!(!ticker.changed(1024, 0), "мелочь отправлять не надо");
        assert!(ticker.changed(512 * 1024, 0), "полмегабайта — уже весть");
    }

    #[test]
    fn a_known_total_reports_every_percent() {
        let mut ticker = Ticker::new();
        assert!(ticker.changed(0, 1000));
        // Пять байт из тысячи — тот же ноль процентов: событие не нужно.
        assert!(!ticker.changed(5, 1000), "тот же процент");
        // Двадцать байт — уже два процента, полоса должна поехать.
        assert!(ticker.changed(20, 1000), "новый процент");
    }
}
