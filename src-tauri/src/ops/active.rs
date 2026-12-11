//! Вложения и активное содержимое: то, что снимают PDF/A и шредер.
//!
//! ## `/Names` — не только вложения
//!
//! В словаре `/Names` каталога лежат несколько деревьев имён, и вложенные
//! файлы (`/EmbeddedFiles`) и сценарии документа (`/JavaScript`) — лишь два из
//! них. Там же живут именованные назначения `/Dests`: на них у файлов из LaTeX
//! (hyperref) держатся все внутренние ссылки и закладки. Снять `/Names`
//! целиком — значит молча сломать навигацию: ссылки остаются на месте и
//! просто перестают куда-либо вести. Поэтому [`strip_names`] снимает только
//! эти две ветви, а словарь уходит, лишь когда опустел.
//!
//! ## Каталогом дело не кончается
//!
//! Вложение — это ещё аннотация `/FileAttachment` и связанные файлы `/AF` у
//! каталога, страниц, картинок и аннотаций. JavaScript — ещё действие ссылки,
//! закладки или поля, звено цепочки `/Next` и триггеры `/AA`. Снятое из
//! каталога, но достижимое оттуда, `pdfdoc::save` не выбросит: ссылка держит
//! объект живым, и файл уходит в результат байт в байт. Поэтому шредер обходит
//! весь документ ([`strip_active_content`]).
//!
//! ## Что ещё считается активным содержимым
//!
//! Кроме действий и вложений снимается то, что работает само:
//!
//! * **действие при открытии** (`/OpenAction` в каталоге) — выполнится без
//!   человека, стоит только открыть файл;
//! * **форма XFA** (`/AcroForm /XFA`) — в ней свои значения полей и свой
//!   сценарий, а оболочка `/AcroForm` остаётся читаемой;
//! * **мультимедиа** (`/RichMedia`, `/RichMediaExecute`) — исполняемое
//!   содержимое;
//! * **адрес сценария** (`javascript:` в ссылке) — код, который выполнится по
//!   щелчку.
//!
//! Внутренние переходы (`GoTo`, назначения) не трогаются: это навигация по
//! самому документу, а не код и не чужие файлы. Перечень категорий сверен со
//! `src/pdf/src/core/sanitize.js` в HeyPuter/everything (MIT).

use std::collections::HashMap;

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::pdfdoc;

/// Что снято из `/Names` каталога.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct NamesStripped {
    /// Дерево вложенных файлов `/EmbeddedFiles`, а с ним и портфолио
    /// `/Collection`.
    pub embedded_files: bool,
    /// Сценарии уровня документа `/JavaScript`.
    pub javascript: bool,
}

/// Снимает из `/Names` вложения и сценарии, оставляя прочие деревья.
///
/// Опустевший словарь удаляется целиком. Вместе с вложениями уходит и
/// `/Collection`: портфолио без файлов читалка показала бы пустым — вместо
/// самого документа.
pub fn strip_names(doc: &mut Document) -> NamesStripped {
    let mut stripped = NamesStripped::default();
    let names = match doc.catalog().ok().and_then(|c| c.get(b"Names").ok()) {
        Some(Object::Reference(id)) => Some(*id),
        Some(Object::Dictionary(_)) => None,
        // Нет словаря или вместо него мусор: деревьев там нет и снимать нечего.
        _ => return stripped,
    };

    let mut strip = |dict: &mut Dictionary| {
        stripped.embedded_files = dict.remove(b"EmbeddedFiles").is_some();
        stripped.javascript = dict.remove(b"JavaScript").is_some();
        dict.is_empty()
    };
    let emptied = match names {
        Some(id) => match doc.get_object_mut(id) {
            Ok(Object::Dictionary(dict)) => strip(dict),
            _ => false,
        },
        None => match doc.catalog_mut().ok().and_then(|c| c.get_mut(b"Names").ok()) {
            Some(Object::Dictionary(dict)) => strip(dict),
            _ => false,
        },
    };

    if let Ok(catalog) = doc.catalog_mut() {
        if emptied {
            catalog.remove(b"Names");
        }
        if stripped.embedded_files {
            catalog.remove(b"Collection");
        }
    }
    stripped
}

