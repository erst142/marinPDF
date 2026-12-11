//! Транспорт потока содержимого страницы: распаковать → отдать строкой →
//! принять изменённую строку → запаковать и поставить на место.
//!
//! Это фундамент будущей правки текста: сама математика кернинга и
//! подмножеств шрифтов сюда не входит, только честная доставка байтов туда и
//! обратно.
//!
//! ## Байты, а не операторы
//!
//! Поток не разбирается в `lopdf::Content` и не собирается из него обратно:
//! такой оборот может потерять встроенные картинки и молча обрезает страницу
//! на первом непонятном операторе (подробности — в [`super`]). Здесь страница
//! проходит насквозь байт в байт, а разборщик `lopdf` применяется только как
//! проверка синтаксиса перед записью.
//!
//! ## Строка — в Latin-1
//!
//! Поток содержимого — байты, а не текст: в литеральных строках `(…)` лежат
//! коды шрифта (для `Identity-H` — по два байта на глиф), во встроенных
//! картинках — двоичные данные. `String::from_utf8_lossy` заменил бы всё это
//! на `�` без возврата. Latin-1 — взаимно однозначное отображение байта
//! 0–255 в символ U+0000–U+00FF: операторы читаются как есть, а обратное
//! преобразование восстанавливает поток до бита. Символ дальше U+00FF в
//! потоке появиться не может — такая строка отвергается с указанием места.
//!
//! ## Распаковка — строгая
//!
//! `lopdf` на испорченном Flate пишет предупреждение в журнал и **возвращает
//! то, что успел распаковать, как успех** (`decompress_zlib`). Для просмотра
//! это разумно, для записи обратно — нет: отредактированная страница молча
//! потеряла бы хвост. Поэтому Flate здесь распаковывается своими руками через
//! `flate2`, а неполная распаковка возвращается предупреждением, которое
//! видит человек.

use std::path::Path;

use lopdf::content::Content;
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc;

/// Потолок распакованного содержимого одной страницы.
///
/// Страница в десятки мегабайт операторов уже редкость (так выглядят только
/// карты и чертежи), а «бомба» — сотня байтов, разжимающаяся в гигабайты, —
/// обязана остановиться до того, как съест память.
pub const MAX_CONTENT_BYTES: usize = 64 * 1024 * 1024;

/// Распакованное содержимое страницы — для интерфейса.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageContent {
    pub page: u32,
    /// Поток в Latin-1: байт `n` — символ U+00nn.
    pub text: String,
    /// Из скольких потоков собрана страница.
    pub streams: u32,
    /// Фильтры, которые встретились, в порядке появления.
    pub filters: Vec<String>,
    /// Размер в файле, до распаковки.
    pub encoded_bytes: usize,
    pub decoded_bytes: usize,
    pub warnings: Vec<String>,
}

/// Итог записи.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentReport {
    pub outcome: OpOutcome,
    pub decoded_bytes: usize,
    pub encoded_bytes: usize,
    pub warnings: Vec<String>,
}

