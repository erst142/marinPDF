//! Анонимизация вне листа: закладки, свойства, XMP, ссылки, примечания,
//! поля формы, вложения и дерево структуры.
//!
//! Цензура работает по зонам на странице: что нашлось в тексте листа, то
//! вырезается из содержимого и закрывается плашкой. Но та же фамилия обычно
//! лежит в файле ещё в десятке мест, которых на листе не видно: в заголовке
//! закладки, в свойствах документа и в их копии в XMP, в адресе ссылки
//! (`mailto:`), в тексте примечания, в имени вложения, в замещающем тексте
//! дерева структуры (`/ActualText`, `/Alt`, `/E`) и в свойствах `BDC` прямо в
//! потоке страницы. Любая читалка или `pdftotext` достаёт их за секунду.
//!
//! Здесь те же правила — шаблоны, выражения, точный текст — прогоняются по
//! этим местам. Что делать с находкой, решено вместе с пользователем
//! (2026-10-28):
//!
//! * текст, который читают как текст (закладка, свойство, XMP, дерево
//!   структуры, `BDC`, значение поля без виджета), остаётся, а совпавший
//!   кусок заменяется на [`MASK`];
//! * ссылка с таким адресом и примечание с таким текстом снимаются целиком:
//!   испорченный адрес бесполезен, а примечание обсуждает то, что прячут;
//! * вложение с таким именем удаляется вместе с файлом — его содержимое не
//!   проверить;
//! * поле формы, значение которого видно на виджете, закрывается плашкой, как
//!   текст листа ([`widget_hits`]).
//!
//! Искать вне листа надо всегда, без выключателя: оставленную в закладке
//! фамилию не заметят, и выключатель скорее навредил бы. Привязанное к
//! страницам (примечания, ссылки, поля, потоки страниц) подчиняется
//! выбранному диапазону страниц, общее для документа — нет.
//!
//! Образец для сверки — `clearStructText` в `src/pdf/src/core/redact.js`
//! HeyPuter/everything (MIT). Там замещающий текст снимается у элементов, чьи
//! глифы ушли под плашку, то есть по месту; здесь — по правилам.
//!
//! Всё это делается через `lopdf` и **до** PDFium: движок переносит в
//! результат то, что прочитал, и правка после него потребовала бы второго
//! прохода по файлу.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};
use serde::Serialize;

use crate::editor::content;
use crate::editor::tokens::{self, Operand};
use crate::ops::privacy::{self, CompiledRule, RedactionHit};
use crate::ops::BoxRect;
use crate::pdfdoc::{self, Rect};

/// Чем заменяется совпавший кусок текста вне листа.
///
/// Длина постоянная: замена по длине совпадения выдавала бы длину фамилии.
pub const MASK: &str = "[скрыто]";

/// Предел глубины для деревьев и цепочек: в испорченном файле они бывают
/// замкнутыми.
const MAX_DEPTH: usize = 64;

/// Находка вне листа — для предпросмотра и отчёта.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OffPageHit {
    /// Где нашлось: «Закладка», «Свойства документа: автор», «Ссылка»…
    pub place: String,
    /// Страница — у того, что к ней привязано.
    pub page: Option<u32>,
    /// Что совпало.
    pub preview: String,
    /// Какое правило.
    pub source: String,
    /// Снято целиком (ссылка, примечание, вложение), а не заменено на
    /// «[скрыто]».
    pub removed: bool,
}

/// Совпадение правила.
pub(crate) struct Found {
    rule: String,
    text: String,
}

/// Все совпадения всех правил в тексте.
fn find_all(rules: &[CompiledRule], text: &str) -> Vec<Found> {
    rules
        .iter()
        .flat_map(|rule| {
            rule.find_iter(text)
                .filter(|m| !m.as_str().is_empty())
                .map(move |m| Found {
                    rule: rule.label.clone(),
                    text: m.as_str().to_string(),
                })
        })
        .collect()
}

/// Текст с совпадениями, заменёнными на [`MASK`], и сами совпадения.
/// `None` — заменять нечего.
///
/// Правила идут по очереди, каждое — по уже заменённому тексту: так два
/// правила, нашедшие одно и то же, не дают двух масок подряд.
pub(crate) fn mask_text(rules: &[CompiledRule], text: &str) -> Option<(String, Vec<Found>)> {
    let mut current = text.to_string();
    let mut found = Vec::new();
    for rule in rules {
        let mut out = String::with_capacity(current.len());
        let mut last = 0;
        let mut replaced = false;
        for m in rule.find_iter(&current) {
            // Пустое совпадение (выражение вроде `x*`) вставило бы маску
            // между каждыми двумя буквами.
            if m.as_str().is_empty() {
                continue;
            }
            out.push_str(&current[last..m.start()]);
            out.push_str(MASK);
            last = m.end();
            replaced = true;
            found.push(Found {
                rule: rule.label.clone(),
                text: m.as_str().to_string(),
            });
        }
        if replaced {
            out.push_str(&current[last..]);
            current = out;
        }
    }
    (!found.is_empty()).then_some((current, found))
}

/// Текстовая строка PDF — только через `decode_text_string`: кириллица там
/// почти всегда в UTF-16BE с меткой порядка байтов.
fn text_of(object: &Object) -> Option<String> {
    let Object::String(bytes, _) = object else {
        return None;
    };
    Some(lopdf::decode_text_string(object).unwrap_or_else(|_| String::from_utf8_lossy(bytes).into_owned()))
}

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(object),
        other => other,
    }
}

fn dict_of(object: &Object) -> Option<&Dictionary> {
    match object {
        Object::Dictionary(dict) => Some(dict),
        Object::Stream(stream) => Some(&stream.dict),
        _ => None,
    }
}

fn dict_of_mut(object: &mut Object) -> Option<&mut Dictionary> {
    match object {
        Object::Dictionary(dict) => Some(dict),
        Object::Stream(stream) => Some(&mut stream.dict),
        _ => None,
    }
}

fn name_of<'a>(dict: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    dict.get(key).and_then(Object::as_name).ok()
}

/// Где лежит словарь, найденный по пути ключей от объекта `owner`: ссылки
/// по дороге разыменовываются. Нужен, чтобы править словарь, вложенный прямо
/// в другой, — а такими бывают и `/Resources`, и `/Properties`, и `/Names`.
fn locate(doc: &Document, owner: ObjectId, path: &[&[u8]]) -> Option<(ObjectId, Vec<Vec<u8>>)> {
    let mut owner = owner;
    let mut inner: Vec<Vec<u8>> = Vec::new();
    for key in path {
        let mut dict = dict_of(doc.get_object(owner).ok()?)?;
        for step in &inner {
            dict = dict.get(step).ok()?.as_dict().ok()?;
        }
        match dict.get(key).ok()? {
            Object::Reference(id) => {
                owner = *id;
                inner.clear();
            }
            Object::Dictionary(_) => inner.push(key.to_vec()),
            _ => return None,
        }
    }
    Some((owner, inner))
}