/// Что снято обходом всего документа.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ActiveStats {
    /// Аннотации `/FileAttachment` — вместе с их всплывающими окнами.
    pub attachment_annotations: u32,
    /// Записи `/AF`: связанные файлы.
    pub associated_files: u32,
    /// Встроенные файлы (`/EF`), оставшиеся в прочих спецификациях: медиа,
    /// цели `GoToE`, аннотации, на которые ссылается дерево структуры.
    pub embedded_elsewhere: u32,
    /// Снятые действия: JavaScript, запуск программ, отправка и загрузка
    /// данных формы, переходы в чужие и вложенные файлы.
    pub actions: u32,
    /// Словари триггеров `/AA` у страниц, аннотаций и полей.
    pub additional_actions: u32,
    /// Форма XFA: в ней дублируются значения полей и живёт свой сценарий.
    pub xfa: u32,
    /// Мультимедиа: содержимое `/RichMedia` и действие `/RichMediaExecute`.
    pub rich_media: u32,
    /// Адреса сценариев: `javascript:` в ссылках.
    pub script_uris: u32,
    /// Действие при открытии документа (`/OpenAction` в каталоге).
    pub open_action: u32,
}

impl ActiveStats {
    pub fn is_empty(&self) -> bool {
        *self == ActiveStats::default()
    }
}

/// Действия, которые снимает шредер.
///
/// JavaScript — код. Остальные выходят за пределы документа: запускают
/// программу (`Launch`), отправляют или подгружают данные формы
/// (`SubmitForm`, `ImportData`), открывают чужой файл (`GoToR`) или вложенный
/// (`GoToE`). У `Launch`, `GoToR` и `ImportData` в словаре к тому же лежит
/// путь на машине автора — `C:\Users\…`, — то есть ровно то, от чего шредер
/// чистит. `RichMediaExecute` запускает мультимедиа из документа — то же
/// самое, только через плеер. Адреса `URI` остаются: это гиперссылки,
/// содержимое документа. Исключение — адрес сценария: он и есть код
/// (см. [`is_hostile`]).
const HOSTILE: [&[u8]; 7] = [
    b"JavaScript",
    b"Launch",
    b"SubmitForm",
    b"ImportData",
    b"GoToR",
    b"GoToE",
    b"RichMediaExecute",
];

/// Глубже по цепочке `/Next` не идём: в испорченном файле она бывает
/// замкнутой.
const MAX_CHAIN: usize = 32;

fn action_type(dict: &Dictionary) -> Option<&[u8]> {
    // `/S` есть и у словарей другого рода — элемента структуры, группы
    // прозрачности, подписи страниц. У действия `/Type` либо нет, либо он
    // `/Action`.
    let typed = dict.get(b"Type").and_then(Object::as_name).ok();
    if typed.is_some_and(|t| t != b"Action") {
        return None;
    }
    dict.get(b"S").and_then(Object::as_name).ok()
}

fn is_hostile(dict: &Dictionary) -> bool {
    let Some(kind) = action_type(dict) else {
        return false;
    };
    HOSTILE.contains(&kind) || is_script_uri(dict)
}

/// То же, но с учётом документа: строка `/URI` может быть ссылкой на
/// отдельный объект, и без документа её не разобрать.
fn is_hostile_in(doc: &Document, dict: &Dictionary) -> bool {
    let Some(kind) = action_type(dict) else {
        return false;
    };
    HOSTILE.contains(&kind) || is_script_uri_in(doc, dict)
}

/// Действие-ссылка на сценарий: `/S /URI` и адрес со схемой сценария.
fn is_script_uri(dict: &Dictionary) -> bool {
    action_type(dict) == Some(b"URI".as_slice())
        && dict.get(b"URI").map(uri_is_script).unwrap_or(false)
}