/// Содержимое страницы в байтах.
#[derive(Debug, Clone)]
pub struct RawContent {
    pub bytes: Vec<u8>,
    pub streams: u32,
    pub filters: Vec<String>,
    pub encoded_bytes: usize,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// Latin-1
// ---------------------------------------------------------------------------

/// Байты потока → строка без потерь.
pub fn latin1_text(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

/// Строка → байты потока. Символ дальше U+00FF — ошибка с номером строки и
/// позицией: в поток его не записать, а угадывать кодировку за шрифт нельзя.
pub fn latin1_bytes(text: &str) -> AppResult<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    let (mut line, mut column) = (1usize, 0usize);
    for ch in text.chars() {
        column += 1;
        let code = ch as u32;
        if code > 0xFF {
            return Err(AppError::msg(format!(
                "Строка {line}, позиция {column}: символ «{ch}» (U+{code:04X}) в поток \
                 содержимого не записать — там только байты. Текст внутри `(…)` \
                 кодируется шрифтом страницы, а не Юникодом"
            )));
        }
        if ch == '\n' {
            line += 1;
            column = 0;
        }
        out.push(code as u8);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Чтение
// ---------------------------------------------------------------------------

/// Потоки содержимого страницы с подписью для сообщений.
///
/// `/Contents` бывает ссылкой на поток, прямым массивом ссылок и ссылкой на
/// массив. Последний случай `lopdf::Document::change_page_content` не
/// различает: запись уходит в объект-массив, где потока нет, и **молча
/// теряется**. Поэтому разбор свой.
fn content_streams<'a>(
    doc: &'a Document,
    page_id: ObjectId,
    warnings: &mut Vec<String>,
) -> AppResult<Vec<(String, &'a Stream)>> {
    let page = doc.get_dictionary(page_id)?;
    let Ok(contents) = page.get(b"Contents") else {
        return Ok(Vec::new());
    };

    let mut items: Vec<&Object> = Vec::new();
    let mut resolved = contents;
    for _ in 0..8 {
        match resolved {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(Object::Array(array)) => {
                    items.extend(array.iter());
                    break;
                }
                Ok(Object::Reference(_)) => resolved = doc.get_object(*id)?,
                Ok(_) => {
                    items.push(resolved);
                    break;
                }
                Err(_) => {
                    warnings.push(format!(
                        "Ссылка на поток {} {} R никуда не ведёт — пропущена",
                        id.0, id.1
                    ));
                    break;
                }
            },
            Object::Array(array) => {
                items.extend(array.iter());
                break;
            }
            other => {
                items.push(other);
                break;
            }
        }
    }

    let mut streams = Vec::with_capacity(items.len());
    for item in items {
        match item {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(Object::Stream(stream)) => streams.push((format!("{} {} R", id.0, id.1), stream)),
                Ok(Object::Null) | Err(_) => warnings.push(format!(
                    "Ссылка на поток {} {} R никуда не ведёт — пропущена",
                    id.0, id.1
                )),
                Ok(other) => {
                    return Err(AppError::msg(format!(
                        "В /Contents вместо потока {} {} R лежит {}",
                        id.0,
                        id.1,
                        other.enum_variant()
                    )))
                }
            },
            // Прямой поток в словаре страницы спецификацией запрещён, но
            // разборщик его принимает — прочитаем и его.
            Object::Stream(stream) => streams.push(("прямой поток".to_string(), stream)),
            Object::Null => {}
            other => {
                return Err(AppError::msg(format!(
                    "В /Contents лежит {}, а ожидался поток",
                    other.enum_variant()
                )))
            }
        }
    }
    Ok(streams)
}

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(&Object::Null),
        other => other,
    }
}

/// Параметры фильтра номер `index`: `/DecodeParms` — словарь при одном
/// фильтре или массив по фильтру на элемент.
fn decode_params(doc: &Document, stream: &Stream, index: usize) -> Option<Object> {
    let params = resolve(doc, stream.dict.get(b"DecodeParms").ok()?);
    let param = match params {
        Object::Array(items) => resolve(doc, items.get(index)?),
        dict @ Object::Dictionary(_) if index == 0 => dict,
        _ => return None,
    };
    matches!(param, Object::Dictionary(_)).then(|| param.clone())
}

fn has_predictor(param: &Option<Object>) -> bool {
    param
        .as_ref()
        .and_then(|p| p.as_dict().ok())
        .and_then(|d| d.get(b"Predictor").ok())
        .and_then(|p| p.as_i64().ok())
        .is_some_and(|p| p > 1)
}

fn bomb(limit: usize) -> AppError {
    AppError::msg(format!(
        "Содержимое страницы разжимается больше чем в {} МБ — похоже на испорченный \
         или злонамеренный файл, распаковка остановлена",
        limit / (1024 * 1024)
    ))
}

