//! Загрузка PDF через `lopdf` с предфильтрацией сырых байтов.
//!
//! ## Зачем
//!
//! Поток объектов (`/Type /ObjStm`) — это сжатый пакет объектов. `lopdf`
//! распаковывает такой поток целиком и разбирает его в `Object`, и каждый
//! `null` в массиве `/Nums` (дерево тегов доступности, `/ParentTree`) становится
//! отдельным элементом `Vec<Object>`. На сборнике тезисов (1007 страниц, 9 МБ
//! на диске) потоки объектов распаковываются в 198 МБ, а разбор превращает их
//! в 4,6 ГБ кучи: на машине с 6,9 ГБ это своп, зависание и падение приложения.
//! PDFium тот же файл открывает за 30 МБ — ему эти массивы не нужны.
//!
//! Отсюда приём: **вычистить гигантские массивы `/Nums` из сырых байтов потока
//! до того, как их увидит парсер**. Фильтр `lopdf` (`LoadOptions::filter`)
//! такого не умеет — он вызывается уже после разбора объектов потока, то есть
//! на пике памяти.
//!
//! ## Что именно делается
//!
//! 1. [`prepare_bytes`] проходит по сырым байтам файла и:
//!    * в обычных (несжатых) объектах заменяет массив `/Nums [...]` на пустой,
//!      добивая разницу пробелами, — длина файла не меняется, и все смещения
//!      таблицы перекрёстных ссылок остаются верными;
//!    * в потоках объектов распаковывает содержимое (с аварийным пределом
//!      [`MAX_SINGLE_STREAM_BYTES`]), чистит его и сжимает обратно, переписывая
//!      `/Length` и `/First` в словаре потока и дополняя объект пробелами до
//!      прежней длины.
//! 2. [`load_lopdf_optimized`] отдаёт `lopdf` уже очищенные байты и, если
//!    документ тяжёлый, снимает `/StructTreeRoot` вместе с осиротевшими
//!    объектами.
//!
//! ## Почему нельзя просто вырезать байты
//!
//! Внутри потока объектов смещения объектов в заголовке (`N` пар
//! `номер смещение`) отсчитываются от `/First` — начала тела. Если убрать кусок
//! из тела, все объекты после него сдвинутся, а записанные смещения останутся
//! прежними, и `lopdf` разберёт вместо объекта его обрезок. Поэтому
//! [`sanitize_objstm_raw_bytes`] пересчитывает смещения и длину заголовка, а
//! [`prepare_bytes`] сохраняет длину каждого объекта в файле: таблица
//! перекрёстных ссылок и `startxref` продолжают указывать туда же.

use std::io::{Read, Write};
use std::path::Path;

use lopdf::{Document, LoadOptions, Object};

use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Пороги
// ---------------------------------------------------------------------------

/// Аварийный предел распаковки одного потока, байт.
///
/// Это крайний предохранитель, а не рабочее ограничение: он ловит испорченный
/// или враждебный файл, поток которого распаковывается в бесконечность, и
/// возвращает понятную ошибку операции вместо зависшего процесса. Обычные
/// потоки объектов занимают единицы мегабайт.
pub const MAX_SINGLE_STREAM_BYTES: usize = 128 * 1024 * 1024;

/// Длина содержимого массива `/Nums`, с которой он считается раздутым, байт.
///
/// Ниже порога массив разбирается как есть: короткий `/Nums` — обычное дело
/// (нумерация страниц, небольшое дерево тегов), и терять его нельзя.
pub const NUMS_MAX_BYTES: usize = 4096;

/// Число элементов `null` и чисел в массиве `/Nums`, с которого он считается
/// раздутым.
pub const NUMS_MAX_ITEMS: usize = 256;

/// Документ, с которого снимается дерево тегов доступности, байт.
///
/// Считается по размеру файла и по суммарному распакованному объёму потоков
/// объектов: у тяжёлого документа именно дерево тегов ссылается на
/// гигантские `/ParentTree`, а для правки, печати, форм и вёрстки оно не
/// нужно.
pub const HEAVY_DOCUMENT_BYTES: u64 = 8 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Мелкие помощники разбора
// ---------------------------------------------------------------------------

/// Пробельный байт по правилам PDF (включая NUL).
fn is_whitespace(byte: u8) -> bool {
    matches!(byte, 0 | 9 | 10 | 12 | 13 | 32)
}