/// То же, но строка `/URI` может быть ссылкой на отдельный объект.
fn is_script_uri_in(doc: &Document, dict: &Dictionary) -> bool {
    if is_script_uri(dict) {
        return true;
    }
    if action_type(dict) != Some(b"URI".as_slice()) {
        return false;
    }
    match dict.get(b"URI") {
        Ok(Object::Reference(id)) => doc.get_object(*id).map(uri_is_script).unwrap_or(false),
        _ => false,
    }
}

/// Адрес ведёт на сценарий, а не на страницу.
///
/// `javascript:` и `vbscript:` выполняются движком, `data:` тащит за собой
/// содержимое, которое движок сам покажет как страницу. Управляющие символы
/// перед схемой — обычный обход проверки: перенос строки внутри `javascript:`
/// браузер и читалка понимают как `javascript:`, поэтому и мы понимаем.
pub(crate) fn uri_is_script(value: &Object) -> bool {
    let Object::String(bytes, _) = value else {
        return false;
    };
    let text = String::from_utf8_lossy(bytes);
    let trimmed = text.trim_start_matches(|c: char| c.is_control() || c.is_whitespace());
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:")
}

/// Опасное действие, лежащее отдельным объектом: его продолжение `/Next` и
/// признак «это адрес сценария» — по нему отчёт знает, что именно снято.
struct HostileAction {
    next: Option<Object>,
    script_uri: bool,
}

/// Опасные действия, лежащие отдельными объектами, — с их `/Next`: на такое
/// действие ссылаются по номеру, и подставить вместо ссылки можно только
/// продолжение цепочки.
type Hostile = HashMap<ObjectId, HostileAction>;

/// Снимает ключ из каталога документа.
fn strip_catalog_key(doc: &mut Document, key: &[u8]) -> u32 {
    let Ok(catalog) = doc.catalog_mut() else {
        return 0;
    };
    u32::from(catalog.remove(key).is_some())
}

/// Снимает вложения и активное содержимое со всего документа.
///
/// Сначала со страниц уходят аннотации-вложения и отовсюду — `/AF`, затем
/// выбрасывается недостижимое — снятое из каталога, со страниц и из `/AF`, —
/// и только потом обходятся объекты. Иначе обход считал бы «прочими
/// встроенными файлами» и то, что уже снято и при записи ушло бы само.
///
/// Опасное действие в цепочке заменяется её продолжением: ссылка с
/// JavaScript и следом переходом на страницу остаётся ссылкой на страницу.
pub fn strip_active_content(doc: &mut Document) -> ActiveStats {
    let mut stats = ActiveStats {
        attachment_annotations: unlink_attachment_annotations(doc),
        ..ActiveStats::default()
    };
    for object in doc.objects.values_mut() {
        stats.associated_files += remove_everywhere(object, b"AF");
    }
    // Действие при открытии документа — код, который выполнится без
    // человека. Живёт только в каталоге, и снимать его отсюда: вызывающие
    // делали это сами, а тот, кто зовёт шредер, об этом не знал.
    stats.open_action = strip_catalog_key(doc, b"OpenAction");

    crate::pdfdoc::prune_unreferenced(doc);

    let hostile: Hostile = doc
        .objects
        .iter()
        .filter_map(|(id, object)| {
            let dict = object.as_dict().ok()?;
            is_hostile_in(doc, dict).then(|| {
                (*id, HostileAction {
                    next: dict.get(b"Next").ok().cloned(),
                    script_uri: is_script_uri_in(doc, dict),
                })
            })
        })
        .collect();

    // Сами опасные действия не чистим: ссылок на них не останется, и при
    // записи они уйдут целиком, а счёт снятого задвоился бы.
    for (id, object) in doc.objects.iter_mut() {
        if !hostile.contains_key(id) {
            scrub(object, &hostile, &mut stats);
        }
    }
    stats
}