fn dict_at<'a>(doc: &'a Document, owner: ObjectId, path: &[&[u8]]) -> Option<&'a Dictionary> {
    let (owner, inner) = locate(doc, owner, path)?;
    let mut dict = dict_of(doc.get_object(owner).ok()?)?;
    for step in &inner {
        dict = dict.get(step).ok()?.as_dict().ok()?;
    }
    Some(dict)
}

fn dict_at_mut<'a>(doc: &'a mut Document, owner: ObjectId, path: &[&[u8]]) -> Option<&'a mut Dictionary> {
    let (owner, inner) = locate(doc, owner, path)?;
    let mut dict = dict_of_mut(doc.get_object_mut(owner).ok()?)?;
    for step in &inner {
        dict = dict.get_mut(step).ok()?.as_dict_mut().ok()?;
    }
    Some(dict)
}

fn catalog_id(doc: &Document) -> Option<ObjectId> {
    doc.trailer.get(b"Root").and_then(Object::as_reference).ok()
}

/// Ссылки на объекты, лежащие в массиве (прямом или по ссылке).
fn references(doc: &Document, value: &Object) -> Vec<ObjectId> {
    match resolve(doc, value) {
        Object::Array(items) => items.iter().filter_map(|item| item.as_reference().ok()).collect(),
        _ => Vec::new(),
    }
}

/// Собирает находки и правит строки на месте.
struct Collector<'r> {
    rules: &'r [CompiledRule],
    hits: Vec<OffPageHit>,
    /// Страницы, чей поток не удалось распаковать: их не смотрели.
    unreadable: Vec<u32>,
}