/// Разделитель: пробел или один из символов `()<>[]{}/%`.
fn is_delimiter(byte: u8) -> bool {
    is_whitespace(byte)
        || matches!(
            byte,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

/// Ищет подстроку в байтах.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Последнее вхождение подстроки.
fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

/// Ключ словаря в байтах: перед ним разделитель, после — тоже.
fn key_at(buf: &[u8], at: usize, key: &[u8]) -> bool {
    let before_ok = at == 0 || is_delimiter(buf[at - 1]);
    let after = at + key.len();
    let after_ok = after >= buf.len() || is_delimiter(buf[after]);
    before_ok && after_ok
}

/// Пропускает пробелы и комментарии `%…` до конца строки.
fn skip_blank(buf: &[u8], mut at: usize) -> usize {
    while at < buf.len() {
        match buf[at] {
            byte if is_whitespace(byte) => at += 1,
            b'%' => {
                while at < buf.len() && buf[at] != b'\n' && buf[at] != b'\r' {
                    at += 1;
                }
            }
            _ => break,
        }
    }
    at
}

/// Индекс открывающей скобки массива, следующего за ключом.
fn array_start(buf: &[u8], from: usize) -> Option<usize> {
    let at = skip_blank(buf, from);
    (buf.get(at) == Some(&b'[')).then_some(at)
}

/// Индекс байта сразу за парной закрывающей скобкой массива.
///
/// Скобки внутри строк `(…)`, шестнадцатеричных строк `<…>`, словарей
/// `<<…>>` и комментариев скобками массива не считаются — иначе одна строка с
/// квадратной скобкой сдвинула бы границу, и мы бы вырезали лишнее.
fn array_end(buf: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = open;
    while at < buf.len() {
        match buf[at] {
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            b'(' => at = literal_string_end(buf, at)?,
            b'<' => {
                at = if buf.get(at + 1) == Some(&b'<') {
                    dictionary_end(buf, at)?
                } else {
                    hex_string_end(buf, at)?
                };
                continue;
            }
            b'%' => {
                while at < buf.len() && buf[at] != b'\n' && buf[at] != b'\r' {
                    at += 1;
                }
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// Индекс байта сразу за закрывающей скобкой строки `(…)`.
fn literal_string_end(buf: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = open;
    while at < buf.len() {
        match buf[at] {
            // Экранированный символ: вместе с обратной чертой пропускаем два
            // байта, чтобы `\(` не открывал вложенную строку.
            b'\\' => {
                at += 2;
                continue;
            }
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// Индекс байта сразу за `>>` словаря, начатого с `<<`.
fn dictionary_end(buf: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut at = open;
    while at + 1 < buf.len() {
        match (buf[at], buf[at + 1]) {
            (b'<', b'<') => {
                depth += 1;
                at += 2;
                continue;
            }
            (b'>', b'>') => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return Some(at);
                }
                continue;
            }
            (b'(', _) => {
                at = literal_string_end(buf, at)?;
                continue;
            }
            _ => at += 1,
        }
    }
    None
}

/// Индекс байта сразу за `>` шестнадцатеричной строки.
fn hex_string_end(buf: &[u8], open: usize) -> Option<usize> {
    let mut at = open + 1;
    while at < buf.len() {
        if buf[at] == b'>' {
            return Some(at + 1);
        }
        at += 1;
    }
    None
}

/// Сколько в теле массива элементов `null` и чисел.
///
/// Вложенные массивы, словари, строки и имена пропускаются целиком: их
/// содержимое к «раздутости» массива отношения не имеет.
fn count_items(body: &[u8]) -> usize {
    let mut count = 0usize;
    let mut at = 0usize;
    while at < body.len() {
        let byte = body[at];
        if is_whitespace(byte) {
            at += 1;
            continue;
        }
        match byte {
            b'%' => {
                while at < body.len() && body[at] != b'\n' && body[at] != b'\r' {
                    at += 1;
                }
            }
            b'(' => at = literal_string_end(body, at).unwrap_or(body.len()),
            b'<' => {
                at = if body.get(at + 1) == Some(&b'<') {
                    dictionary_end(body, at)
                } else {
                    hex_string_end(body, at)
                }
                .unwrap_or(body.len())
            }
            b'[' => at = array_end(body, at).unwrap_or(body.len()),
            b'/' | b']' | b'>' | b')' => at += 1,
            _ => {
                let start = at;
                while at < body.len() && !is_delimiter(body[at]) {
                    at += 1;
                }
                let token = &body[start..at];
                let numeric = token.first().is_some_and(|first| {
                    first.is_ascii_digit() || matches!(first, b'+' | b'-' | b'.')
                });
                if token == b"null" || numeric {
                    count += 1;
                }
            }
        }
    }
    count
}

// ---------------------------------------------------------------------------
// Поиск раздутых массивов /Nums
// ---------------------------------------------------------------------------

/// Диапазоны `[start, end)` массивов `/Nums`, которые надо схлопнуть.
///
/// Массив считается раздутым, если его содержимое длиннее
/// [`NUMS_MAX_BYTES`] байт или в нём больше [`NUMS_MAX_ITEMS`] элементов
/// `null` и чисел.
fn nums_arrays_to_collapse(buf: &[u8]) -> Vec<(usize, usize)> {
    let finder = memchr::memmem::Finder::new(b"/Nums");
    let mut ranges = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = finder.find(&buf[from..]) {
        let key = from + offset;
        from = key + b"/Nums".len();
        // Имя может быть длиннее: `/NumsExtra` — другой ключ, и трогать его
        // нельзя. Перед именем тоже обязан стоять разделитель.
        if !key_at(buf, key, b"/Nums") {
            continue;
        }
        let Some(open) = array_start(buf, key + b"/Nums".len()) else {
            continue;
        };
        let Some(end) = array_end(buf, open) else {
            continue;
        };
        if end - open - 1 > NUMS_MAX_BYTES || count_items(&buf[open + 1..end - 1]) > NUMS_MAX_ITEMS
        {
            ranges.push((open, end));
        }
        from = end;
    }
    ranges
}

// ---------------------------------------------------------------------------
// Предфильтрация содержимого потока объектов
// ---------------------------------------------------------------------------

/// Что получилось из содержимого потока объектов.
#[derive(Debug, Clone)]
pub struct SanitizedObjStm {
    /// Новое содержимое потока: заголовок и тело.
    pub content: Vec<u8>,
    /// Новое значение `/First` — длина заголовка.
    pub first: usize,
    /// Сколько массивов `/Nums` схлопнуто.
    pub collapsed: usize,
}

/// Чистит распакованное содержимое потока объектов.
///
/// `first` — значение `/First` из словаря потока: с него начинается тело, а до
/// него лежит заголовок из `N` пар `номер смещение`.
///
/// Схлопывание массива убирает байты из тела, поэтому смещения объектов после
/// него пересчитываются, а `/First` возвращается новый — под новую длину
/// заголовка. Если разобрать заголовок не удалось, содержимое возвращается
/// без изменений: лучше не тронуть поток, чем испортить его.
pub fn sanitize_objstm_raw_bytes(buf: Vec<u8>, first: usize) -> SanitizedObjStm {
    let unchanged = |buf: Vec<u8>| SanitizedObjStm {
        content: buf,
        first,
        collapsed: 0,
    };
    if first == 0 || first > buf.len() {
        return unchanged(buf);
    }
    let ranges: Vec<(usize, usize)> = nums_arrays_to_collapse(&buf[first..])
        .into_iter()
        .map(|(start, end)| (first + start, first + end))
        .collect();
    if ranges.is_empty() {
        return unchanged(buf);
    }
    let Some(pairs) = parse_objstm_header(&buf[..first]) else {
        return unchanged(buf);
    };
    // Начало объекта не должно попадать внутрь схлопываемого диапазона: тогда
    // объект потерял бы начало, и разбирать его заново было бы нечего.
    for (_, offset) in &pairs {
        let at = first + offset;
        if ranges.iter().any(|(start, end)| at > *start && at < *end) {
            return unchanged(buf);
        }
    }

    let removed = |at: usize| -> usize {
        ranges
            .iter()
            .filter(|(start, _)| *start < at)
            .map(|(start, end)| end - start - b"[ ]".len())
            .sum()
    };

    let mut body = Vec::with_capacity(buf.len() - first);
    let mut cursor = first;
    for (start, end) in &ranges {
        body.extend_from_slice(&buf[cursor..*start]);
        body.extend_from_slice(b"[ ]");
        cursor = *end;
    }
    body.extend_from_slice(&buf[cursor..]);

    let mut header = String::new();
    for (id, offset) in &pairs {
        let shifted = offset.saturating_sub(removed(first + offset));
        header.push_str(&format!("{id} {shifted} "));
    }
    let new_first = header.len();

    let mut content = header.into_bytes();
    content.extend_from_slice(&body);
    SanitizedObjStm {
        content,
        first: new_first,
        collapsed: ranges.len(),
    }
}

/// Разбирает заголовок потока объектов: пары `номер смещение`.
fn parse_objstm_header(header: &[u8]) -> Option<Vec<(u32, usize)>> {
    let text = std::str::from_utf8(header).ok()?;
    let mut tokens: Vec<&str> = Vec::new();
    for line in text.split(['\r', '\n']) {
        let line = line.split('%').next().unwrap_or_default();
        tokens.extend(line.split_whitespace());
    }
    if tokens.is_empty() || tokens.len() % 2 != 0 {
        return None;
    }
    let mut pairs = Vec::with_capacity(tokens.len() / 2);
    for pair in tokens.chunks(2) {
        let id: u32 = pair[0].parse().ok()?;
        let offset: usize = pair[1].parse().ok()?;
        pairs.push((id, offset));
    }
    Some(pairs)
}

// ---------------------------------------------------------------------------
// Разбор потоков в сырых байтах файла
// ---------------------------------------------------------------------------

/// Чем сжат поток.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    /// Без фильтра: данные лежат как есть.
    Plain,
    /// `/FlateDecode` — zlib.
    Flate,
    /// Что-то другое (LZW, предиктор, цепочка фильтров) — не трогаем.
    Unsupported,
}

/// Поток, найденный в сырых байтах файла.
#[derive(Debug, Clone)]
struct StreamSpan {
    /// Начало словаря потока (`<<`).
    dict_start: usize,
    /// Конец словаря (сразу за `>>`).
    dict_end: usize,
    /// Начало данных потока.
    data_start: usize,
    /// Конец данных потока.
    data_end: usize,
    /// Конец объекта (сразу за `endobj`).
    object_end: usize,
    kind: StreamKind,
    /// Значение `/First` — у потоков объектов.
    first: Option<usize>,
    /// Поток объектов (`/Type /ObjStm`).
    object_stream: bool,
}

/// Находит потоки верхнего уровня.
///
/// Ключевое слово `stream` ищется по всему файлу, поэтому каждый найденный
/// кандидат проверяется: перед ним обязан стоять словарь, после данных —
/// `endstream`, а длина — либо прямая, либо косвенная (тогда её значение
/// ищется в файле). Всё, что не прошло проверку, молча пропускается: лучше
/// не почистить поток, чем испортить файл.
fn find_stream_spans(data: &[u8]) -> Vec<StreamSpan> {
    let finder = memchr::memmem::Finder::new(b"stream");
    let mut spans: Vec<StreamSpan> = Vec::new();
    let mut from = 0usize;
    while let Some(offset) = finder.find(&data[from..]) {
        let keyword = from + offset;
        from = keyword + b"stream".len();

        let Some(data_start) = stream_data_start(data, keyword + b"stream".len()) else {
            continue;
        };
        let Some(dict_end) = dict_end_before(data, keyword) else {
            continue;
        };
        let Some(dict_start) = dict_start_before(data, dict_end) else {
            continue;
        };
        // Кандидат не должен наезжать на уже принятый поток: иначе это
        // «stream» внутри чужих данных.
        if spans
            .iter()
            .any(|span| dict_start < span.object_end && keyword >= span.data_start)
        {
            continue;
        }
        let dict = &data[dict_start..dict_end];
        let Some(length) = stream_length(data, dict) else {
            continue;
        };
        let Some(data_end) = data_start.checked_add(length) else {
            continue;
        };
        if data_end > data.len() {
            continue;
        }
        let mut cursor = data_end;
        if data.get(cursor) == Some(&b'\r') {
            cursor += 1;
        }
        if data.get(cursor) == Some(&b'\n') {
            cursor += 1;
        }
        if !data[cursor..].starts_with(b"endstream") {
            continue;
        }
        cursor += b"endstream".len();
        while data.get(cursor).is_some_and(|byte| is_whitespace(*byte)) {
            cursor += 1;
        }
        let object_end = if data[cursor..].starts_with(b"endobj") {
            cursor + b"endobj".len()
        } else {
            cursor
        };
        from = object_end;

        spans.push(StreamSpan {
            dict_start,
            dict_end,
            data_start,
            data_end,
            object_end,
            kind: stream_kind(dict),
            first: dict_number(data, dict, b"/First"),
            // Потоком объектов считаем только словарь настоящего объекта
            // верхнего уровня: `N G obj` перед ним обязателен.
            object_stream: object_header_before(data, dict_start).is_some()
                && find(dict, b"/Type").is_some()
                && find(dict, b"/ObjStm").is_some(),
        });
    }
    spans
}

/// Начало данных потока: сразу за переводом строки после `stream`.
fn stream_data_start(data: &[u8], after_keyword: usize) -> Option<usize> {
    match data.get(after_keyword..after_keyword + 2) {
        Some([b'\r', b'\n']) => Some(after_keyword + 2),
        _ => match data.get(after_keyword) {
            Some(b'\n') | Some(b'\r') => Some(after_keyword + 1),
            _ => None,
        },
    }
}

/// Конец словаря потока: `>>` перед ключевым словом `stream`.
fn dict_end_before(data: &[u8], keyword: usize) -> Option<usize> {
    let mut at = keyword;
    while at > 0 && is_whitespace(data[at - 1]) {
        at -= 1;
    }
    (at >= 2 && data[at - 2] == b'>' && data[at - 1] == b'>').then_some(at)
}

/// Начало словаря потока: последнее `<<` перед его концом.
fn dict_start_before(data: &[u8], dict_end: usize) -> Option<usize> {
    let from = dict_end.saturating_sub(4096);
    rfind(&data[from..dict_end], b"<<").map(|offset| from + offset)
}

/// Номер объекта из заголовка `N G obj` перед словарём.
///
/// Окно перед словарём может содержать двоичный мусор: поток объектов часто
/// лежит сразу за сжатыми данными предыдущего потока. Поэтому заголовок
/// разбирается побайтно, а не как текст: с конца окна ищется `obj`, за ним до
/// самого словаря допускаются только пробелы, а перед ним — два числа.
fn object_header_before(data: &[u8], dict_start: usize) -> Option<u32> {
    const WINDOW: usize = 128;
    let from = dict_start.saturating_sub(WINDOW);
    let window = &data[from..dict_start];
    // Перед токеном обязан стоять пробел. Начало файла считается границей
    // только если окно не обрезано: иначе число могло быть обрезано и номер
    // получился бы неверным.
    let boundary = |at: usize| -> bool {
        if at == 0 {
            from == 0
        } else {
            is_whitespace(window[at - 1])
        }
    };

    // `obj` может встретиться и в двоичных данных, поэтому кандидаты
    // перебираются от конца окна к началу до первого полностью верного.
    let mut search_end = window.len();
    while let Some(keyword) = rfind(&window[..search_end], b"obj") {
        search_end = keyword;
        // Между `obj` и словарём — только пробелы.
        if !window[keyword + b"obj".len()..]
            .iter()
            .all(|byte| is_whitespace(*byte))
        {
            continue;
        }
        if !boundary(keyword) {
            continue;
        }
        // Поколение: цифры перед `obj` (пробелы между ними пропускаем).
        let mut at = keyword;
        while at > 0 && is_whitespace(window[at - 1]) {
            at -= 1;
        }
        let generation_end = at;
        while at > 0 && window[at - 1].is_ascii_digit() {
            at -= 1;
        }
        if at == generation_end || !boundary(at) {
            continue;
        }
        // Номер объекта: цифры перед поколением.
        while at > 0 && is_whitespace(window[at - 1]) {
            at -= 1;
        }
        let number_end = at;
        while at > 0 && window[at - 1].is_ascii_digit() {
            at -= 1;
        }
        if at == number_end || !boundary(at) {
            continue;
        }
        if let Some(number) = std::str::from_utf8(&window[at..number_end])
            .ok()
            .and_then(|text| text.parse::<u32>().ok())
        {
            return Some(number);
        }
    }
    None
}

/// Длина потока из словаря: прямая или косвенная.
fn stream_length(data: &[u8], dict: &[u8]) -> Option<usize> {
    dict_number(data, dict, b"/Length")
}

/// Число из словаря по ключу: прямое или косвенное (`N G R`).
fn dict_number(data: &[u8], dict: &[u8], key: &[u8]) -> Option<usize> {
    let mut from = 0usize;
    let mut found = None;
    while let Some(offset) = find(&dict[from..], key) {
        let at = from + offset;
        from = at + key.len();
        if key_at(dict, at, key) {
            found = Some(at + key.len());
        }
    }
    let after = found?;
    if let Some(value) = direct_number(dict, after) {
        return Some(value);
    }
    let (number, _) = indirect_reference(dict, after)?;
    lookup_integer_object(data, number)
}

/// Прямое целое после ключа. Косвенная ссылка `12 0 R` числом не считается.
fn direct_number(buf: &[u8], after: usize) -> Option<usize> {
    let at = skip_blank(buf, after);
    let start = at;
    let mut at = at;
    while buf.get(at).is_some_and(|byte| byte.is_ascii_digit()) {
        at += 1;
    }
    if at == start {
        return None;
    }
    let mut peek = at;
    while buf.get(peek).is_some_and(|byte| is_whitespace(*byte)) {
        peek += 1;
    }
    let generation = peek;
    while buf.get(peek).is_some_and(|byte| byte.is_ascii_digit()) {
        peek += 1;
    }
    if peek > generation && buf[peek..].starts_with(b"R") {
        return None;
    }
    std::str::from_utf8(&buf[start..at]).ok()?.parse().ok()
}

/// Косвенная ссылка `N G R` после ключа.
fn indirect_reference(buf: &[u8], after: usize) -> Option<(u32, u16)> {
    let at = skip_blank(buf, after);
    let start = at;
    let mut at = at;
    while buf.get(at).is_some_and(|byte| byte.is_ascii_digit()) {
        at += 1;
    }
    if at == start {
        return None;
    }
    let number: u32 = std::str::from_utf8(&buf[start..at]).ok()?.parse().ok()?;
    while buf.get(at).is_some_and(|byte| is_whitespace(*byte)) {
        at += 1;
    }
    let generation_start = at;
    while buf.get(at).is_some_and(|byte| byte.is_ascii_digit()) {
        at += 1;
    }
    if at == generation_start {
        return None;
    }
    let generation: u16 = std::str::from_utf8(&buf[generation_start..at])
        .ok()?
        .parse()
        .ok()?;
    while buf.get(at).is_some_and(|byte| is_whitespace(*byte)) {
        at += 1;
    }
    buf[at..].starts_with(b"R").then_some((number, generation))
}

/// Значение целого объекта `N G obj … endobj` в файле.
fn lookup_integer_object(data: &[u8], number: u32) -> Option<usize> {
    let needle = format!("{number} ");
    let finder = memchr::memmem::Finder::new(needle.as_bytes());
    let mut from = 0usize;
    while let Some(offset) = finder.find(&data[from..]) {
        let at = from + offset;
        from = at + needle.len();
        if at > 0 && !is_whitespace(data[at - 1]) {
            continue;
        }
        let mut cursor = at + needle.len();
        while data.get(cursor).is_some_and(|byte| byte.is_ascii_digit()) {
            cursor += 1;
        }
        while data.get(cursor).is_some_and(|byte| is_whitespace(*byte)) {
            cursor += 1;
        }
        if !data[cursor..].starts_with(b"obj") {
            continue;
        }
        cursor += b"obj".len();
        let value_start = skip_blank(data, cursor);
        let mut end = value_start;
        while data.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
            end += 1;
        }
        if end == value_start {
            continue;
        }
        return std::str::from_utf8(&data[value_start..end]).ok()?.parse().ok();
    }
    None
}

/// Чем сжат поток: без фильтра, zlib или что-то, что мы не трогаем.
fn stream_kind(dict: &[u8]) -> StreamKind {
    // Предиктор и цепочку фильтров перепаковывать нельзя: после сжатия
    // обратно их не восстановить.
    if find(dict, b"/DecodeParms").is_some() {
        return StreamKind::Unsupported;
    }
    let Some(key) = (0..dict.len())
        .find(|&at| dict[at..].starts_with(b"/Filter") && key_at(dict, at, b"/Filter"))
    else {
        return StreamKind::Plain;
    };
    let mut at = skip_blank(dict, key + b"/Filter".len());
    let array = dict.get(at) == Some(&b'[');
    if array {
        at = skip_blank(dict, at + 1);
    }
    if dict.get(at) != Some(&b'/') {
        return StreamKind::Unsupported;
    }
    let name_start = at + 1;
    let mut name_end = name_start;
    while dict.get(name_end).is_some_and(|byte| !is_delimiter(*byte)) {
        name_end += 1;
    }
    if &dict[name_start..name_end] != b"FlateDecode" {
        return StreamKind::Unsupported;
    }
    if array {
        // В массиве должен быть ровно один фильтр.
        let close = skip_blank(dict, name_end);
        if dict.get(close) != Some(&b']') {
            return StreamKind::Unsupported;
        }
    }
    StreamKind::Flate
}

/// Есть ли в файле словарь шифрования.
///
/// Зашифрованные потоки объектов распаковать из сырых байтов нельзя, поэтому
/// такой файл не чистится вовсе. Признак ищется в хвосте файла: там лежит либо
/// трейлер, либо словарь потока перекрёстных ссылок.
pub fn looks_encrypted_bytes(data: &[u8]) -> bool {
    const TAIL: usize = 64 * 1024;
    let from = data.len().saturating_sub(TAIL);
    find(&data[from..], b"/Encrypt").is_some()
}

/// Есть ли в файле словарь шифрования.
pub fn looks_encrypted(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};

    const TAIL: u64 = 64 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(len) = file.metadata().map(|meta| meta.len()) else {
        return false;
    };
    let tail = len.min(TAIL);
    if file.seek(SeekFrom::End(-(tail as i64))).is_err() {
        return false;
    }
    let mut buffer = vec![0u8; tail as usize];
    file.read_exact(&mut buffer).is_ok() && find(&buffer, b"/Encrypt").is_some()
}

// ---------------------------------------------------------------------------
// Подготовка байтов файла
// ---------------------------------------------------------------------------

/// Что сделано с байтами файла.
#[derive(Debug, Clone, Copy, Default)]
pub struct Prepared {
    /// Байты менялись.
    pub changed: bool,
    /// Суммарный распакованный объём потоков объектов, байт.
    pub object_stream_bytes: u64,
    /// Сколько массивов `/Nums` схлопнуто.
    pub collapsed: usize,
}

/// Почему распаковка не дала содержимого.
enum InflateError {
    /// Поток распаковывается больше аварийного предела.
    Limit,
    /// Поток не читается как zlib и как голый deflate.
    Broken,
}

/// Распаковывает поток, не выходя за аварийный предел.
///
/// Чтение ограничено `take`, поэтому буфер не растёт дальше предела: именно
/// так файл с «бесконечным» потоком нулей перестаёт быть угрозой памяти.
fn inflate_limited(raw: &[u8]) -> Result<Vec<u8>, InflateError> {
    let limit = MAX_SINGLE_STREAM_BYTES as u64;
    for zlib in [true, false] {
        let mut out = Vec::new();
        let read = if zlib {
            let mut reader = flate2::read::ZlibDecoder::new(raw).take(limit + 1);
            reader.read_to_end(&mut out)
        } else {
            let mut reader = flate2::read::DeflateDecoder::new(raw).take(limit + 1);
            reader.read_to_end(&mut out)
        };
        if out.len() as u64 > limit {
            return Err(InflateError::Limit);
        }
        if read.is_ok() && !out.is_empty() {
            return Ok(out);
        }
    }
    Err(InflateError::Broken)
}

/// Сжимает содержимое потока объектов обратно.
fn deflate(content: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    // Запись в `Vec` не может не удаться.
    let _ = encoder.write_all(content);
    encoder.finish().unwrap_or_default()
}

/// Заменяет в словаре значение ключа или дописывает ключ перед `>>`.
fn replace_key(dict: &[u8], key: &[u8], value: &str) -> Option<Vec<u8>> {
    let mut from = 0usize;
    let mut found = None;
    while let Some(offset) = find(&dict[from..], key) {
        let at = from + offset;
        from = at + key.len();
        if key_at(dict, at, key) {
            found = Some(at + key.len());
        }
    }
    match found {
        Some(after) => {
            let value_start = skip_blank(dict, after);
            let value_end = if direct_number(dict, after).is_some() {
                let mut end = value_start;
                while dict.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
                    end += 1;
                }
                end
            } else {
                // Косвенная ссылка `12 0 R` — заменяем её прямым числом.
                let mut end = value_start;
                while dict
                    .get(end)
                    .is_some_and(|byte| byte.is_ascii_digit() || is_whitespace(*byte))
                {
                    end += 1;
                }
                if !dict[end..].starts_with(b"R") {
                    return None;
                }
                end + 1
            };
            let mut out = Vec::with_capacity(dict.len() + value.len());
            out.extend_from_slice(&dict[..value_start]);
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(&dict[value_end..]);
            Some(out)
        }
        None => {
            // Ключа не было — дописываем перед закрывающими скобками.
            if !dict.ends_with(b">>") {
                return None;
            }
            let mut out = Vec::with_capacity(dict.len() + key.len() + value.len() + 2);
            out.extend_from_slice(&dict[..dict.len() - 2]);
            out.push(b' ');
            out.extend_from_slice(key);
            out.push(b' ');
            out.extend_from_slice(value.as_bytes());
            out.extend_from_slice(b" >>");
            Some(out)
        }
    }
}

/// Собирает текст объекта потока заново: словарь с новыми `/Length` и
/// `/First`, данные и `endstream endobj`.
fn rebuild_stream_object(dict: &[u8], encoded: &[u8], first: usize) -> Option<Vec<u8>> {
    let dict = replace_key(dict, b"/Length", &encoded.len().to_string())?;
    let dict = replace_key(&dict, b"/First", &first.to_string())?;
    let mut text = Vec::with_capacity(dict.len() + encoded.len() + 32);
    text.extend_from_slice(&dict);
    text.extend_from_slice(b"\nstream\n");
    text.extend_from_slice(encoded);
    text.extend_from_slice(b"\nendstream\nendobj\n");
    Some(text)
}

/// Чистит сырые байты файла на месте.
///
/// Все правки сохраняют длину: массив в обычном объекте заменяется на `[ ]` с
/// пробелами до прежней длины, а пересобранный поток объектов дополняется
/// пробелами после `endobj`. Благодаря этому таблица перекрёстных ссылок,
/// `startxref` и смещения всех остальных объектов остаются верными, а файл не
/// приходится переписывать целиком.
pub fn prepare_bytes(data: &mut [u8]) -> AppResult<Prepared> {
    let mut prepared = Prepared::default();
    if looks_encrypted_bytes(data) {
        return Ok(prepared);
    }
    let spans = find_stream_spans(data);

    // Обычные объекты: массивы /Nums вне данных потоков.
    let protected: Vec<(usize, usize)> = spans
        .iter()
        .map(|span| (span.data_start, span.data_end))
        .collect();
    for (start, end) in nums_arrays_to_collapse(data) {
        // Массив внутри сжатых данных потока — это случайное совпадение
        // байтов, а не структура документа.
        if protected
            .iter()
            .any(|(from, to)| start < *to && end > *from)
        {
            continue;
        }
        data[start..start + b"[ ]".len()].copy_from_slice(b"[ ]");
        for byte in &mut data[start + b"[ ]".len()..end] {
            *byte = b' ';
        }
        prepared.changed = true;
        prepared.collapsed += 1;
    }

    // Потоки объектов: распаковать, почистить, сжать обратно.
    for span in spans.iter().filter(|span| span.object_stream) {
        let raw = &data[span.data_start..span.data_end];
        let content = match span.kind {
            StreamKind::Plain => raw.to_vec(),
            StreamKind::Flate => match inflate_limited(raw) {
                Ok(content) => content,
                Err(InflateError::Limit) => {
                    return Err(AppError::TooHeavy(format!(
                        "поток объектов распаковывается больше чем в {} МБ",
                        MAX_SINGLE_STREAM_BYTES / (1024 * 1024)
                    )))
                }
                Err(InflateError::Broken) => {
                    prepared.object_stream_bytes += raw.len() as u64;
                    continue;
                }
            },
            StreamKind::Unsupported => {
                prepared.object_stream_bytes += raw.len() as u64;
                continue;
            }
        };
        prepared.object_stream_bytes += content.len() as u64;
        let Some(first) = span.first else {
            continue;
        };
        let sanitized = sanitize_objstm_raw_bytes(content, first);
        if sanitized.collapsed == 0 {
            continue;
        }
        let encoded = match span.kind {
            StreamKind::Plain => sanitized.content,
            StreamKind::Flate => deflate(&sanitized.content),
            StreamKind::Unsupported => continue,
        };
        let Some(text) =
            rebuild_stream_object(&data[span.dict_start..span.dict_end], &encoded, sanitized.first)
        else {
            continue;
        };
        let room = span.object_end - span.dict_start;
        if text.len() > room {
            // Пересобранный объект не влез в прежнее место — оставляем поток
            // как есть, чтобы не сдвинуть соседей.
            continue;
        }
        data[span.dict_start..span.dict_start + text.len()].copy_from_slice(&text);
        for byte in &mut data[span.dict_start + text.len()..span.object_end] {
            *byte = b' ';
        }
        prepared.changed = true;
        prepared.collapsed += sanitized.collapsed;
    }

    Ok(prepared)
}

// ---------------------------------------------------------------------------
// Загрузка
// ---------------------------------------------------------------------------

/// Нет пароля — просим ввести, неверный — сообщаем об этом.
pub(crate) fn password_error(password: Option<&str>) -> AppError {
    if password.is_some() {
        AppError::WrongPassword
    } else {
        AppError::PasswordRequired
    }
}

/// Приводит ошибку `lopdf` к ошибке приложения.
fn classify(error: lopdf::Error, password: Option<&str>) -> AppError {
    match error {
        lopdf::Error::InvalidPassword | lopdf::Error::Decryption(_) => password_error(password),
        lopdf::Error::Decompress(lopdf::DecompressError::MemoryLimitExceeded { .. }) => {
            AppError::TooHeavy(format!(
                "поток распаковывается больше чем в {} МБ",
                MAX_SINGLE_STREAM_BYTES / (1024 * 1024)
            ))
        }
        other => AppError::from(other),
    }
}

/// Снимает дерево тегов доступности и убирает осиротевшие объекты.
fn drop_structure_tree(doc: &mut Document) {
    let Ok(root) = doc
        .trailer
        .get(b"Root")
        .and_then(|object| object.as_reference())
    else {
        return;
    };
    let removed = match doc.objects.get_mut(&root) {
        Some(Object::Dictionary(catalog)) => catalog.remove(b"StructTreeRoot").is_some(),
        _ => false,
    };
    if removed {
        // Обход в `lopdf` линейный: множество посещённых объектов — `HashSet`.
        doc.prune_objects();
    }
}

/// Открывает документ через `lopdf`, предварительно вычистив раздутые
/// массивы `/Nums` из сырых байтов.
///
/// Это единственная точка загрузки `lopdf` в ядре: и просмотр, и правка
/// получают одинаково очищенный документ, а значит, и одинаковую память.
pub fn load_lopdf_optimized(path: &Path, password: Option<&str>) -> AppResult<Document> {
    let mut data = std::fs::read(path)?;
    let prepared = prepare_bytes(&mut data)?;
    let heavy = data.len() as u64 > HEAVY_DOCUMENT_BYTES
        || prepared.object_stream_bytes > HEAVY_DOCUMENT_BYTES;

    let options = LoadOptions {
        password: Some(password.unwrap_or_default().to_string()),
        max_decompressed_size: Some(MAX_SINGLE_STREAM_BYTES),
        ..LoadOptions::default()
    };

    let mut doc = match Document::load_mem_with_options(&data, options.clone()) {
        Ok(doc) => doc,
        Err(error) => {
            if !prepared.changed {
                return Err(classify(error, password));
            }
            // Правка сырых байтов не должна ломать файл: если очищенные байты
            // не прочитались, пробуем исходные.
            let original = std::fs::read(path)?;
            Document::load_mem_with_options(&original, options)
                .map_err(|_| classify(error, password))?
        }
    };

    // Подстраховка на случай файлов, где разбор проходит, но объекты остаются
    // зашифрованными: признак этого — уцелевший в трейлере `/Encrypt`.
    if doc.is_encrypted() {
        return Err(password_error(password));
    }
    if heavy {
        drop_structure_tree(&mut doc);
    }
    Ok(doc)
}

// ---------------------------------------------------------------------------
// Тесты
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Каталог для временных файлов теста.
    fn temp_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("marinpdf-pdfload-tests");
        std::fs::create_dir_all(&dir).expect("временный каталог");
        dir.join(name)
    }

    /// Записывает объект `N G obj … endobj` и запоминает его смещение.
    fn push_object(out: &mut Vec<u8>, offsets: &mut HashMap<u32, usize>, id: u32, body: &[u8]) {
        offsets.insert(id, out.len());
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }

    /// Собирает PDF 1.5 с одним потоком объектов.
    ///
    /// `members` — объекты внутри потока (номер и текст), `extra_top` — обычные
    /// объекты верхнего уровня. Страница под номером 3 обязана быть среди
    /// `members`: на неё ссылается дерево страниц.
    fn build_pdf(members: &[(u32, String)], extra_top: &[(u32, String)]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets: HashMap<u32, usize> = HashMap::new();

        push_object(&mut out, &mut offsets, 1, b"<< /Type /Catalog /Pages 2 0 R >>");
        push_object(&mut out, &mut offsets, 2, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        for (id, text) in extra_top {
            push_object(&mut out, &mut offsets, *id, text.as_bytes());
        }

        // Содержимое страницы.
        let content = b"BT /F1 12 Tf 20 100 Td (Hello) Tj ET";
        let body = format!(
            "<< /Length {} >>\nstream\n{}\nendstream",
            content.len(),
            String::from_utf8_lossy(content)
        );
        push_object(&mut out, &mut offsets, 5, body.as_bytes());

        // Поток объектов: заголовок из пар `номер смещение` и тело.
        let mut header = String::new();
        let mut body: Vec<u8> = Vec::new();
        for (id, text) in members {
            header.push_str(&format!("{id} {} ", body.len()));
            body.extend_from_slice(text.as_bytes());
            body.push(b' ');
        }
        let first = header.len();
        let mut plain = header.into_bytes();
        plain.extend_from_slice(&body);
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        encoder.write_all(&plain).expect("сжать поток объектов");
        let compressed = encoder.finish().expect("сжать поток объектов");
        let dict = format!(
            "<< /Type /ObjStm /N {} /First {} /Filter /FlateDecode /Length {} >>",
            members.len(),
            first,
            compressed.len()
        );
        let mut stream_body = dict.into_bytes();
        stream_body.extend_from_slice(b"\nstream\n");
        stream_body.extend_from_slice(&compressed);
        stream_body.extend_from_slice(b"\nendstream");
        push_object(&mut out, &mut offsets, 4, &stream_body);

        // Поток перекрёстных ссылок: `/W [1 4 2]` — тип, смещение, поколение.
        let highest = members
            .iter()
            .map(|(id, _)| *id)
            .chain(extra_top.iter().map(|(id, _)| *id))
            .chain([9])
            .max()
            .unwrap_or(9);
        let size = highest + 1;
        let xref_offset = out.len();
        let mut entries: Vec<u8> = Vec::new();
        for id in 0..size {
            let member = members.iter().position(|(member, _)| *member == id);
            match (offsets.get(&id), member) {
                (Some(offset), _) => {
                    entries.push(1);
                    entries.extend_from_slice(&(*offset as u32).to_be_bytes());
                    entries.extend_from_slice(&0u16.to_be_bytes());
                }
                (None, Some(index)) => {
                    entries.push(2);
                    entries.extend_from_slice(&4u32.to_be_bytes());
                    entries.extend_from_slice(&(index as u16).to_be_bytes());
                }
                _ => {
                    entries.push(0);
                    entries.extend_from_slice(&0u32.to_be_bytes());
                    entries.extend_from_slice(&65535u16.to_be_bytes());
                }
            }
        }
        let dict = format!(
            "<< /Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R /Length {} >>",
            entries.len()
        );
        let mut xref_body = dict.into_bytes();
        xref_body.extend_from_slice(b"\nstream\n");
        xref_body.extend_from_slice(&entries);
        xref_body.extend_from_slice(b"\nendstream");
        push_object(&mut out, &mut offsets, 9, &xref_body);

        out.extend_from_slice(format!("\nstartxref\n{xref_offset}\n%%EOF\n").as_bytes());
        out
    }

    /// Страница, на которую ссылается дерево страниц тестового документа.
    fn page_member() -> String {
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 5 0 R /Resources << >> >>"
            .to_string()
    }

    /// Массив `/Nums` из `count` элементов `null`.
    fn nums_member(count: usize) -> String {
        format!("<< /Type /ParentTree /Nums [{}] >>", "null ".repeat(count))
    }

    #[test]
    fn раздутый_nums_схлопывается_а_документ_редактируется() {
        let pdf = build_pdf(&[(3, page_member()), (7, nums_member(500_000))], &[]);
        let path = temp_path("objstm-nums.pdf");
        std::fs::write(&path, &pdf).expect("записать файл");

        let mut doc = load_lopdf_optimized(&path, None).expect("документ открыт");

        // Массив /Nums схлопнут до пустого.
        let dict = doc
            .objects
            .get(&(7, 0))
            .and_then(|object| object.as_dict().ok())
            .expect("объект с /Nums");
        let array = dict
            .get(b"Nums")
            .ok()
            .and_then(|object| object.as_array().ok())
            .expect("массив /Nums");
        assert!(array.is_empty(), "массив /Nums должен быть пустым");

        // Страница на месте и её можно править.
        let pages = doc.get_pages();
        assert_eq!(pages.len(), 1, "страница должна остаться");
        let page_id = *pages.values().next().expect("страница");
        if let Some(Object::Dictionary(page)) = doc.objects.get_mut(&page_id) {
            page.set("Rotate", 90i64);
        }

        let mut saved = Vec::new();
        doc.save_to(&mut saved).expect("сохранить документ");
        let reread = Document::load_mem(&saved).expect("перечитать сохранённое");
        assert_eq!(reread.get_pages().len(), 1);
        let page = reread
            .objects
            .get(&page_id)
            .and_then(|object| object.as_dict().ok())
            .expect("страница после сохранения");
        assert_eq!(
            page.get(b"Rotate").ok().and_then(|object| object.as_i64().ok()),
            Some(90)
        );
        let nums = reread
            .objects
            .get(&(7, 0))
            .and_then(|object| object.as_dict().ok())
            .and_then(|dict| dict.get(b"Nums").ok())
            .and_then(|object| object.as_array().ok())
            .expect("массив /Nums после сохранения");
        assert!(nums.is_empty(), "схлопнутый массив не должен вернуться");
    }

    #[test]
    fn смещения_потока_объектов_остаются_верными() {
        // Обычный словарь до объекта с гигантским /Nums и страница после него.
        let pdf = build_pdf(
            &[
                (6, "<< /Mark 1 >>".to_string()),
                (7, nums_member(200_000)),
                (3, page_member()),
            ],
            &[],
        );
        let path = temp_path("objstm-offsets.pdf");
        std::fs::write(&path, &pdf).expect("записать файл");

        let doc = load_lopdf_optimized(&path, None).expect("документ открыт");

        let before = doc
            .objects
            .get(&(6, 0))
            .and_then(|object| object.as_dict().ok())
            .expect("объект до /Nums");
        assert_eq!(
            before.get(b"Mark").ok().and_then(|object| object.as_i64().ok()),
            Some(1),
            "первый объект потока должен читаться как есть"
        );

        let nums = doc
            .objects
            .get(&(7, 0))
            .and_then(|object| object.as_dict().ok())
            .expect("объект с /Nums");
        assert!(nums
            .get(b"Nums")
            .ok()
            .and_then(|object| object.as_array().ok())
            .expect("массив /Nums")
            .is_empty());

        let after = doc
            .objects
            .get(&(3, 0))
            .and_then(|object| object.as_dict().ok())
            .expect("страница после /Nums");
        assert_eq!(
            after.get(b"Type").ok().and_then(|object| object.as_name().ok()),
            Some(b"Page".as_slice()),
            "объект после схлопнутого массива должен читаться по своему смещению"
        );
        assert_eq!(doc.get_pages().len(), 1);
    }

    #[test]
    fn обычный_объект_чистится_без_сдвига_смещений() {
        let pdf = build_pdf(&[(3, page_member())], &[(6, nums_member(100_000))]);
        let path = temp_path("plain-nums.pdf");
        std::fs::write(&path, &pdf).expect("записать файл");

        let mut data = pdf.clone();
        let prepared = prepare_bytes(&mut data).expect("подготовка байтов");
        assert!(prepared.changed, "массив /Nums должен быть схлопнут");
        assert_eq!(
            data.len(),
            pdf.len(),
            "длина файла не меняется: смещения таблицы ссылок остаются верными"
        );

        let doc = load_lopdf_optimized(&path, None).expect("документ открыт");
        let dict = doc
            .objects
            .get(&(6, 0))
            .and_then(|object| object.as_dict().ok())
            .expect("обычный объект с /Nums");
        assert!(dict
            .get(b"Nums")
            .ok()
            .and_then(|object| object.as_array().ok())
            .expect("массив /Nums")
            .is_empty());
        assert_eq!(doc.get_pages().len(), 1);
    }

    #[test]
    fn аварийный_предел_останавливает_распаковку() {
        // Поток объектов, который распаковывается в 150 МБ нулей.
        let mut nums: Vec<u8> = Vec::with_capacity(150 * 1024 * 1024 + 32);
        nums.extend_from_slice(b"<< /Nums [");
        for _ in 0..75_000_000 {
            nums.extend_from_slice(b"0 ");
        }
        nums.extend_from_slice(b"] >>");
        let nums = String::from_utf8(nums).expect("utf8");
        let pdf = build_pdf(&[(3, page_member()), (7, nums)], &[]);
        let path = temp_path("objstm-bomb.pdf");
        std::fs::write(&path, &pdf).expect("записать файл");

        let result = load_lopdf_optimized(&path, None);
        assert!(
            matches!(result, Err(AppError::TooHeavy(_))),
            "предел должен вернуть понятную ошибку, а не повесить процесс"
        );
    }

    #[test]
    fn короткий_nums_не_трогается() {
        assert!(nums_arrays_to_collapse(b"<< /Nums [0 1 2 3] >>").is_empty());
    }

    #[test]
    fn чужое_имя_не_трогается() {
        let filler = "1 ".repeat(3000);
        let text = format!("<< /NumsExtra [{filler}] >>");
        assert!(nums_arrays_to_collapse(text.as_bytes()).is_empty());
    }

    #[test]
    fn граница_массива_не_сбивается_о_строки() {
        // Внутри массива — строка со скобками: её содержимое скобками массива
        // не считается.
        let filler = "1 ".repeat(3000);
        let text = format!("<< /Nums [ (a]b)c) {filler} ] /After 5 >>");
        let ranges = nums_arrays_to_collapse(text.as_bytes());
        assert_eq!(ranges.len(), 1, "должен быть ровно один раздутый массив");
        let (_, end) = ranges[0];
        assert!(
            text[end..].starts_with(" /After 5 >>"),
            "хвост после массива: {:?}",
            &text[end..]
        );
    }

    #[test]
    fn заголовок_потока_пересчитывается() {
        let first_object = "<< /Mark 1 >>";
        let second_object = format!("<< /Nums [{}] >>", "null ".repeat(5000));
        let third_object = "<< /Type /Page >>";
        let body = format!("{first_object} {second_object} {third_object} ");
        let header = format!(
            "6 0 7 {} 3 {} ",
            first_object.len() + 1,
            first_object.len() + 1 + second_object.len() + 1
        );
        let mut content = header.clone().into_bytes();
        content.extend_from_slice(body.as_bytes());

        let sanitized = sanitize_objstm_raw_bytes(content, header.len());
        assert_eq!(sanitized.collapsed, 1);

        let pairs = parse_objstm_header(&sanitized.content[..sanitized.first]).expect("заголовок");
        assert_eq!(pairs.len(), 3, "число объектов не меняется");
        assert_eq!(pairs[0].1, 0, "первый объект остаётся на месте");

        let second = sanitized.first + pairs[1].1;
        assert!(
            sanitized.content[second..].starts_with(b"<< /Nums [ ] >>"),
            "второй объект: {:?}",
            String::from_utf8_lossy(&sanitized.content[second..second + 40])
        );
        let third = sanitized.first + pairs[2].1;
        assert!(
            sanitized.content[third..].starts_with(b"<< /Type /Page >>"),
            "третий объект: {:?}",
            String::from_utf8_lossy(&sanitized.content[third..third + 40])
        );
    }

    #[test]
    fn поток_объектов_после_двоичных_данных_распознаётся() {
        // Поток объектов лежит сразу за сжатыми данными предыдущего потока:
        // в окне перед словарём двоичный мусор, заголовок обязан читаться
        // побайтно, иначе гигантский /Nums не будет вычищен.
        let mut data: Vec<u8> = Vec::new();
        data.extend_from_slice(b"10 0 obj\n<< /Length 10 >>\nstream\n");
        data.extend_from_slice(&[0x9a, 0xd4, 0x5e, 0xff, 0x91, 0x69, 0xf9, 0x98, 0x56, 0x32]);
        data.extend_from_slice(b"\nendstream\nendobj\n7991 0 obj\n");
        let dict_start = data.len();
        data.extend_from_slice(
            b"<< /Type /ObjStm /N 1 /First 7 /Filter /FlateDecode /Length 4 >>\nstream\n",
        );
        data.extend_from_slice(&[0x78, 0x9c, 0x00, 0x00]);
        data.extend_from_slice(b"\nendstream\nendobj\n");

        assert_eq!(object_header_before(&data, dict_start), Some(7991));
        let spans = find_stream_spans(&data);
        assert_eq!(spans.len(), 2, "оба потока должны быть найдены");
        assert!(
            spans[1].object_stream,
            "второй поток — поток объектов, несмотря на двоичные данные перед ним"
        );
        assert!(!spans[0].object_stream, "первый поток — обычный");
    }

    #[test]
    fn случайные_байты_заголовком_объекта_не_считаются() {
        // `obj` внутри двоичных данных, после которого идёт не пробел.
        let mut data: Vec<u8> = Vec::new();
        data.extend_from_slice(&[0xff, 0xfe, b'o', b'b', b'j', 0x01, 0x02]);
        let dict_start = data.len();
        data.extend_from_slice(b"<< /Type /ObjStm >>");
        assert_eq!(object_header_before(&data, dict_start), None);
    }
}