fn scrub(object: &mut Object, hostile: &Hostile, stats: &mut ActiveStats) {
    match object {
        Object::Dictionary(dict) => scrub_dict(dict, hostile, stats),
        Object::Stream(stream) => scrub_dict(&mut stream.dict, hostile, stats),
        Object::Array(items) => items.iter_mut().for_each(|item| scrub(item, hostile, stats)),
        _ => {}
    }
}

fn scrub_dict(dict: &mut Dictionary, hostile: &Hostile, stats: &mut ActiveStats) {
    // Триггеры — открытие страницы, наведение мыши, ввод в поле, расчёт —
    // это почти всегда JavaScript, а безобидный переход по событию — тоже
    // действие без спроса. Снимаются целиком, как у каталога.
    if dict.remove(b"AA").is_some() {
        stats.additional_actions += 1;
    }
    // Форма XFA: в ней дублируются значения полей и живёт свой сценарий,
    // а форма-оболочка `/AcroForm` остаётся читаемой и думает, что всё в
    // порядке.
    if dict.remove(b"XFA").is_some() {
        stats.xfa += 1;
    }
    // Мультимедиа: содержимое `/RichMedia` и запуск `/RichMediaExecute` —
    // исполняемое содержимое, а не текст документа.
    if dict.remove(b"RichMedia").is_some() {
        stats.rich_media += 1;
    }
    if dict.remove(b"RichMediaExecute").is_some() {
        stats.rich_media += 1;
    }
    // Спецификация файла без `/EF` — только имя: открыть по ней нечего.
    if dict.remove(b"EF").is_some() {
        dict.remove(b"RF");
        stats.embedded_elsewhere += 1;
    }
    // Показ медиа (`Rendition`) несёт сценарий отдельным ключом.
    if action_type(dict) == Some(b"Rendition".as_slice()) && dict.remove(b"JS").is_some() {
        stats.actions += 1;
    }
    // Адрес сценария в самом действии снимает список опасных действий. А
    // вот ключ `/URI` вне действия — отломок от снятого: убираем и его,
    // иначе адрес остался бы в документе и открылся по щелчку.
    if action_type(dict).is_none() && dict.get(b"URI").map(uri_is_script).unwrap_or(false) {
        dict.remove(b"URI");
        stats.script_uris += 1;
    }
    for key in [b"A".as_slice(), b"Next".as_slice()] {
        let Ok(value) = dict.get(key) else { continue };
        let mut kept = Vec::new();
        if !flatten(value, hostile, stats, 0, &mut kept) {
            continue;
        }
        let one = !matches!(value, Object::Array(_)) && kept.len() == 1;
        match kept.len() {
            0 => {
                dict.remove(key);
            }
            _ if one => dict.set(key.to_vec(), kept.remove(0)),
            _ => dict.set(key.to_vec(), Object::Array(kept)),
        }
    }
    // Уцелевшее действие прямым словарём чистится здесь же: его `/Next`
    // тоже цепочка.
    for (_, value) in dict.iter_mut() {
        scrub(value, hostile, stats);
    }
}

/// Снимает ключ у словаря и у всех вложенных в него прямых словарей.
fn remove_everywhere(object: &mut Object, key: &[u8]) -> u32 {
    let dict = match object {
        Object::Dictionary(dict) => dict,
        Object::Stream(stream) => &mut stream.dict,
        Object::Array(items) => return items.iter_mut().map(|item| remove_everywhere(item, key)).sum(),
        _ => return 0,
    };
    let here = u32::from(dict.remove(key).is_some());
    here + dict.iter_mut().map(|(_, value)| remove_everywhere(value, key)).sum::<u32>()
}