/// Распаковка до конца потока или до ошибки.
///
/// Низкоуровневый `Decompress`, а не `flate2::read::ZlibDecoder`: у того
/// обрыв входа — это ошибка чтения, а нам нужен сам обрыв: начало потока
/// плюс предупреждение, а не отказ. Здесь конец засчитывается только по
/// `StreamEnd`, поэтому недожатка и видна как «поток оборван».
///
/// `Err` — только «бомба»; порча возвращается вторым значением.
fn run_inflate(data: &[u8], zlib: bool, limit: usize) -> AppResult<(Vec<u8>, Option<String>)> {
    use flate2::{Decompress, FlushDecompress, Status};
    let mut decoder = Decompress::new(zlib);
    let mut out: Vec<u8> = Vec::new();
    loop {
        if out.len() > limit {
            return Err(bomb(limit));
        }
        // `decompress_vec` пишет только в запас ёмкости и сам его не растит.
        out.reserve(64 * 1024);
        let (before_in, before_out) = (decoder.total_in(), decoder.total_out());
        let input = &data[(decoder.total_in() as usize).min(data.len())..];
        match decoder.decompress_vec(input, &mut out, FlushDecompress::None) {
            Ok(Status::StreamEnd) => return Ok((out, None)),
            Ok(_) if decoder.total_in() == before_in && decoder.total_out() == before_out => {
                // Места на выходе вдоволь, а сдвига нет — вход кончился
                // раньше, чем поток.
                return Ok((out, Some("поток оборван".to_string())));
            }
            Ok(_) => {}
            Err(error) => return Ok((out, Some(error.to_string()))),
        }
    }
}

/// Flate без снисхождения: неполная распаковка — предупреждение, а не
/// молчание.
fn inflate(data: &[u8], limit: usize, label: &str, warnings: &mut Vec<String>) -> AppResult<Vec<u8>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let (mut out, problem) = run_inflate(data, true, limit)?;
    let Some(error) = problem else {
        return Ok(out);
    };

    // Заголовок zlib испорчен (так бывает у зашифрованных файлов старых
    // генераторов) — пробуем голый deflate, как это делает и `lopdf`.
    if out.is_empty() && data.len() > 2 {
        let (raw, second) = run_inflate(&data[2..], false, limit)?;
        if second.is_none() && !raw.is_empty() {
            warnings.push(format!(
                "Поток {label}: заголовок zlib испорчен, данные прочитаны без него"
            ));
            return Ok(raw);
        }
        if raw.len() > out.len() {
            out = raw;
        }
    }
    warnings.push(format!(
        "Поток {label} распакован с ошибкой ({error}): прочитано {} байт. Если это не вся \
         страница, хвост в файле нечитаем — при записи он пропадёт, как не виден он и сейчас",
        out.len()
    ));
    Ok(out)
}

fn hex_decode(data: &[u8], label: &str) -> AppResult<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for &byte in data {
        if byte == b'>' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let digit = (byte as char).to_digit(16).ok_or_else(|| {
            AppError::msg(format!("Поток {label}: в ASCIIHex встретился байт 0x{byte:02X}"))
        })? as u8;
        match high.take() {
            Some(h) => out.push(h << 4 | digit),
            None => high = Some(digit),
        }
    }
    // Нечётная последняя цифра — как будто за ней стоит ноль (7.4.2).
    if let Some(h) = high {
        out.push(h << 4);
    }
    Ok(out)
}

/// Снимает фильтры с одного потока.
fn decode_stream(
    doc: &Document,
    stream: &Stream,
    label: &str,
    limit: usize,
    filters_seen: &mut Vec<String>,
    warnings: &mut Vec<String>,
) -> AppResult<Vec<u8>> {
    let filters: Vec<Vec<u8>> = if stream.dict.has(b"Filter") {
        stream
            .filters()
            .map_err(|e| AppError::msg(format!("Поток {label}: непонятный /Filter ({e})")))?
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect()
    } else {
        Vec::new()
    };

    let mut data = stream.content.clone();
    if filters.is_empty() && data.len() > limit {
        return Err(bomb(limit));
    }
    for (index, filter) in filters.iter().enumerate() {
        let name = String::from_utf8_lossy(filter).to_string();
        if !filters_seen.contains(&name) {
            filters_seen.push(name.clone());
        }
        let param = decode_params(doc, stream, index);
        data = match filter.as_slice() {
            b"FlateDecode" if !has_predictor(&param) => inflate(&data, limit, label, warnings)?,
            b"ASCIIHexDecode" => hex_decode(&data, label)?,
            // Предиктор у содержимого страницы — почти небывальщина, а
            // ASCII85 и LZW `lopdf` разбирает честно: отдаём ему по одному
            // фильтру за раз.
            b"FlateDecode" | b"LZWDecode" | b"ASCII85Decode" => {
                let mut single = Stream::new(dictionary! { "Filter" => Object::Name(filter.clone()) }, data);
                if let Some(param) = param {
                    single.dict.set("DecodeParms", param);
                }
                single
                    .decompressed_content_with_limit(limit)
                    .map_err(|e| AppError::msg(format!("Поток {label}: {name} не снимается ({e})")))?
            }
            _ => {
                return Err(AppError::msg(format!(
                    "Поток {label} сжат фильтром {name}, который для содержимого страницы \
                     не поддерживается"
                )))
            }
        };
        if data.len() > limit {
            return Err(bomb(limit));
        }
    }
    Ok(data)
}