impl Collector<'_> {
    /// Страница, которую не удалось проверить.
    ///
    /// Поток, который не распаковался, не переписывается: потерялся бы
    /// хвост страницы. Но молчать об этом нельзя — человек видит пустой
    /// отчёт и считает документ чистым.
    fn unreadable(&mut self, page: u32) {
        if !self.unreadable.contains(&page) {
            self.unreadable.push(page);
        }
    }

    fn note(&mut self, found: Vec<Found>, place: &str, page: Option<u32>, removed: bool) {
        for Found { rule, text } in found {
            self.hits.push(OffPageHit {
                place: place.to_string(),
                page,
                preview: text,
                source: rule,
                removed,
            });
        }
    }

    /// Заменяет совпадения в текстовой строке. Не строка — не трогает.
    fn mask(&mut self, value: &mut Object, place: &str, page: Option<u32>) -> bool {
        let Some(text) = text_of(value) else {
            return false;
        };
        let Some((masked, found)) = mask_text(self.rules, &text) else {
            return false;
        };
        *value = pdfdoc::text_string(&masked);
        self.note(found, place, page, false);
        true
    }

    /// Строковые значения ключей словаря. Значение-ссылка возвращается: её
    /// объект правится отдельно ([`Self::mask_objects`]), когда словарь уже
    /// отпущен.
    fn mask_keys(&mut self, dict: &mut Dictionary, keys: &[(&[u8], &str)], page: Option<u32>) -> Vec<(ObjectId, String)> {
        let mut later = Vec::new();
        for (key, place) in keys {
            match dict.get_mut(key) {
                Ok(Object::Reference(id)) => later.push((*id, place.to_string())),
                Ok(Object::Array(items)) => {
                    // Значение поля со списком — массив строк.
                    for item in items {
                        self.mask(item, place, page);
                    }
                }
                Ok(value) => {
                    self.mask(value, place, page);
                }
                Err(_) => {}
            }
        }
        later
    }

    fn mask_objects(&mut self, doc: &mut Document, later: Vec<(ObjectId, String)>, page: Option<u32>) {
        for (id, place) in later {
            if let Ok(value) = doc.get_object_mut(id) {
                self.mask(value, &place, page);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Вход
// ---------------------------------------------------------------------------

/// Что нашлось вне листа и что осталось непроверенным.
pub(crate) struct OffPageClean {
    /// Находки — для предпросмотра и отчёта.
    pub hits: Vec<OffPageHit>,
    /// Страницы, чей поток не удалось распаковать: их не смотрели.
    pub unreadable: Vec<u32>,
}

/// Чистит всё вне листа и говорит, что нашлось.
///
/// `targets` — выбранные страницы с единицы. Аннотации, задетые зонами,
/// к этому моменту уже сняты (`privacy::remove_annotations_in_zones`), поэтому
/// их текст сюда не попадает и в отчёте не двоится.
pub(crate) fn clean(doc: &mut Document, rules: &[CompiledRule], targets: &[u32]) -> OffPageClean {
    let mut c = Collector {
        rules,
        hits: Vec::new(),
        unreadable: Vec::new(),
    };
    if rules.is_empty() {
        return OffPageClean {
            hits: c.hits,
            unreadable: c.unreadable,
        };
    }
    clean_info(doc, &mut c);
    clean_xml_streams(doc, &mut c);
    clean_outlines(doc, &mut c);
    clean_open_action(doc, &mut c);
    clean_annotations(doc, targets, &mut c);
    clean_attachments(doc, &mut c);
    clean_structure(doc, &mut c);
    clean_page_streams(doc, targets, &mut c);
    clean_orphan_fields(doc, &mut c);
    OffPageClean {
        hits: c.hits,
        unreadable: c.unreadable,
    }
}

// ---------------------------------------------------------------------------
// Свойства документа
// ---------------------------------------------------------------------------

fn info_label(key: &[u8]) -> String {
    match key {
        b"Title" => "заголовок".into(),
        b"Author" => "автор".into(),
        b"Subject" => "тема".into(),
        b"Keywords" => "ключевые слова".into(),
        b"Creator" => "программа".into(),
        b"Producer" => "производитель".into(),
        other => String::from_utf8_lossy(other).into_owned(),
    }
}

fn clean_info(doc: &mut Document, c: &mut Collector) {
    let info = doc.trailer.get(b"Info").ok().cloned();
    let later = {
        let dict = match info {
            Some(Object::Reference(id)) => doc.get_object_mut(id).ok().and_then(dict_of_mut),
            Some(Object::Dictionary(_)) => doc.trailer.get_mut(b"Info").ok().and_then(|o| o.as_dict_mut().ok()),
            _ => None,
        };
        let Some(dict) = dict else { return };
        let keys: Vec<Vec<u8>> = dict.iter().map(|(key, _)| key.clone()).collect();
        let mut later = Vec::new();
        for key in keys {
            let place = format!("Свойства документа: {}", info_label(&key));
            later.extend(c.mask_keys(dict, &[(key.as_slice(), place.as_str())], None));
        }
        later
    };
    c.mask_objects(doc, later, None);
}

// ---------------------------------------------------------------------------
// XMP и XFA
// ---------------------------------------------------------------------------

/// Заменяет совпадения в тексте элементов и значениях атрибутов XML.
///
/// Разметку не трогает: выражение пользователя вроде `Петров.*` в сыром XML
/// съело бы закрывающие теги, и пакет XMP перестал бы разбираться. Свойства
/// XMP бывают и элементами, и атрибутами (`pdf:Producer="…"`), поэтому
/// смотрятся оба. Комментарии и инструкции (`<?xpacket …?>`) копируются как
/// есть, сущности (`&amp;`, `&#1055;`) раскрываются перед поиском.
pub(crate) fn mask_xml(rules: &[CompiledRule], xml: &str) -> Option<(String, Vec<Found>)> {
    let mut out = String::with_capacity(xml.len());
    let mut found = Vec::new();
    let mut rest = xml;
    while !rest.is_empty() {
        let lt = rest.find('<').unwrap_or(rest.len());
        mask_xml_text(rules, &rest[..lt], false, &mut out, &mut found);
        rest = &rest[lt..];
        if rest.is_empty() {
            break;
        }

        let verbatim = if rest.starts_with("<!--") {
            Some("-->")
        } else if rest.starts_with("<?") {
            Some("?>")
        } else {
            None
        };
        if let Some(close) = verbatim {
            let end = rest.find(close).map_or(rest.len(), |at| at + close.len());
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        if let Some(body) = rest.strip_prefix("<![CDATA[") {
            let end = body.find("]]>").unwrap_or(body.len());
            out.push_str("<![CDATA[");
            match mask_text(rules, &body[..end]) {
                Some((masked, more)) if !masked.contains("]]>") => {
                    out.push_str(&masked);
                    found.extend(more);
                }
                _ => out.push_str(&body[..end]),
            }
            let tail = &body[end..];
            let skip = if tail.starts_with("]]>") { 3 } else { tail.len() };
            out.push_str(&tail[..skip]);
            rest = &tail[skip..];
            continue;
        }

        // Тег: до `>` вне кавычек, значения атрибутов — через поиск.
        let bytes = rest.as_bytes();
        let mut quote: Option<u8> = None;
        let mut value_start = 0;
        let mut copied = 0;
        let mut at = 0;
        while at < bytes.len() {
            let byte = bytes[at];
            match quote {
                Some(q) if byte == q => {
                    out.push_str(&rest[copied..value_start]);
                    mask_xml_text(rules, &rest[value_start..at], true, &mut out, &mut found);
                    copied = at;
                    quote = None;
                }
                Some(_) => {}
                None if byte == b'"' || byte == b'\'' => {
                    quote = Some(byte);
                    value_start = at + 1;
                }
                None if byte == b'>' => {
                    at += 1;
                    break;
                }
                None => {}
            }
            at += 1;
        }
        out.push_str(&rest[copied..at]);
        rest = &rest[at..];
    }
    (!found.is_empty()).then_some((out, found))
}

/// Кусок текста XML: без совпадений уходит байт в байт, с совпадениями —
/// раскрытый, заменённый и экранированный заново.
fn mask_xml_text(rules: &[CompiledRule], raw: &str, attribute: bool, out: &mut String, found: &mut Vec<Found>) {
    let text = unescape_xml(raw);
    match mask_text(rules, &text) {
        Some((masked, more)) => {
            found.extend(more);
            for ch in masked.chars() {
                match ch {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '"' if attribute => out.push_str("&quot;"),
                    '\'' if attribute => out.push_str("&apos;"),
                    other => out.push(other),
                }
            }
        }
        None => out.push_str(raw),
    }
}

fn unescape_xml(raw: &str) -> Cow<'_, str> {
    if !raw.contains('&') {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let entity = tail.find(';').filter(|&semi| semi <= 12).map(|semi| (&tail[1..semi], semi));
        let decoded = entity.and_then(|(name, semi)| {
            let ch = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => name
                    .strip_prefix("#x")
                    .or_else(|| name.strip_prefix("#X"))
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse::<u32>().ok()))
                    .and_then(char::from_u32),
            };
            ch.map(|ch| (ch, semi))
        });
        match decoded {
            Some((ch, semi)) => {
                out.push(ch);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// XML из потока: UTF-8, а с меткой порядка байтов — UTF-16 (спецификация
/// XMP допускает оба). Обратно пишется UTF-8: пакет это допускает.
fn xml_from_bytes(bytes: &[u8]) -> Option<String> {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(text.to_string());
    }
    let (little, body) = match bytes {
        [0xFE, 0xFF, rest @ ..] => (false, rest),
        [0xFF, 0xFE, rest @ ..] => (true, rest),
        _ => return None,
    };
    let units: Vec<u16> = body
        .chunks_exact(2)
        .map(|pair| {
            if little {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    String::from_utf16(&units).ok()
}

/// Пакеты XMP — у каталога, страниц, картинок, форм — и шаблон XFA.
fn clean_xml_streams(doc: &mut Document, c: &mut Collector) {
    let mut streams: Vec<(ObjectId, &str)> = Vec::new();
    for (id, object) in &doc.objects {
        let Some(dict) = dict_of(object) else { continue };
        if matches!(object, Object::Stream(_))
            && (name_of(dict, b"Type") == Some(b"Metadata".as_slice()) || name_of(dict, b"Subtype") == Some(b"XML".as_slice()))
        {
            streams.push((*id, "XMP"));
        }
        if let Ok(Object::Reference(metadata)) = dict.get(b"Metadata") {
            streams.push((*metadata, "XMP"));
        }
    }
    // XFA — поток или массив «имя, поток, имя, поток…».
    if let Some(form) = catalog_id(doc).and_then(|catalog| dict_at(doc, catalog, &[b"AcroForm".as_slice()])) {
        if let Ok(xfa) = form.get(b"XFA") {
            match xfa {
                Object::Reference(id) if matches!(doc.get_object(*id), Ok(Object::Stream(_))) => {
                    streams.push((*id, "Форма XFA"));
                }
                other => streams.extend(references(doc, other).into_iter().map(|id| (id, "Форма XFA"))),
            }
        }
    }

    let mut seen = HashSet::new();
    for (id, place) in streams {
        if !seen.insert(id) {
            continue;
        }
        let decoded = match doc.get_object(id) {
            Ok(Object::Stream(stream)) => content::read_stream(doc, stream, place),
            _ => continue,
        };
        // Неполная распаковка — записывать обратно нельзя: пакет лишился бы
        // хвоста.
        let Ok((bytes, warnings)) = decoded else { continue };
        if !warnings.is_empty() {
            continue;
        }
        let Some(xml) = xml_from_bytes(&bytes) else { continue };
        let Some((masked, found)) = mask_xml(c.rules, &xml) else { continue };
        if let Ok(Object::Stream(stream)) = doc.get_object_mut(id) {
            stream.set_plain_content(masked.into_bytes());
            c.note(found, place, None, false);
        }
    }
}

// ---------------------------------------------------------------------------
// Закладки и действия
// ---------------------------------------------------------------------------

/// Адрес ссылки для поиска: проценты раскрыты, иначе кириллица и `@` в
/// `mailto:` не нашлись бы. `/URI` по спецификации — ASCII, но небрежные
/// генераторы пишут его текстовой строкой с меткой порядка байтов.
fn uri_text(object: &Object) -> Option<String> {
    let Object::String(bytes, _) = object else {
        return None;
    };
    let raw = if bytes.starts_with(&[0xFE, 0xFF]) {
        text_of(object)?
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    Some(percent_decode(&raw))
}

fn percent_decode(text: &str) -> String {
    let hex = |byte: u8| (byte as char).to_digit(16).map(|value| value as u8);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' && at + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[at + 1]), hex(bytes[at + 2])) {
                out.push(high * 16 + low);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Совпадения в адресах `URI` действия и его цепочки `/Next`.
fn uri_found(doc: &Document, action: &Object, rules: &[CompiledRule], depth: usize) -> Vec<Found> {
    if depth > MAX_DEPTH {
        return Vec::new();
    }
    match resolve(doc, action) {
        Object::Array(items) => items
            .iter()
            .flat_map(|item| uri_found(doc, item, rules, depth + 1))
            .collect(),
        Object::Dictionary(dict) => {
            let mut found = Vec::new();
            if name_of(dict, b"S") == Some(b"URI".as_slice()) {
                if let Some(uri) = dict.get(b"URI").ok().and_then(|uri| uri_text(resolve(doc, uri))) {
                    found.extend(find_all(rules, &uri));
                }
            }
            if let Ok(next) = dict.get(b"Next") {
                found.extend(uri_found(doc, next, rules, depth + 1));
            }
            found
        }
        _ => Vec::new(),
    }
}

/// Заголовки закладок — заменой; адрес в действии закладки — снятием
/// действия: сама закладка остаётся и ведёт, куда вела, если вела по листам.
fn clean_outlines(doc: &mut Document, c: &mut Collector) {
    let rules = c.rules;
    let Some(root) = catalog_id(doc).and_then(|catalog| dict_at(doc, catalog, &[b"Outlines".as_slice()])) else {
        return;
    };
    let mut stack: Vec<ObjectId> = root.get(b"First").and_then(Object::as_reference).ok().into_iter().collect();
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let (next, first, action) = match doc.get_dictionary(id) {
            Ok(dict) => (
                dict.get(b"Next").and_then(Object::as_reference).ok(),
                dict.get(b"First").and_then(Object::as_reference).ok(),
                dict.get(b"A").map(|a| uri_found(doc, a, rules, 0)).unwrap_or_default(),
            ),
            Err(_) => continue,
        };
        stack.extend(next);
        stack.extend(first);
        let Ok(dict) = doc.get_dictionary_mut(id) else { continue };
        if !action.is_empty() {
            dict.remove(b"A");
        }
        let later = c.mask_keys(dict, &[(b"Title".as_slice(), "Закладка")], None);
        if !action.is_empty() {
            c.note(action, "Закладка: адрес ссылки", None, true);
        }
        c.mask_objects(doc, later, None);
    }
}

/// Действие при открытии документа с таким адресом.
fn clean_open_action(doc: &mut Document, c: &mut Collector) {
    let Some(catalog) = catalog_id(doc) else { return };
    let found = match doc.get_dictionary(catalog).ok().and_then(|dict| dict.get(b"OpenAction").ok()) {
        Some(action) => uri_found(doc, action, c.rules, 0),
        None => return,
    };
    if found.is_empty() {
        return;
    }
    if let Ok(dict) = doc.get_dictionary_mut(catalog) {
        dict.remove(b"OpenAction");
    }
    c.note(found, "Действие при открытии", None, true);
}

// ---------------------------------------------------------------------------
// Примечания, ссылки и поля
// ---------------------------------------------------------------------------

/// Имена файла в спецификации: строка или словарь `/F`, `/UF`, `/Desc`.
fn filespec_texts(doc: &Document, spec: &Object) -> Vec<String> {
    match resolve(doc, spec) {
        string @ Object::String(..) => text_of(string).into_iter().collect(),
        Object::Dictionary(dict) => [b"F".as_slice(), b"UF", b"Desc", b"DOS", b"Mac", b"Unix"]
            .iter()
            .filter_map(|key| dict.get(key).ok())
            .filter_map(|value| text_of(resolve(doc, value)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Аннотации выбранных страниц, чей текст, автор, вложение или адрес
/// совпали, снимаются целиком — вместе с окнами и ответами.
///
/// Виджеты полей здесь не решаются: их значение видно на листе, и они уходят
/// плашкой ([`widget_hits`]).
fn clean_annotations(doc: &mut Document, targets: &[u32], c: &mut Collector) {
    let rules = c.rules;
    let hits = &mut c.hits;
    privacy::remove_annotations_where(doc, targets, |doc, page, entry| {
        if entry.subtype == b"Widget" || entry.is_popup() {
            return false;
        }
        let Some(dict) = entry.dict(doc) else { return false };

        let mut found = Vec::new();
        let mut author = false;
        for key in [b"Contents".as_slice(), b"Subj", b"T"] {
            if let Some(text) = dict.get(key).ok().and_then(|value| text_of(resolve(doc, value))) {
                let more = find_all(rules, &text);
                author |= key == b"T" && !more.is_empty();
                found.extend(more);
            }
        }
        // Форматированный текст — XHTML: ищется в тексте, не в разметке.
        if let Some(rich) = dict.get(b"RC").ok().and_then(|value| text_of(resolve(doc, value))) {
            if let Some((_, more)) = mask_xml(rules, &rich) {
                found.extend(more);
            }
        }
        if let Ok(spec) = dict.get(b"FS") {
            for name in filespec_texts(doc, spec) {
                found.extend(find_all(rules, &name));
            }
        }
        for key in [b"A".as_slice(), b"PA"] {
            if let Ok(action) = dict.get(key) {
                found.extend(uri_found(doc, action, rules, 0));
            }
        }
        if let Some(triggers) = dict.get(b"AA").ok().and_then(|value| dict_of(resolve(doc, value))) {
            for (_, action) in triggers.iter() {
                found.extend(uri_found(doc, action, rules, 0));
            }
        }
        if found.is_empty() {
            return false;
        }

        let place = match entry.subtype.as_slice() {
            b"Link" => "Ссылка",
            b"FileAttachment" => "Вложение на странице",
            b"FreeText" => "Надпись",
            _ if author => "Примечание: автор",
            _ => "Примечание",
        };
        for Found { rule, text } in found {
            hits.push(OffPageHit {
                place: place.to_string(),
                page: Some(page),
                preview: text,
                source: rule,
                removed: true,
            });
        }
        true
    });
}

/// Рамка аннотации.
fn rect_of(doc: &Document, dict: &Dictionary) -> Option<Rect> {
    let values = resolve(doc, dict.get(b"Rect").ok()?).as_array().ok()?;
    let numbers: Vec<f32> = values
        .iter()
        .filter_map(|value| resolve(doc, value).as_float().ok())
        .collect();
    (numbers.len() == 4).then(|| Rect::new(numbers[0], numbers[1], numbers[2], numbers[3]))
}

/// Элементы `/Annots` страницы.
fn annot_items(doc: &Document, page_id: ObjectId) -> Vec<Object> {
    match doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|page| page.get(b"Annots").ok())
        .map(|value| resolve(doc, value))
    {
        Some(Object::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

/// Строки значения поля: `/V` и `/DV`, унаследованные от предков, как
/// требует спецификация (12.7.4.1). У списка значение — массив строк.
fn field_values(doc: &Document, widget: &Dictionary) -> Vec<String> {
    let mut out = Vec::new();
    for key in [b"V".as_slice(), b"DV"] {
        let mut node = Some(widget);
        for _ in 0..MAX_DEPTH {
            let Some(dict) = node else { break };
            if let Ok(value) = dict.get(key) {
                match resolve(doc, value) {
                    Object::Array(items) => out.extend(items.iter().filter_map(|item| text_of(resolve(doc, item)))),
                    other => out.extend(text_of(other)),
                }
                break;
            }
            node = dict.get(b"Parent").ok().and_then(|parent| dict_of(resolve(doc, parent)));
        }
    }
    out
}

/// Виджеты полей выбранных страниц, чьё значение совпало с правилами, —
/// зонами на листе.
///
/// Значение поля видно на странице, но в текст страницы, по которому ищет
/// PDFium, не попадает: его рисует внешний вид виджета. Поэтому такое поле
/// становится обычной находкой на листе — зона по рамке виджета. Дальше
/// работает общий путь: виджет и поле снимаются вместе со значением
/// (`remove_annotations_in_zones`), а на их месте ложится плашка.
///
/// Запас вокруг рамки — не меньше полупункта: зона нулевой ширины не
/// пересеклась бы даже с самой рамкой, и поле осталось бы.
pub(crate) fn widget_hits(doc: &Document, rules: &[CompiledRule], targets: &[u32], padding: f32) -> Vec<RedactionHit> {
    let pages = doc.get_pages();
    let padding = padding.max(0.5);
    let mut hits = Vec::new();
    for &number in targets {
        let Some(&page_id) = pages.get(&number) else { continue };
        for item in annot_items(doc, page_id) {
            let Some(dict) = dict_of(resolve(doc, &item)) else { continue };
            if name_of(dict, b"Subtype") != Some(b"Widget".as_slice()) {
                continue;
            }
            let Some(rect) = rect_of(doc, dict) else { continue };
            let zone = Rect::new(rect.x0 - padding, rect.y0 - padding, rect.x1 + padding, rect.y1 + padding);
            for value in field_values(doc, dict) {
                for found in find_all(rules, &value) {
                    hits.push(RedactionHit {
                        page: number,
                        preview: found.text,
                        source: found.rule,
                        rect: BoxRect::from_rect(zone),
                        // Значение поля лежит в словаре документа, а не на
                        // листе: где именно оно нарисовано, ядро не знает.
                        display: None,
                    });
                }
            }
        }
    }
    hits
}

fn is_widget_below(doc: &Document, id: ObjectId, depth: usize) -> bool {
    let Ok(dict) = doc.get_dictionary(id) else { return false };
    if name_of(dict, b"Subtype") == Some(b"Widget".as_slice()) {
        return true;
    }
    depth < MAX_DEPTH
        && dict
            .get(b"Kids")
            .map(|kids| references(doc, kids))
            .unwrap_or_default()
            .into_iter()
            .any(|kid| is_widget_below(doc, kid, depth + 1))
}

/// Значения полей, у которых нет ни одного виджета: на листе их не видно,
/// плашку класть некуда, а в форме они лежат. Заменой.
///
/// Поле с виджетом решается по своим страницам: на выбранных — плашкой, на
/// прочих — никак, как и всё, что к странице привязано.
fn clean_orphan_fields(doc: &mut Document, c: &mut Collector) {
    let Some(catalog) = catalog_id(doc) else { return };
    let mut stack: Vec<ObjectId> = dict_at(doc, catalog, &[b"AcroForm".as_slice()])
        .and_then(|form| form.get(b"Fields").ok())
        .map(|fields| references(doc, fields))
        .unwrap_or_default();
    let mut seen = HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let (kids, name) = match doc.get_dictionary(id) {
            Ok(dict) => (
                dict.get(b"Kids").map(|kids| references(doc, kids)).unwrap_or_default(),
                dict.get(b"T").ok().and_then(|t| text_of(resolve(doc, t))),
            ),
            Err(_) => continue,
        };
        stack.extend(kids);
        if is_widget_below(doc, id, 0) {
            continue;
        }
        let place = match name {
            Some(name) => format!("Поле формы «{name}»"),
            None => "Поле формы".to_string(),
        };
        let Ok(dict) = doc.get_dictionary_mut(id) else { continue };
        let later = c.mask_keys(dict, &[(b"V".as_slice(), place.as_str()), (b"DV".as_slice(), place.as_str())], None);
        c.mask_objects(doc, later, None);
    }
}

// ---------------------------------------------------------------------------
// Вложения
// ---------------------------------------------------------------------------

/// Вложения из дерева имён `/EmbeddedFiles`, чьё имя или описание совпали,
/// удаляются вместе с файлом.
///
/// Заменить имя мало: файл о человеке, названный его фамилией, остался бы в
/// документе целиком, а проверить его содержимое — картинку, архив, таблицу —
/// нечем. Спецификация файла заменяется на `null`: на неё могут ссылаться ещё
/// `/AF` и аннотации, и через них файл уехал бы в результат.
fn clean_attachments(doc: &mut Document, c: &mut Collector) {
    let rules = c.rules;
    let Some(catalog) = catalog_id(doc) else { return };
    let mut queue: Vec<(ObjectId, Vec<&[u8]>)> = vec![(catalog, vec![b"Names".as_slice(), b"EmbeddedFiles"])];
    let mut seen = HashSet::new();
    while let Some((owner, path)) = queue.pop() {
        if seen.len() > 100_000 {
            break;
        }
        let Some(node) = dict_at(doc, owner, &path) else { continue };
        let kids = node.get(b"Kids").map(|kids| references(doc, kids)).unwrap_or_default();
        let (holder, items) = match node.get(b"Names") {
            Ok(Object::Reference(id)) => (Some(*id), doc.get_object(*id).and_then(Object::as_array).ok().cloned()),
            Ok(Object::Array(items)) => (None, Some(items.clone())),
            _ => (None, None),
        };
        for kid in kids {
            if seen.insert(kid) {
                queue.push((kid, Vec::new()));
            }
        }
        let Some(items) = items else { continue };

        let mut kept = Vec::with_capacity(items.len());
        let mut doomed = Vec::new();
        for pair in items.chunks(2) {
            let [key, spec] = pair else {
                kept.extend_from_slice(pair);
                continue;
            };
            let mut texts: Vec<String> = text_of(resolve(doc, key)).into_iter().collect();
            texts.extend(filespec_texts(doc, spec));
            let mut unique = HashSet::new();
            let found: Vec<Found> = texts
                .iter()
                .flat_map(|text| find_all(rules, text))
                .filter(|f| unique.insert((f.rule.clone(), f.text.clone())))
                .collect();
            if found.is_empty() {
                kept.extend_from_slice(pair);
                continue;
            }
            c.note(found, "Вложение", None, true);
            doomed.extend(spec.as_reference().ok());
        }
        if kept.len() == items.len() {
            continue;
        }
        match holder {
            Some(id) => {
                if let Ok(object) = doc.get_object_mut(id) {
                    *object = Object::Array(kept);
                }
            }
            None => {
                if let Some(node) = dict_at_mut(doc, owner, &path) {
                    node.set("Names", kept);
                }
            }
        }
        for id in doomed {
            if let Some(object) = doc.objects.get_mut(&id) {
                *object = Object::Null;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Дерево структуры
// ---------------------------------------------------------------------------

const STRUCT_KEYS: [(&[u8], &str); 4] = [
    (b"ActualText", "Дерево структуры: ActualText"),
    (b"Alt", "Дерево структуры: Alt"),
    (b"E", "Дерево структуры: E"),
    (b"T", "Дерево структуры: T"),
];

/// Элемент структуры, а не ссылка на содержимое (`/MCR`) или объект (`/OBJR`).
fn is_element(dict: &Dictionary) -> bool {
    dict.has(b"S") && !matches!(name_of(dict, b"Type"), Some(b"MCR" | b"OBJR"))
}

struct StructWalk<'w, 'r> {
    c: &'w mut Collector<'r>,
    refs: Vec<ObjectId>,
    later: Vec<(ObjectId, String)>,
}

impl StructWalk<'_, '_> {
    fn element(&mut self, dict: &mut Dictionary, depth: usize) {
        if is_element(dict) {
            let later = self.c.mask_keys(dict, &STRUCT_KEYS, None);
            self.later.extend(later);
        }
        if depth > MAX_DEPTH {
            return;
        }
        // Дальше — только вниз, по `/K`. `/P` ведёт обратно к родителю, а
        // `/Obj` у `/OBJR` — к аннотации, у которой свой порядок.
        if let Ok(kids) = dict.get_mut(b"K") {
            self.kids(kids, depth + 1);
        }
    }

    fn kids(&mut self, object: &mut Object, depth: usize) {
        match object {
            Object::Reference(id) => self.refs.push(*id),
            Object::Dictionary(dict) => self.element(dict, depth),
            Object::Array(items) => {
                for item in items {
                    self.kids(item, depth);
                }
            }
            _ => {}
        }
    }
}

/// Замещающий текст, описание, расшифровка и заголовок элементов структуры.
///
/// Читалки экрана и `pdftotext` с тегами берут `/ActualText` вместо глифов,
/// так что фамилия, вырезанная со страницы, иначе читалась бы оттуда.
fn clean_structure(doc: &mut Document, c: &mut Collector) {
    let Some(catalog) = catalog_id(doc) else { return };
    let mut walk = StructWalk {
        c,
        refs: Vec::new(),
        later: Vec::new(),
    };
    match dict_at_mut(doc, catalog, &[b"StructTreeRoot".as_slice()]) {
        Some(root) => walk.element(root, 0),
        None => return,
    }
    let mut seen = HashSet::new();
    while let Some(id) = walk.refs.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(dict) = doc.get_object_mut(id).ok().and_then(dict_of_mut) {
            walk.element(dict, 0);
        }
    }
    let later = std::mem::take(&mut walk.later);
    walk.c.mask_objects(doc, later, None);
}

// ---------------------------------------------------------------------------
// Свойства BDC в потоках страниц
// ---------------------------------------------------------------------------

const MARK_KEYS: [(&[u8], &str); 3] = [
    (b"ActualText", "Содержимое страницы: ActualText"),
    (b"Alt", "Содержимое страницы: Alt"),
    (b"E", "Содержимое страницы: E"),
];

fn write_operand(out: &mut Vec<u8>, operand: &Operand) {
    match operand {
        Operand::Number(value) if value.fract() == 0.0 && value.abs() < 1e9 => {
            out.extend_from_slice((*value as i64).to_string().as_bytes());
        }
        Operand::Number(value) => {
            let text = format!("{value:.5}");
            out.extend_from_slice(text.trim_end_matches('0').trim_end_matches('.').as_bytes());
        }
        Operand::Name(name) => {
            out.push(b'/');
            for &byte in name {
                let plain = (0x21..0x7F).contains(&byte) && !b"()<>[]{}/%#".contains(&byte);
                if plain {
                    out.push(byte);
                } else {
                    out.extend_from_slice(format!("#{byte:02X}").as_bytes());
                }
            }
        }
        Operand::String(bytes) => out.extend_from_slice(&tokens::write_string(bytes)),
        Operand::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b' ');
                }
                write_operand(out, item);
            }
            out.push(b']');
        }
        Operand::Dict(pairs) => {
            out.extend_from_slice(b"<<");
            for (index, (key, value)) in pairs.iter().enumerate() {
                if index > 0 {
                    out.push(b' ');
                }
                write_operand(out, &Operand::Name(key.clone()));
                out.push(b' ');
                write_operand(out, value);
            }
            out.extend_from_slice(b">>");
        }
        Operand::Bool(value) => out.extend_from_slice(if *value { b"true" } else { b"false" }),
        Operand::Null => out.extend_from_slice(b"null"),
    }
}

/// Поток с заменёнными строками в словарях свойств `BDC` и `DP`. `None` —
/// менять нечего или поток не разобрать.
///
/// Переписывается только сам оператор со своими операндами, остальной поток
/// идёт байт в байт: оборот через `lopdf::Content` потерял бы встроенные
/// картинки.
fn mask_marks(bytes: &[u8], page: u32, c: &mut Collector) -> Option<Vec<u8>> {
    let ops = tokens::parse_ops(bytes).ok()?;
    let mut edits: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    for op in &ops {
        if op.operator != "BDC" && op.operator != "DP" {
            continue;
        }
        let [Operand::Name(tag), Operand::Dict(pairs)] = op.operands.as_slice() else {
            continue;
        };
        let mut pairs = pairs.clone();
        let mut changed = false;
        for (key, value) in pairs.iter_mut() {
            let Some((_, place)) = MARK_KEYS.iter().find(|(name, _)| *name == key.as_slice()) else {
                continue;
            };
            let Operand::String(raw) = value else { continue };
            let Some(text) = text_of(&Object::String(raw.clone(), StringFormat::Literal)) else {
                continue;
            };
            let Some((masked, found)) = mask_text(c.rules, &text) else { continue };
            if let Object::String(encoded, _) = pdfdoc::text_string(&masked) {
                *raw = encoded;
                changed = true;
                c.note(found, place, Some(page), false);
            }
        }
        if changed {
            let mut out = Vec::new();
            write_operand(&mut out, &Operand::Name(tag.clone()));
            out.push(b' ');
            write_operand(&mut out, &Operand::Dict(pairs));
            out.push(b' ');
            out.extend_from_slice(op.operator.as_bytes());
            edits.push((op.span.clone(), out));
        }
    }
    if edits.is_empty() {
        return None;
    }
    let mut result = bytes.to_vec();
    for (span, replacement) in edits.into_iter().rev() {
        result.splice(span, replacement).for_each(drop);
    }
    Some(result)
}

/// Владелец словаря `/Resources` страницы — она сама или предок в дереве
/// страниц, от которого ресурсы унаследованы.
fn resources_owner(doc: &Document, page_id: ObjectId) -> Option<ObjectId> {
    let mut node = page_id;
    for _ in 0..MAX_DEPTH {
        let dict = doc.get_dictionary(node).ok()?;
        if dict.has(b"Resources") {
            return Some(node);
        }
        node = dict.get(b"Parent").and_then(Object::as_reference).ok()?;
    }
    None
}

/// `/ActualText` в свойствах `BDC` — и прямо в потоке, и в `/Properties`
/// ресурсов, — на выбранных страницах и в формах, которые они рисуют.
fn clean_page_streams(doc: &mut Document, targets: &[u32], c: &mut Collector) {
    let pages = doc.get_pages();
    let mut forms = HashSet::new();
    for &number in targets {
        let Some(&page_id) = pages.get(&number) else { continue };
        // Предупреждение при чтении — неполная распаковка или потерянный
        // поток: переписав страницу, мы бы потеряли хвост навсегда.
        match content::read_raw(doc, page_id) {
            Ok(raw) if raw.warnings.is_empty() => {
                if let Some(bytes) = mask_marks(&raw.bytes, number, c) {
                    let _ = content::replace_page_content(doc, page_id, bytes);
                }
            }
            Ok(_) => c.unreadable(number),
            Err(_) => c.unreadable(number),
        }
        if let Some(owner) = resources_owner(doc, page_id) {
            clean_resources(doc, owner, number, c, &mut forms, 0);
        }
    }
}

fn clean_resources(
    doc: &mut Document,
    owner: ObjectId,
    page: u32,
    c: &mut Collector,
    forms: &mut HashSet<ObjectId>,
    depth: usize,
) {
    if depth > 16 {
        return;
    }
    let properties: Vec<(Vec<u8>, Object)> = dict_at(doc, owner, &[b"Resources".as_slice(), b"Properties"])
        .map(|dict| dict.iter().map(|(key, value)| (key.clone(), value.clone())).collect())
        .unwrap_or_default();
    for (key, value) in properties {
        let dict = match value {
            Object::Reference(id) => doc.get_object_mut(id).ok().and_then(dict_of_mut),
            Object::Dictionary(_) => dict_at_mut(doc, owner, &[b"Resources".as_slice(), b"Properties", key.as_slice()]),
            _ => None,
        };
        let Some(dict) = dict else { continue };
        let later = c.mask_keys(dict, &MARK_KEYS, Some(page));
        c.mask_objects(doc, later, Some(page));
    }

    let xobjects: Vec<ObjectId> = dict_at(doc, owner, &[b"Resources".as_slice(), b"XObject"])
        .map(|dict| dict.iter().filter_map(|(_, value)| value.as_reference().ok()).collect())
        .unwrap_or_default();
    for id in xobjects {
        if !forms.insert(id) {
            continue;
        }
        let decoded = match doc.get_object(id) {
            Ok(Object::Stream(stream)) if name_of(&stream.dict, b"Subtype") == Some(b"Form".as_slice()) => {
                content::read_stream(doc, stream, "формы")
            }
            _ => continue,
        };
        match decoded {
            Ok((bytes, warnings)) if warnings.is_empty() => {
                if let Some(masked) = mask_marks(&bytes, page, c) {
                    if let Ok(Object::Stream(stream)) = doc.get_object_mut(id) {
                        stream.set_plain_content(masked);
                    }
                }
            }
            // Форма не распаковалась: страница проверена не вся.
            Ok(_) => c.unreadable(page),
            Err(_) => c.unreadable(page),
        }
        clean_resources(doc, id, page, c, forms, depth + 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::privacy::{PiiPreset, RedactOptions};
    use lopdf::dictionary;

    fn rules(literals: &[&str], presets: &[PiiPreset]) -> Vec<CompiledRule> {
        privacy::compile_rules(&RedactOptions {
            literals: literals.iter().map(|s| s.to_string()).collect(),
            presets: presets.to_vec(),
            ..RedactOptions::default()
        })
        .unwrap()
    }

    #[test]
    fn xml_keeps_its_markup_when_a_greedy_pattern_matches() {
        let rules = privacy::compile_rules(&RedactOptions {
            patterns: vec!["Петров.*".into()],
            ..RedactOptions::default()
        })
        .unwrap();
        let xml = "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0\"?><x:xmpmeta><rdf:Description \
                   pdf:Author='Петров &amp; сын'><dc:title>Справка: Петров П. П.</dc:title>\
                   <!-- Петров --></rdf:Description></x:xmpmeta>";
        let (masked, found) = mask_xml(&rules, xml).expect("совпадения есть");
        assert_eq!(
            masked,
            "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0\"?><x:xmpmeta><rdf:Description \
             pdf:Author='[скрыто]'><dc:title>Справка: [скрыто]</dc:title>\
             <!-- Петров --></rdf:Description></x:xmpmeta>"
        );
        // Атрибут найден после раскрытия `&amp;`.
        assert_eq!(found[0].text, "Петров & сын");
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn a_link_address_is_searched_with_percents_decoded() {
        let rules = rules(&["Петров"], &[PiiPreset::Email]);
        let doc = Document::with_version("1.7");
        let cyrillic = Object::Dictionary(dictionary! {
            "S" => "URI",
            "URI" => Object::string_literal("https://example.com/%D0%9F%D0%B5%D1%82%D1%80%D0%BE%D0%B2"),
        });
        let found = uri_found(&doc, &cyrillic, &rules, 0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text, "Петров");

        // Адрес — второе звено цепочки, через `/Next`.
        let chained = Object::Dictionary(dictionary! {
            "S" => "GoTo",
            "D" => vec![Object::Integer(0)],
            "Next" => dictionary! { "S" => "URI", "URI" => Object::string_literal("mailto:petrov%40example.com") },
        });
        let found = uri_found(&doc, &chained, &rules, 0);
        assert_eq!(found.iter().map(|f| f.text.as_str()).collect::<Vec<_>>(), vec!["petrov@example.com"]);
    }

    #[test]
    fn marked_content_keeps_everything_but_the_masked_string() {
        let rules = rules(&["Петров"], &[]);
        let mut actual = Vec::new();
        lopdf::encode_utf16_be("Петров П. П.", &mut actual);
        let mut stream = b"q /Span <</MCID 7 /ActualText ".to_vec();
        stream.extend_from_slice(&tokens::write_string(&actual));
        stream.extend_from_slice(b" /Lang (ru-RU)>> BDC BT /F1 12 Tf (abc) Tj ET EMC Q");

        let mut c = Collector { rules: &rules, hits: Vec::new(), unreadable: Vec::new() };
        let masked = mask_marks(&stream, 3, &mut c).expect("замена есть");
        let mut replacement = Vec::new();
        lopdf::encode_utf16_be("[скрыто] П. П.", &mut replacement);
        let mut expected = b"q /Span <</MCID 7 /ActualText ".to_vec();
        expected.extend_from_slice(&tokens::write_string(&replacement));
        expected.extend_from_slice(b" /Lang (ru-RU)>> BDC BT /F1 12 Tf (abc) Tj ET EMC Q");
        // `MCID` остался целым числом, а поток вокруг оператора — байт в байт.
        assert_eq!(String::from_utf8_lossy(&masked), String::from_utf8_lossy(&expected));
        assert_eq!(c.hits.len(), 1);
        assert_eq!(c.hits[0].page, Some(3));
        assert_eq!(c.hits[0].place, "Содержимое страницы: ActualText");
    }

    /// Каталог с закладкой, свойствами, деревом структуры и вложением.
    fn document() -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
        );
        let outlines = doc.new_object_id();
        let item = doc.add_object(dictionary! {
            "Title" => pdfdoc::text_string("Справка: Петров П. П."),
            "Parent" => outlines,
            "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("mailto:petrov@example.com") },
        });
        doc.objects.insert(
            outlines,
            Object::Dictionary(dictionary! { "Type" => "Outlines", "First" => item, "Last" => item, "Count" => 1 }),
        );
        let element = doc.add_object(dictionary! {
            "Type" => "StructElem",
            "S" => "P",
            "Alt" => pdfdoc::text_string("Подпись Петрова"),
            "K" => vec![
                Object::Integer(0),
                Object::Dictionary(dictionary! { "S" => "Span", "ActualText" => pdfdoc::text_string("Петров") }),
            ],
        });
        let file = doc.add_object(dictionary! { "Type" => "Filespec", "F" => Object::string_literal("passport.pdf"), "UF" => pdfdoc::text_string("Паспорт Петрова.pdf") });
        let other = doc.add_object(dictionary! { "Type" => "Filespec", "F" => Object::string_literal("plan.pdf") });
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
            "Outlines" => outlines,
            "StructTreeRoot" => dictionary! { "Type" => "StructTreeRoot", "K" => element },
            "Names" => dictionary! {
                "EmbeddedFiles" => dictionary! {
                    "Names" => vec![
                        Object::string_literal("passport.pdf"), file.into(),
                        Object::string_literal("plan.pdf"), other.into(),
                    ],
                },
            },
        });
        doc.trailer.set("Root", catalog);
        let info = doc.add_object(dictionary! {
            "Author" => pdfdoc::text_string("Петров П. П."),
            "Producer" => Object::string_literal("Writer"),
        });
        doc.trailer.set("Info", info);
        (doc, file)
    }

    #[test]
    fn bookmarks_properties_structure_and_attachments_are_cleaned() {
        let (mut doc, file) = document();
        let rules = rules(&["Петров"], &[PiiPreset::Email]);
        let hits = clean(&mut doc, &rules, &[1]).hits;

        let text = |object: &Object| text_of(object).unwrap();
        let info = pdfdoc::info_dict(&doc);
        assert_eq!(text(info.get(b"Author").unwrap()), "[скрыто] П. П.");
        assert_eq!(text(info.get(b"Producer").unwrap()), "Writer");

        let outlines = dict_at(&doc, catalog_id(&doc).unwrap(), &[b"Outlines".as_slice()]).unwrap();
        let item = doc.get_dictionary(outlines.get(b"First").unwrap().as_reference().unwrap()).unwrap();
        assert_eq!(text(item.get(b"Title").unwrap()), "Справка: [скрыто] П. П.");
        assert!(!item.has(b"A"), "действие с адресом снимается");

        let root = dict_at(&doc, catalog_id(&doc).unwrap(), &[b"StructTreeRoot".as_slice()]).unwrap();
        let element = doc.get_dictionary(root.get(b"K").unwrap().as_reference().unwrap()).unwrap();
        assert_eq!(text(element.get(b"Alt").unwrap()), "Подпись [скрыто]а");
        let span = element.get(b"K").unwrap().as_array().unwrap()[1].as_dict().unwrap();
        assert_eq!(text(span.get(b"ActualText").unwrap()), "[скрыто]");

        let tree = dict_at(&doc, catalog_id(&doc).unwrap(), &[b"Names".as_slice(), b"EmbeddedFiles"]).unwrap();
        let names = tree.get(b"Names").unwrap().as_array().unwrap();
        assert_eq!(names.len(), 2, "осталось только чужое вложение");
        assert_eq!(text(&names[0]), "plan.pdf");
        assert_eq!(doc.get_object(file).unwrap(), &Object::Null);

        let places: HashSet<&str> = hits.iter().map(|hit| hit.place.as_str()).collect();
        for place in [
            "Свойства документа: автор",
            "Закладка",
            "Закладка: адрес ссылки",
            "Дерево структуры: Alt",
            "Дерево структуры: ActualText",
            "Вложение",
        ] {
            assert!(places.contains(place), "нет находки «{place}»: {places:?}");
        }
        assert!(hits.iter().filter(|hit| hit.place == "Вложение").all(|hit| hit.removed));
    }

    /// Страница, чей поток не распаковался, попадает в отчёт: человек
    /// должен знать, что её не смотрели, а не считать документ чистым.
    #[test]
    fn a_page_whose_stream_did_not_unpack_is_reported() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            // Потока за ссылкой нет: распаковать нечего, и страница
            // остаётся непроверенной.
            "Contents" => (999, 0),
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);

        let rules = rules(&["Петров"], &[]);
        let cleaned = clean(&mut doc, &rules, &[1]);
        assert_eq!(cleaned.unreadable, vec![1], "страница не попала в отчёт");
    }
}