/// Раскладывает значение `/A` или `/Next` в список уцелевших действий.
/// Возвращает, было ли что снимать: если нет, значение остаётся как было.
fn flatten(
    value: &Object,
    hostile: &Hostile,
    stats: &mut ActiveStats,
    depth: usize,
    kept: &mut Vec<Object>,
) -> bool {
    if depth > MAX_CHAIN {
        return true;
    }
    let next = match value {
        Object::Array(items) => {
            let mut changed = false;
            for item in items {
                changed |= flatten(item, hostile, stats, depth + 1, kept);
            }
            return changed;
        }
        Object::Reference(id) => match hostile.get(id) {
            Some(action) => {
                if action.script_uri {
                    stats.script_uris += 1;
                }
                action.next.as_ref()
            }
            None => {
                kept.push(value.clone());
                return false;
            }
        },
        Object::Dictionary(dict) if is_hostile(dict) => {
            if is_script_uri(dict) {
                stats.script_uris += 1;
            }
            dict.get(b"Next").ok()
        }
        other => {
            kept.push(other.clone());
            return false;
        }
    };
    stats.actions += 1;
    if let Some(next) = next {
        flatten(next, hostile, stats, depth + 1, kept);
    }
    true
}

/// Снимает со страниц аннотации `/FileAttachment` и их всплывающие окна.
///
/// Окно ссылается на хозяина (`/Parent`), и оставленное в `/Annots` оно
/// держало бы живым и хозяина, и его файл. Файл достаётся через `/FS /EF`;
/// на случай, если аннотацию держит ещё и дерево структуры (`/OBJR`), `/EF`
/// снимается обходом отдельно.
fn unlink_attachment_annotations(doc: &mut Document) -> u32 {
    let mut count = 0;
    for page_id in pdfdoc::page_ids(doc) {
        // Массив бывает прямо в словаре страницы и бывает отдельным объектом.
        let (holder, items) = match doc.get_dictionary(page_id).ok().and_then(|d| d.get(b"Annots").ok()) {
            Some(Object::Reference(id)) => match doc.get_object(*id).and_then(Object::as_array) {
                Ok(items) => (Some(*id), items.clone()),
                Err(_) => continue,
            },
            Some(Object::Array(items)) => (None, items.clone()),
            _ => continue,
        };

        // Подтип и хозяин окна — сразу в своё: дальше страница правится.
        let read = |item: &Object| {
            let dict = match item {
                Object::Reference(id) => doc.get_dictionary(*id).ok(),
                Object::Dictionary(dict) => Some(dict),
                _ => None,
            };
            let subtype = dict
                .and_then(|d| d.get(b"Subtype").and_then(Object::as_name).ok())
                .map(<[u8]>::to_vec)
                .unwrap_or_default();
            let parent = dict.and_then(|d| d.get(b"Parent").and_then(Object::as_reference).ok());
            (subtype, parent)
        };
        let entries: Vec<(Vec<u8>, Option<ObjectId>)> = items.iter().map(read).collect();
        let owners: Vec<ObjectId> = items
            .iter()
            .zip(&entries)
            .filter(|(_, (subtype, _))| subtype == b"FileAttachment")
            .filter_map(|(item, _)| item.as_reference().ok())
            .collect();

        let mut kept = Vec::with_capacity(items.len());
        let mut removed = 0;
        for (item, (subtype, parent)) in items.iter().zip(&entries) {
            if subtype == b"FileAttachment" {
                removed += 1;
            } else if subtype == b"Popup" && parent.is_some_and(|id| owners.contains(&id)) {
                // Окно уходит вслед за хозяином.
            } else {
                kept.push(item.clone());
            }
        }
        if kept.len() == items.len() {
            continue;
        }
        count += removed;
        match holder {
            Some(id) => {
                if let Ok(object) = doc.get_object_mut(id) {
                    *object = Object::Array(kept);
                }
            }
            None => {
                if let Ok(page) = doc.get_dictionary_mut(page_id) {
                    page.set("Annots", kept);
                }
            }
        }
    }
    count
}