/// Один поток — форма, пакет XMP, шаблон XFA — тем же строгим разбором, что
/// и содержимое страницы. Непустые предупреждения значат, что распаковка
/// неполная или сомнительная: записывать такое обратно нельзя.
pub fn read_stream(doc: &Document, stream: &Stream, label: &str) -> AppResult<(Vec<u8>, Vec<String>)> {
    let mut filters = Vec::new();
    let mut warnings = Vec::new();
    let bytes = decode_stream(doc, stream, label, MAX_CONTENT_BYTES, &mut filters, &mut warnings)?;
    Ok((bytes, warnings))
}

/// Содержимое страницы: все потоки, распакованные и склеенные.
///
/// Между потоками ставится перевод строки: спецификация делит их только по
/// границам лексем, и без разделителя `Q` в конце одного и `q` в начале
/// другого слиплись бы в незнакомый оператор `Qq`.
pub fn read_raw(doc: &Document, page_id: ObjectId) -> AppResult<RawContent> {
    read_raw_with_limit(doc, page_id, MAX_CONTENT_BYTES)
}

fn read_raw_with_limit(doc: &Document, page_id: ObjectId, limit: usize) -> AppResult<RawContent> {
    let mut warnings = Vec::new();
    let streams = content_streams(doc, page_id, &mut warnings)?;
    let mut bytes = Vec::new();
    let mut filters = Vec::new();
    let mut encoded = 0usize;
    for (index, (label, stream)) in streams.iter().enumerate() {
        encoded += stream.content.len();
        let remaining = limit.saturating_sub(bytes.len());
        let decoded = decode_stream(doc, stream, label, remaining, &mut filters, &mut warnings)?;
        if index > 0 {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(&decoded);
        if bytes.len() > limit {
            return Err(bomb(limit));
        }
    }
    Ok(RawContent {
        bytes,
        streams: streams.len() as u32,
        filters,
        encoded_bytes: encoded,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Запись
// ---------------------------------------------------------------------------

/// Разбирается ли поток целиком.
///
/// Проверка — строгим разборщиком `lopdf`: он отвергает недочитанный хвост.
/// Обёрнут в `catch_unwind`: на `lopdf` 0.44 разборчик паниковал на встроенной
/// картинке без `/CS`, и паника из разбора чужого файла не должна валить
/// приложение.
pub fn parses(bytes: &[u8]) -> bool {
    std::panic::catch_unwind(|| Content::decode_strict(bytes).is_ok()).unwrap_or(false)
}

/// Ставит на страницу новый поток содержимого вместо прежних.
///
/// Поток — **новый объект**, а не правка старого: тот может быть общим у
/// нескольких страниц, и правка на месте протекла бы на все. Старые потоки,
/// на которые больше никто не ссылается, вычистит `pdfdoc::save`.
pub fn replace_page_content(doc: &mut Document, page_id: ObjectId, bytes: Vec<u8>) -> AppResult<ObjectId> {
    let mut stream = Stream::new(dictionary! {}, bytes);
    // `compress` ставит FlateDecode, только если выигрыш есть: у потока в
    // десяток байтов фильтр был бы длиннее выигрыша.
    stream
        .compress()
        .map_err(|e| AppError::msg(format!("Не удалось сжать поток: {e}")))?;
    let id = doc.add_object(stream);
    doc.get_dictionary_mut(page_id)?
        .set("Contents", Object::Reference(id));
    Ok(id)
}

/// Проверяет и ставит изменённое содержимое.
///
/// Синтаксис проверяется, но отвергается только **новая** поломка: если
/// строгий разборщик не принимает и исходный поток (так бывает у файлов
/// небрежных генераторов), правка проходит с предупреждением — иначе такую
/// страницу нельзя было бы поправить вовсе.
pub fn apply_text(doc: &mut Document, page_id: ObjectId, text: &str) -> AppResult<(usize, Vec<String>)> {
    let bytes = latin1_bytes(text)?;
    let mut warnings = Vec::new();
    if !parses(&bytes) {
        let original = read_raw(doc, page_id)?;
        if parses(&original.bytes) {
            return Err(AppError::msg(
                "Поток содержимого не разбирается: проверьте скобки строк `( )`, массивов \
                 `[ ]` и словарей `<< >>`. Исходная страница разбиралась, поэтому правка \
                 не записана",
            ));
        }
        warnings.push(
            "Поток не проходит строгую проверку синтаксиса, но и исходный не проходил — \
             правка записана"
                .to_string(),
        );
    }
    let size = bytes.len();
    replace_page_content(doc, page_id, bytes)?;
    Ok((size, warnings))
}

// ---------------------------------------------------------------------------
// Файловые обёртки для команд
// ---------------------------------------------------------------------------

/// Содержимое страницы документа для окна правки.
pub fn read(source: &SourceRef, page: u32) -> AppResult<PageContent> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    let raw = read_raw(&doc, page_id)?;
    Ok(PageContent {
        page,
        text: latin1_text(&raw.bytes),
        streams: raw.streams,
        filters: raw.filters,
        encoded_bytes: raw.encoded_bytes,
        decoded_bytes: raw.bytes.len(),
        warnings: raw.warnings,
    })
}

/// Записывает изменённое содержимое страницы в новый файл.
pub fn write(source: &SourceRef, page: u32, text: &str, output: &Path) -> AppResult<ContentReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    let (decoded_bytes, warnings) = apply_text(&mut doc, page_id, text)?;
    let encoded_bytes = read_encoded_len(&doc, page_id);
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    for warning in &warnings {
        outcome = outcome.note(warning.clone());
    }
    Ok(ContentReport {
        outcome,
        decoded_bytes,
        encoded_bytes,
        warnings,
    })
}

fn read_encoded_len(doc: &Document, page_id: ObjectId) -> usize {
    let mut ignored = Vec::new();
    content_streams(doc, page_id, &mut ignored)
        .map(|streams| streams.iter().map(|(_, s)| s.content.len()).sum())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn deflate(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn flate_stream(bytes: &[u8]) -> Stream {
        Stream::new(dictionary! { "Filter" => "FlateDecode" }, deflate(bytes))
    }

    /// Документ из страниц с заданным `/Contents`. Потоки заводятся заранее,
    /// чтобы на них можно было сослаться из нескольких страниц.
    fn document(contents: impl FnOnce(&mut Document) -> Vec<Object>) -> (Document, Vec<ObjectId>) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let values = contents(&mut doc);
        let mut kids = Vec::new();
        for value in values {
            let mut page = dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages_id),
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            };
            if !matches!(value, Object::Null) {
                page.set("Contents", value);
            }
            kids.push(doc.add_object(page));
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
                "Count" => kids.len() as i64,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, kids)
    }

    const PAGE: &[u8] = b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET";

    #[test]
    fn a_flate_page_reads_as_plain_operators_and_writes_back() {
        let (mut doc, pages) = document(|doc| vec![Object::Reference(doc.add_object(flate_stream(PAGE)))]);
        let raw = read_raw(&doc, pages[0]).unwrap();
        assert_eq!(raw.bytes, PAGE);
        assert_eq!(raw.filters, ["FlateDecode"]);
        assert!(raw.warnings.is_empty());

        let edited = latin1_text(&raw.bytes).replace("Hello", "World");
        apply_text(&mut doc, pages[0], &edited).unwrap();
        assert_eq!(read_raw(&doc, pages[0]).unwrap().bytes, edited.as_bytes());
    }

    #[test]
    fn a_shared_stream_changes_only_on_the_edited_page() {
        let (mut doc, pages) = document(|doc| {
            let shared = Object::Reference(doc.add_object(flate_stream(PAGE)));
            vec![shared.clone(), shared]
        });
        apply_text(&mut doc, pages[0], "0 0 m 10 10 l S").unwrap();
        assert_eq!(read_raw(&doc, pages[0]).unwrap().bytes, b"0 0 m 10 10 l S");
        assert_eq!(read_raw(&doc, pages[1]).unwrap().bytes, PAGE, "соседняя страница не должна измениться");
    }

    /// `/Contents` — ссылка на массив. Именно здесь штатный
    /// `change_page_content` молча ничего не записывает.
    #[test]
    fn contents_behind_a_reference_to_an_array_are_read_and_replaced() {
        let (mut doc, pages) = document(|doc| {
            let first = doc.add_object(flate_stream(b"q 1 0 0 1 5 5 cm"));
            let second = doc.add_object(Stream::new(dictionary! {}, b"0 0 m Q".to_vec()));
            let array = doc.add_object(Object::Array(vec![Object::Reference(first), Object::Reference(second)]));
            vec![Object::Reference(array)]
        });
        let raw = read_raw(&doc, pages[0]).unwrap();
        assert_eq!(raw.bytes, b"q 1 0 0 1 5 5 cm\n0 0 m Q");
        assert_eq!(raw.streams, 2);

        apply_text(&mut doc, pages[0], "1 w").unwrap();
        assert_eq!(read_raw(&doc, pages[0]).unwrap().bytes, b"1 w");
    }

    /// Каждый байт от 0 до 255 возвращается тем же байтом: двоичные данные
    /// встроенной картинки и коды шрифта в строках переживают оборот.
    #[test]
    fn every_byte_survives_the_latin1_round_trip() {
        let all: Vec<u8> = (0..=255u8).collect();
        assert_eq!(latin1_bytes(&latin1_text(&all)).unwrap(), all);
    }

    #[test]
    fn a_character_beyond_latin1_is_refused_with_its_position() {
        let error = latin1_bytes("BT\n(Привет) Tj").unwrap_err().to_string();
        assert!(error.contains("Строка 2") && error.contains("«П»"), "{error}");
    }

    /// Обрезанный Flate: `lopdf` вернул бы начало как успех, мы — с
    /// предупреждением.
    #[test]
    fn a_truncated_flate_stream_is_read_with_a_warning() {
        let long: Vec<u8> = (0..4000).flat_map(|i| format!("{i} {i} m ").into_bytes()).collect();
        let packed = deflate(&long);
        let cut = packed[..packed.len() / 2].to_vec();
        let (doc, pages) = document(|doc| {
            vec![Object::Reference(doc.add_object(Stream::new(dictionary! { "Filter" => "FlateDecode" }, cut)))]
        });
        let raw = read_raw(&doc, pages[0]).unwrap();
        assert!(!raw.warnings.is_empty(), "потеря хвоста обязана быть видна");
        assert!(raw.bytes.len() < long.len());
        assert!(long.starts_with(&raw.bytes));

        // Та же обрезка через `flate2::read` теперь сообщает об обрыве, а не
        // прячет его. Свой разбор нужен ради двух вещей: потолка распаковки
        // («бомба» обязана остановиться) и того, что начало потока отдаётся
        // с предупреждением, а не ошибкой.
        use std::io::Read;
        let mut silent = Vec::new();
        let result = flate2::read::ZlibDecoder::new(&packed[..packed.len() / 2]).read_to_end(&mut silent);
        assert!(result.is_err(), "flate2 перестал сообщать об обрыве — можно упростить `run_inflate`");
        assert!(long.starts_with(&silent), "начало потока flate2 отдаёт как есть");
    }

    #[test]
    fn a_decompression_bomb_stops_at_the_limit() {
        let zeros = vec![b' '; 1 << 20];
        let (doc, pages) = document(|doc| vec![Object::Reference(doc.add_object(flate_stream(&zeros)))]);
        assert!(read_raw_with_limit(&doc, pages[0], 64 * 1024).is_err());
        assert!(read_raw_with_limit(&doc, pages[0], 2 << 20).is_ok());
    }

    #[test]
    fn a_chain_of_hex_and_flate_is_unwound_in_order() {
        let hex: String = deflate(PAGE).iter().map(|b| format!("{b:02x}")).collect();
        let (doc, pages) = document(|doc| {
            vec![Object::Reference(doc.add_object(Stream::new(
                dictionary! { "Filter" => vec![Object::from("ASCIIHexDecode"), Object::from("FlateDecode")] },
                format!("{hex}>").into_bytes(),
            )))]
        });
        let raw = read_raw(&doc, pages[0]).unwrap();
        assert_eq!(raw.bytes, PAGE);
        assert_eq!(raw.filters, ["ASCIIHexDecode", "FlateDecode"]);
    }

    #[test]
    fn a_page_without_contents_reads_empty_and_can_be_filled() {
        let (mut doc, pages) = document(|_| vec![Object::Null]);
        assert!(read_raw(&doc, pages[0]).unwrap().bytes.is_empty());
        apply_text(&mut doc, pages[0], "0 0 m").unwrap();
        assert_eq!(read_raw(&doc, pages[0]).unwrap().bytes, b"0 0 m");
    }

    /// Встроенная картинка проходит транспорт байт в байт.
    #[test]
    fn an_inline_image_goes_through_untouched() {
        let page: &[u8] = b"q 10 0 0 10 0 0 cm BI /W 2 /H 1 /BPC 8 /CS /G ID \x80\xff EI Q";
        let (mut doc, pages) = document(|doc| vec![Object::Reference(doc.add_object(flate_stream(page)))]);
        let text = latin1_text(&read_raw(&doc, pages[0]).unwrap().bytes);
        apply_text(&mut doc, pages[0], &text.replace("10 0 0 10", "20 0 0 20")).unwrap();
        let after = read_raw(&doc, pages[0]).unwrap().bytes;
        assert_eq!(after, b"q 20 0 0 20 0 0 cm BI /W 2 /H 1 /BPC 8 /CS /G ID \x80\xff EI Q");
    }

    /// Канарейка: `lopdf` 0.47 научился хранить встроенную картинку — но
    /// только такую, у которой разборщик понимает словарь. Картинку без `/CS`
    /// (или с фильтром, или с незнакомым цветовым пространством) он не
    /// понимает и **не ругается**: проходит дальше, молча выбросив её данные.
    /// Правило «страницу не пересобирать» из-за этого остаётся в силе.
    #[test]
    fn lopdf_keeps_a_readable_inline_image_but_drops_an_unreadable_one() {
        // Картинка с общепринятыми сокращениями переживает оборот целиком.
        let page: &[u8] = b"q BI /W 2 /H 1 /BPC 8 /CS /G ID \x80\xff EI Q";
        let decoded = Content::decode(page).unwrap();
        let encoded = decoded.encode().unwrap();
        assert!(
            encoded.windows(2).any(|w| w == b"ID"),
            "lopdf выбросил встроенную картинку: {:?}",
            String::from_utf8_lossy(&encoded)
        );
        assert!(
            encoded.windows(2).any(|w| w == b"\x80\xff"),
            "данные картинки не пережили оборот: {:?}",
            String::from_utf8_lossy(&encoded)
        );

        // А картинка без `/CS` — молча выброшенная: в потоке остаётся один
        // оператор `BI` без данных.
        let blind: &[u8] = b"BI /W 1 /H 1 /BPC 8 ID \x01 EI";
        let decoded = Content::decode(blind).unwrap();
        let encoded = decoded.encode().unwrap();
        assert!(
            !encoded.windows(2).any(|w| w == b"ID"),
            "картинка без /CS не должна попасть в поток: {:?}",
            String::from_utf8_lossy(&encoded)
        );
    }

    #[test]
    fn a_new_syntax_error_is_refused_but_an_old_one_is_tolerated() {
        let (mut doc, pages) = document(|doc| {
            let good = doc.add_object(flate_stream(PAGE));
            let bad = doc.add_object(flate_stream(b"BT (unclosed Tj ET"));
            vec![Object::Reference(good), Object::Reference(bad)]
        });
        assert!(apply_text(&mut doc, pages[0], "BT (Hello Tj ET").is_err());
        assert_eq!(read_raw(&doc, pages[0]).unwrap().bytes, PAGE, "отвергнутая правка не записывается");

        let (_, warnings) = apply_text(&mut doc, pages[1], "BT (still unclosed Tj ET").unwrap();
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn an_unknown_filter_is_an_error_not_garbage() {
        let (doc, pages) = document(|doc| {
            vec![Object::Reference(doc.add_object(Stream::new(
                dictionary! { "Filter" => "RunLengthDecode" },
                vec![0, b'a', 128],
            )))]
        });
        let error = read_raw(&doc, pages[0]).unwrap_err().to_string();
        assert!(error.contains("RunLengthDecode"), "{error}");
    }
}