/// Есть ли в документе встроенные файлы — где бы они ни лежали.
///
/// Признак — `/EF`: встроенный файл всегда достаётся через спецификацию с
/// этим ключом, будь она в дереве имён, в аннотации или в `/AF`.
pub fn has_embedded_files(doc: &Document) -> bool {
    fn walk(object: &Object) -> bool {
        match object {
            Object::Dictionary(dict) => dict.has(b"EF") || dict.iter().any(|(_, v)| walk(v)),
            Object::Stream(stream) => stream.dict.iter().any(|(_, v)| walk(v)),
            Object::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    doc.objects.values().any(walk)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    fn with_names(names: Dictionary, indirect: bool) -> Document {
        let mut doc = Document::with_version("1.7");
        let value = if indirect {
            Object::Reference(doc.add_object(names))
        } else {
            Object::Dictionary(names)
        };
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Names" => value });
        doc.trailer.set("Root", catalog);
        doc
    }

    fn names_of(doc: &Document) -> Option<Dictionary> {
        match doc.catalog().unwrap().get(b"Names").ok()? {
            Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
            Object::Dictionary(dict) => Some(dict.clone()),
            _ => None,
        }
    }

    #[test]
    fn destinations_survive_and_attachments_go() {
        for indirect in [false, true] {
            let mut doc = with_names(
                dictionary! {
                    "Dests" => dictionary! { "Names" => vec![Object::string_literal("a"), Object::Null] },
                    "EmbeddedFiles" => dictionary! { "Names" => Vec::<Object>::new() },
                    "JavaScript" => dictionary! { "Names" => Vec::<Object>::new() },
                },
                indirect,
            );
            let stripped = strip_names(&mut doc);
            assert_eq!(stripped, NamesStripped { embedded_files: true, javascript: true });
            let names = names_of(&doc).expect("назначения обязаны остаться");
            assert!(names.has(b"Dests"));
            assert!(!names.has(b"EmbeddedFiles") && !names.has(b"JavaScript"));
        }
    }

    #[test]
    fn an_emptied_names_dictionary_goes_away() {
        for indirect in [false, true] {
            let mut doc = with_names(
                dictionary! { "EmbeddedFiles" => dictionary! { "Names" => Vec::<Object>::new() } },
                indirect,
            );
            doc.catalog_mut().unwrap().set("Collection", dictionary! {});
            assert!(strip_names(&mut doc).embedded_files);
            let catalog = doc.catalog().unwrap();
            assert!(!catalog.has(b"Names") && !catalog.has(b"Collection"));
        }
    }

    #[test]
    fn a_hostile_link_in_the_middle_of_a_chain_hands_over_to_the_rest() {
        let mut doc = Document::with_version("1.7");
        let goto = dictionary! { "S" => "GoTo", "D" => vec![Object::Null, "Fit".into()] };
        let script = doc.add_object(dictionary! {
            "S" => "JavaScript",
            "JS" => Object::string_literal("app.alert(1)"),
            "Next" => vec![
                Object::Dictionary(dictionary! { "S" => "Launch", "F" => Object::string_literal("C:\\run.exe") }),
                Object::Dictionary(goto.clone()),
            ],
        });
        let link = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("https://example.com"), "Next" => script },
            "AA" => dictionary! { "E" => script },
        });
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Extra" => link });
        doc.trailer.set("Root", catalog);

        let stats = strip_active_content(&mut doc);
        assert_eq!(stats.actions, 2);
        assert_eq!(stats.additional_actions, 1);
        let link = doc.get_dictionary(link).unwrap();
        assert!(!link.has(b"AA"));
        let uri = link.get(b"A").unwrap().as_dict().unwrap();
        assert_eq!(uri.get(b"S").unwrap().as_name().unwrap(), b"URI");
        // Один уцелевший из массива — сам словарь, без массива вокруг.
        assert_eq!(uri.get(b"Next").unwrap(), &Object::Dictionary(goto));
    }

    /// Ключ остался где-то в документе — в любой вложенности.
    fn has_key(object: &Object, key: &[u8]) -> bool {
        match object {
            Object::Dictionary(dict) => {
                dict.has(key) || dict.iter().any(|(_, value)| has_key(value, key))
            }
            Object::Stream(stream) => {
                stream.dict.has(key) || stream.dict.iter().any(|(_, value)| has_key(value, key))
            }
            Object::Array(items) => items.iter().any(|item| has_key(item, key)),
            _ => false,
        }
    }

    /// Адрес сценария остался где-то в документе.
    fn has_script_uri(object: &Object) -> bool {
        match object {
            Object::Dictionary(dict) => dict.iter().any(|(key, value)| {
                (key == b"URI" && uri_is_script(value)) || has_script_uri(value)
            }),
            Object::Stream(stream) => stream.dict.iter().any(|(key, value)| {
                (key == b"URI" && uri_is_script(value)) || has_script_uri(value)
            }),
            Object::Array(items) => items.iter().any(has_script_uri),
            _ => false,
        }
    }

    /// Форма XFA, мультимедиа, адрес сценария и действие при открытии
    /// снимаются все и считаются.
    ///
    /// Раньше шредер снимал только каталог: `/XFA`, `/RichMedia` и
    /// `javascript:` в ссылках оставались, а документ назывался очищенным.
    #[test]
    fn xfa_rich_media_script_uris_and_open_action_go_away() {
        let mut doc = Document::with_version("1.7");
        let xfa = doc.add_object(Stream::new(dictionary! {}, b"<xdp:xdp>".to_vec()));
        let acroform = doc.add_object(dictionary! {
            "Fields" => Vec::<Object>::new(),
            "XFA" => xfa,
        });
        let media = doc.add_object(dictionary! { "Type" => "RichMediaContent" });
        let rich = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "RichMedia",
            "RichMedia" => media,
            "RichMediaExecute" => dictionary! { "S" => "RichMediaExecute" },
        });
        let link = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "A" => dictionary! {
                "S" => "URI",
                "URI" => Object::string_literal("javascript:app.alert(1)"),
            },
        });
        // Аннотации должны быть достижимы: недостижимое выбрасывается ещё
        // до обхода, и проверять было бы нечего.
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Annots" => vec![Object::Reference(rich), Object::Reference(link)],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
            "AcroForm" => Object::Reference(acroform),
            "OpenAction" => dictionary! {
                "S" => "JavaScript",
                "JS" => Object::string_literal("app.alert(2)"),
            },
        });
        doc.trailer.set("Root", catalog);

        let stats = strip_active_content(&mut doc);
        assert_eq!(stats.open_action, 1, "действие при открытии не посчитано");
        assert_eq!(stats.xfa, 1, "форма XFA не посчитана");
        assert!(stats.rich_media >= 2, "мультимедиа не посчитано: {}", stats.rich_media);
        assert_eq!(stats.script_uris, 1, "адрес сценария не посчитан");

        // Ни одного из этих ключей в документе не осталось.
        for object in doc.objects.values() {
            assert!(!has_key(object, b"XFA"), "форма XFA осталась в документе");
            assert!(!has_key(object, b"RichMedia"), "мультимедиа осталось в документе");
            assert!(
                !has_key(object, b"RichMediaExecute"),
                "запуск мультимедиа остался в документе"
            );
            assert!(!has_key(object, b"OpenAction"), "действие при открытии осталось");
            assert!(!has_script_uri(object), "адрес сценария остался в документе");
        }
    }

    #[test]
    fn a_structure_element_named_like_an_action_is_left_alone() {
        let mut doc = Document::with_version("1.7");
        let element = dictionary! { "Type" => "StructElem", "S" => "JavaScript" };
        let holder = doc.add_object(dictionary! { "A" => element.clone() });
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Extra" => holder });
        doc.trailer.set("Root", catalog);
        assert!(strip_active_content(&mut doc).is_empty());
        assert_eq!(doc.get_dictionary(holder).unwrap().get(b"A").unwrap(), &Object::Dictionary(element));
    }
}
