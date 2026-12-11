//! Глубокая очистка документа: каталог, примечания и встроенные изображения.
//!
//! Шредер метаданных (`privacy::shred_metadata`) снимает `/Info`, потоки XMP и
//! `/PieceInfo`, но до сих пор оставлял три вещи, о которых человек не
//! догадывается:
//!
//! * **Текст примечаний.** Имена авторов и даты снимались, а сами комментарии,
//!   всплывающие окна и их внешний вид оставались в файле.
//! * **Скрытые вложения** в `/Names → /EmbeddedFiles` и `/SpiderInfo`.
//! * **Exif внутри картинок**, и только у JPEG: у JPEG2000 и у остальных
//!   форматов метаданные не трогались вовсе.
//!
//! Здесь лежат примитивы, которые шредер вызывает по своим флагам. Каждый
//! возвращает, что именно нашёл и убрал: отчёт обязан говорить правду, а не
//! «очищено».
//!
//! ## Что не трогаем
//!
//! Поля формы (`/Subtype /Widget`) — это содержимое документа, а не комментарий:
//! у них `/T` — имя поля, по которому его находит форма, и обнулять его нельзя.
//! Ссылки (`/Link`) остаются: без них документ перестаёт быть документом.
//!
//! ## Про `/FlateDecode`
//!
//! Растры без фильтра и со сжатием `FlateDecode` хранят в потоке **только
//! пиксели** — текстовых сегментов, как в JPEG или PNG, у них нет. Поэтому
//! «пересобрать поток без чанков» здесь означает снять словарные метаданные
//! (`/Metadata`, `/PieceInfo`), а сами байты не трогать: любая их правка
//! испортила бы картинку.

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::pdfdoc;

/// Разыменовывает объект, если он — ссылка.
fn resolve<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Object> {
    match object {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    }
}

/// Снимает из каталога то, чего не видно в «свойствах документа»: скрытые
/// вложения и сведения о веб-обходе.
pub fn clear_catalog_extras(doc: &mut Document) -> Vec<String> {
    let mut removed = Vec::new();
    let Ok(catalog) = doc.catalog_mut() else {
        return removed;
    };
    let spider = catalog.remove(b"SpiderInfo").is_some();
    // `/Names` бывает и отдельным объектом, и словарём прямо в каталоге.
    let names = catalog.get(b"Names").ok().cloned();
    if spider {
        removed.push("Скрытые сведения о веб-обходе (/SpiderInfo)".into());
    }
    let Some(names) = names else {
        return removed;
    };

    match names {
        Object::Reference(id) => {
            if let Ok(Object::Dictionary(dict)) = doc.get_object_mut(id) {
                if dict.remove(b"EmbeddedFiles").is_some() {
                    removed.push("Скрытые вложения (/Names → /EmbeddedFiles)".into());
                }
                // Сценарии документа — то же скрытое содержимое, только код.
                // Отчёт обещал снять скрытые сведения, а сценарии в `/Names`
                // оставались: снимал их только шредер, отдельной строкой.
                if dict.remove(b"JavaScript").is_some() {
                    removed.push("Сценарии документа (/Names → /JavaScript)".into());
                }
            }
        }
        Object::Dictionary(mut dict) => {
            if dict.remove(b"EmbeddedFiles").is_some() {
                removed.push("Скрытые вложения (/Names → /EmbeddedFiles)".into());
            }
            if dict.remove(b"JavaScript").is_some() {
                removed.push("Сценарии документа (/Names → /JavaScript)".into());
            }
            // Словарь уходит, лишь когда опустел: в нём ещё могут быть
            // именованные назначения, на которых держатся ссылки.
            let empty = dict.iter().next().is_none();
            if let Ok(catalog) = doc.catalog_mut() {
                if empty {
                    catalog.remove(b"Names");
                } else {
                    catalog.set("Names", Object::Dictionary(dict));
                }
            }
        }
        _ => {}
    }
    removed
}

/// Снимает закладки документа (`/Outlines`).
pub fn clear_outlines(doc: &mut Document) -> Vec<String> {
    let Ok(catalog) = doc.catalog_mut() else {
        return Vec::new();
    };
    if catalog.remove(b"Outlines").is_some() {
        vec!["Закладки (/Outlines)".into()]
    } else {
        Vec::new()
    }
}

/// Действия, которые выполняют код или выходят за пределы документа.
///
/// `/Launch` запускает программу, `/JavaScript` выполняет сценарий. Остальные
/// (`GoTo`, `URI` на страницу) — навигация, и она в документе законна.
const UNSAFE_ACTIONS: [&[u8]; 2] = [b"Launch", b"JavaScript"];

/// Действие по щелчку или по триггеру опасное.
fn action_is_unsafe(dict: &Dictionary) -> bool {
    let Some(kind) = dict.get(b"S").and_then(Object::as_name).ok() else {
        return false;
    };
    if UNSAFE_ACTIONS.contains(&kind) {
        return true;
    }
    // Адрес сценария — код, как и действие JavaScript.
    kind == b"URI".as_slice()
        && dict
            .get(b"URI")
            .map(crate::ops::active::uri_is_script)
            .unwrap_or(false)
}

/// Действие опасное — с учётом того, что оно может лежать отдельным объектом.
fn action_value_is_unsafe(doc: &Document, value: &Object) -> bool {
    match value {
        Object::Reference(id) => doc
            .get_object(*id)
            .ok()
            .and_then(|object| object.as_dict().ok())
            .map(action_is_unsafe)
            .unwrap_or(false),
        Object::Dictionary(dict) => action_is_unsafe(dict),
        Object::Array(items) => items.iter().any(|item| action_value_is_unsafe(doc, item)),
        _ => false,
    }
}

/// Что снять у оставленной ссылки или поля.
struct ActionPlan {
    /// Действие по щелчку опасное — снять целиком.
    drop_a: bool,
    /// Триггеры, которые остаются: пусто — ключ `/AA` снимается.
    triggers: Dictionary,
    /// Триггеров не было вовсе — `/AA` не трогаем.
    had_triggers: bool,
}

/// Разбирает опасные действия ссылки или поля.
fn plan_unsafe_actions(doc: &Document, annot: &Dictionary) -> ActionPlan {
    let drop_a = annot
        .get(b"A")
        .ok()
        .map(|value| action_value_is_unsafe(doc, value))
        .unwrap_or(false);

    // `/AA` — словарь триггеров: ссылка или прямое содержимое.
    let raw: Vec<(Vec<u8>, Object)> = match annot.get(b"AA") {
        Ok(value) => match value.as_reference() {
            Ok(id) => doc
                .get_dictionary(id)
                .map(|dict| dict.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default(),
            Err(_) => match value {
                Object::Dictionary(dict) => {
                    dict.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                }
                _ => Vec::new(),
            },
        },
        Err(_) => Vec::new(),
    };
    let had_triggers = !raw.is_empty();
    let mut triggers = Dictionary::new();
    for (key, value) in raw {
        if !action_value_is_unsafe(doc, &value) {
            triggers.set(key, value);
        }
    }
    ActionPlan {
        drop_a,
        triggers,
        had_triggers,
    }
}

/// Применяет план: снимает опасное действие и опасные триггеры.
fn apply_unsafe_actions(annot: &mut Dictionary, plan: &ActionPlan) {
    if plan.drop_a {
        annot.remove(b"A");
    }
    if !plan.had_triggers {
        return;
    }
    if plan.triggers.is_empty() {
        annot.remove(b"AA");
    } else {
        // Ссылку разворачиваем в словарь прямо здесь: так опасный триггер
        // снимается точечно, а старый объект остаётся недостижимым и уйдёт
        // при записи.
        annot.set("AA", Object::Dictionary(plan.triggers.clone()));
    }
}

/// Снимает опасные действия у всех аннотаций документа.
///
/// Ссылка и поле остаются: небезопасно не то, что они есть, а то, что по
/// ним можно запустить программу или выполнить сценарий.
pub fn clear_unsafe_annotation_actions(doc: &mut Document) -> u32 {
    let mut count = 0;
    for page_id in pdfdoc::page_ids(doc) {
        for id in pdfdoc::annotation_ids(doc, page_id) {
            let Some(Object::Dictionary(annot)) = doc.get_object(id).ok().cloned() else {
                continue;
            };
            let plan = plan_unsafe_actions(doc, &annot);
            if !plan.drop_a && !plan.had_triggers {
                continue;
            }
            if let Ok(Object::Dictionary(target)) = doc.get_object_mut(id) {
                apply_unsafe_actions(target, &plan);
            }
            count += 1;
        }
    }
    count
}

/// Удаляет примечания и комментарии целиком.
///
/// Вместе с аннотацией уходят её всплывающее окно (`/Popup`) и потоки внешнего
/// вида: они становятся недостижимыми, а `pdfdoc::remove_objects` заодно
/// вычищает ссылки на них из оставшихся словарей. Ссылки и поля формы
/// остаются — но без опасных действий: по ссылке больше нельзя ни запустить
/// программу, ни выполнить сценарий.
pub fn remove_annotations(doc: &mut Document) -> Vec<String> {
    let mut removed = 0u32;
    let mut kept = 0u32;
    let mut cleared = 0u32;
    let mut doomed: Vec<ObjectId> = Vec::new();

    for page_id in pdfdoc::page_ids(doc) {
        let Ok(page) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(annots) = page.get(b"Annots") else {
            continue;
        };
        let (holder, items) = match annots {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(Object::Array(items)) => (Some(*id), items.clone()),
                _ => continue,
            },
            Object::Array(items) => (None, items.clone()),
            _ => continue,
        };

        let mut survivors: Vec<Object> = Vec::with_capacity(items.len());
        for item in items {
            let subtype = resolve(doc, &item)
                .and_then(|object| object.as_dict().ok())
                .and_then(|dict| dict.get(b"Subtype").ok())
                .and_then(|object| object.as_name().ok())
                .map(|name| name.to_vec())
                .unwrap_or_default();
            let keep = subtype == b"Link" || subtype == b"Widget";
            if keep {
                kept += 1;
                // Ссылка остаётся ссылкой, но опасное действие снимаем:
                // иначе по ней запускается программа или сценарий.
                if let Some(id) = item.as_reference().ok() {
                    if let Some(Object::Dictionary(annot)) = doc.get_object(id).ok().cloned() {
                        let plan = plan_unsafe_actions(doc, &annot);
                        if plan.drop_a || plan.had_triggers {
                            if let Ok(Object::Dictionary(target)) = doc.get_object_mut(id) {
                                apply_unsafe_actions(target, &plan);
                            }
                            cleared += 1;
                        }
                    }
                }
                survivors.push(item);
            } else {
                removed += 1;
                if let Object::Reference(id) = &item {
                    doomed.push(*id);
                }
            }
        }

        match holder {
            Some(id) => {
                if let Ok(object) = doc.get_object_mut(id) {
                    *object = Object::Array(survivors);
                }
            }
            None => {
                if let Ok(page) = doc.get_dictionary_mut(page_id) {
                    page.set("Annots", survivors);
                }
            }
        }
    }

    pdfdoc::remove_objects(doc, &doomed);

    if removed == 0 {
        return Vec::new();
    }
    let mut report = vec![format!("Удалено примечаний и комментариев: {removed}")];
    if kept > 0 {
        report.push(format!("Оставлено ссылок и полей формы: {kept}"));
    }
    if cleared > 0 {
        report.push(format!("Снято опасных действий у ссылок и полей: {cleared}"));
    }
    report
}

/// Оставляет примечания, но убирает из них всё, что указывает на человека.
///
/// Автор и тема становятся пустыми строками, даты — тоже: так текст заметки
/// остаётся читаемым, а кто и когда её оставил — нет. Форматированный ответ
/// (`/RC`) и ссылка на исходную реплику (`/IRT`) снимаются целиком: они
/// хранят копию чужого текста и структуру переписки.
pub fn anonymize_annotations(doc: &mut Document) -> u32 {
    let mut count = 0;
    for page_id in pdfdoc::page_ids(doc) {
        for id in pdfdoc::annotation_ids(doc, page_id) {
            let Ok(Object::Dictionary(annot)) = doc.get_object_mut(id) else {
                continue;
            };
            // У поля формы `/T` — имя поля, а не автор.
            if annot.get(b"Subtype").ok().and_then(|object| object.as_name().ok()) == Some(b"Widget") {
                continue;
            }
            let mut hit = false;
            for key in [b"T".as_slice(), b"Subj", b"CreationDate", b"M"] {
                if annot.has(key) {
                    annot.set(key, Object::String(Vec::new(), lopdf::StringFormat::Literal));
                    hit = true;
                }
            }
            for key in [b"RC".as_slice(), b"IRT"] {
                hit |= annot.remove(key).is_some();
            }
            if hit {
                count += 1;
            }
        }
    }
    count
}

/// Имена фильтров потока.
fn filter_names(dict: &lopdf::Dictionary) -> Vec<Vec<u8>> {
    match dict.get(b"Filter") {
        Ok(Object::Name(name)) => vec![name.clone()],
        Ok(Object::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_name().ok().map(|name| name.to_vec()))
            .collect(),
        _ => Vec::new(),
    }
}

/// Чистит метаданные внутри встроенных изображений.
///
/// JPEG теряет сегменты `APP1` (Exif и XMP), `APP13` (IPTC) и `COM`;
/// JPEG2000 — блоки `xml ` и `uuid`. Квантовые таблицы, таблицы Хаффмана и
/// сжатые данные скана остаются байт в байт, поэтому картинка не теряет
/// качества. У остальных форматов снимаются словарные метаданные.
pub fn clean_images(doc: &mut Document) -> Vec<String> {
    let mut jpeg = 0u32;
    let mut jp2 = 0u32;
    let mut dicts = 0u32;

    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(stream) = doc.objects.get(&id).and_then(|object| object.as_stream().ok()) else {
            continue;
        };
        if stream.dict.get(b"Subtype").ok().and_then(|object| object.as_name().ok()) != Some(b"Image") {
            continue;
        }
        let filters = filter_names(&stream.dict);
        let cleaned = if filters.iter().any(|name| name == b"DCTDecode") {
            jpeg_without_metadata(&stream.content)
        } else if filters.iter().any(|name| name == b"JPXDecode") {
            jp2_without_metadata(&stream.content)
        } else {
            None
        };

        let Ok(stream) = doc.get_object_mut(id).and_then(|object| object.as_stream_mut()) else {
            continue;
        };
        if let Some(cleaned) = cleaned {
            stream.set_content(cleaned);
            if filters.iter().any(|name| name == b"DCTDecode") {
                jpeg += 1;
            } else {
                jp2 += 1;
            }
        }
        let mut hit = false;
        for key in [b"Metadata".as_slice(), b"PieceInfo"] {
            hit |= stream.dict.remove(key).is_some();
        }
        if hit {
            dicts += 1;
        }
    }

    let mut report = Vec::new();
    if jpeg > 0 {
        report.push(format!("Exif, XMP и IPTC внутри JPEG-картинок: {jpeg}"));
    }
    if jp2 > 0 {
        report.push(format!("Метаданные внутри JPEG2000: {jp2}"));
    }
    if dicts > 0 {
        report.push(format!("Словарные метаданные изображений: {dicts}"));
    }
    report
}

/// JPEG без сегментов `APP1`, `APP13` и `COM`.
///
/// Возвращает `None`, если таких сегментов не было: лишний раз переписывать
/// поток незачем. Данные после `SOS` копируются как есть — с учётом
/// заполнения `0xFF00` и маркеров перезапуска.
pub fn jpeg_without_metadata(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..2]);

    let mut i = 2usize;
    let mut removed = 0u32;
    while i + 1 < bytes.len() {
        if bytes[i] != 0xFF {
            // Разметка кончилась раньше времени — дальше копируем хвост.
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        let marker = bytes[i + 1];
        // Маркеры без длины: начало изображения, перезапуск, заполнение.
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            out.extend_from_slice(&bytes[i..i + 2]);
            i += 2;
            continue;
        }
        if marker == 0xD9 {
            out.extend_from_slice(&bytes[i..i + 2]);
            break;
        }
        if i + 4 > bytes.len() {
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        let length = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        let end = i + 2 + length;
        if length < 2 || end > bytes.len() {
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        if matches!(marker, 0xE1 | 0xED | 0xFE) {
            removed += 1;
        } else {
            out.extend_from_slice(&bytes[i..end]);
        }
        i = end;

        if marker == 0xDA {
            // Энтропийные данные: до следующего настоящего маркера.
            let start = i;
            while i + 1 < bytes.len() {
                if bytes[i] == 0xFF {
                    let next = bytes[i + 1];
                    if next == 0x00 || (0xD0..=0xD7).contains(&next) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            out.extend_from_slice(&bytes[start..i]);
        }
    }

    if removed == 0 {
        None
    } else {
        Some(out)
    }
}

/// JPEG2000 без блоков `xml ` и `uuid`.
///
/// В PDF чаще лежит «голый» кодовый поток (`FF4F FF51`) — в нём метаданных
/// нет, и возвращается `None`.
pub fn jp2_without_metadata(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 16 || bytes[..4] != [0, 0, 0, 0x0C] || &bytes[4..8] != b"jP  " {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut removed = 0u32;
    while i + 8 <= bytes.len() {
        let mut length = u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as u64;
        let kind = &bytes[i + 4..i + 8];
        let mut header = 8u64;
        if length == 1 {
            if i + 16 > bytes.len() {
                break;
            }
            let mut wide = [0u8; 8];
            wide.copy_from_slice(&bytes[i + 8..i + 16]);
            length = u64::from_be_bytes(wide);
            header = 16;
        } else if length == 0 {
            length = (bytes.len() - i) as u64;
        }
        if length < header {
            break;
        }
        let end = i + length as usize;
        if end > bytes.len() {
            out.extend_from_slice(&bytes[i..]);
            break;
        }
        if kind == b"xml " || kind == b"uuid" {
            removed += 1;
        } else {
            out.extend_from_slice(&bytes[i..end]);
        }
        i = end;
    }

    if removed == 0 {
        None
    } else {
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use lopdf::{dictionary, Stream};

    use super::*;

    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    /// JPEG с Exif, IPTC и комментарием, но с настоящими таблицами и данными.
    fn jpeg_with_metadata() -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8];
        bytes.extend(segment(0xE1, b"Exif\0\0MM\0\0"));
        bytes.extend(segment(0xED, b"Photoshop"));
        bytes.extend(segment(0xFE, "снимок".as_bytes()));
        bytes.extend(segment(0xDB, &[0x00, 0x10, 0x20]));
        bytes.extend(segment(0xDA, &[0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]));
        // Данные скана со вставленным байтом 0xFF и маркером перезапуска.
        bytes.extend_from_slice(&[0xAB, 0xFF, 0x00, 0xCD, 0xFF, 0xD0, 0xEF]);
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        bytes
    }

    fn has_marker(bytes: &[u8], marker: u8) -> bool {
        bytes.windows(2).any(|pair| pair == [0xFF, marker])
    }

    /// Страница с аннотациями: словари кладутся отдельными объектами, как в
    /// настоящем документе.
    fn page_with_annots(annots: Vec<lopdf::Dictionary>) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let mut items = Vec::new();
        for dict in annots {
            items.push(Object::Reference(doc.add_object(Object::Dictionary(dict))));
        }
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "Annots" => items,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        doc
    }

    fn first_page(doc: &Document) -> ObjectId {
        pdfdoc::page_ids(doc)[0]
    }

    #[test]
    fn exif_iptc_and_comment_segments_are_cut_out() {
        let clean = jpeg_without_metadata(&jpeg_with_metadata()).expect("сегменты были");
        assert!(!has_marker(&clean, 0xE1), "Exif остался");
        assert!(!has_marker(&clean, 0xED), "IPTC остался");
        assert!(!has_marker(&clean, 0xFE), "комментарий остался");
    }

    #[test]
    fn tables_and_scan_data_survive() {
        let clean = jpeg_without_metadata(&jpeg_with_metadata()).expect("сегменты были");
        assert!(has_marker(&clean, 0xDB), "таблица квантования пропала");
        assert!(has_marker(&clean, 0xDA), "начало скана пропало");
        assert!(
            clean.windows(7).any(|window| window == [0xAB, 0xFF, 0x00, 0xCD, 0xFF, 0xD0, 0xEF]),
            "данные скана искажены"
        );
        assert_eq!(&clean[clean.len() - 2..], &[0xFF, 0xD9], "конец файла потерян");
    }

    #[test]
    fn a_clean_jpeg_is_left_alone() {
        let mut bytes = vec![0xFF, 0xD8];
        bytes.extend(segment(0xDB, &[0x00, 0x10]));
        bytes.extend_from_slice(&[0xFF, 0xD9]);
        assert!(jpeg_without_metadata(&bytes).is_none());
    }

    #[test]
    fn jp2_metadata_boxes_are_cut_out() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&12u32.to_be_bytes());
        bytes.extend_from_slice(b"jP  ");
        bytes.extend_from_slice(&[0x0D, 0x0A, 0x87, 0x0A]);
        bytes.extend_from_slice(&12u32.to_be_bytes());
        bytes.extend_from_slice(b"xml ");
        bytes.extend_from_slice(b"<x/>");
        bytes.extend_from_slice(&16u32.to_be_bytes());
        bytes.extend_from_slice(b"uuid");
        bytes.extend_from_slice(&[0u8; 8]);
        bytes.extend_from_slice(&12u32.to_be_bytes());
        bytes.extend_from_slice(b"jp2h");
        bytes.extend_from_slice(&[0u8; 4]);

        let clean = jp2_without_metadata(&bytes).expect("блоки были");
        assert!(!clean.windows(4).any(|window| window == b"xml "));
        assert!(!clean.windows(4).any(|window| window == b"uuid"));
        assert!(clean.windows(4).any(|window| window == b"jp2h"));
    }

    #[test]
    fn a_bare_codestream_has_nothing_to_clean() {
        assert!(jp2_without_metadata(&[0xFF, 0x4F, 0xFF, 0x51, 0, 0, 0, 0]).is_none());
    }

    #[test]
    fn comments_are_removed_and_links_stay() {
        let mut doc = page_with_annots(vec![
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Link",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            },
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Text",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                "Contents" => pdfdoc::text_string("Заметка"),
                "T" => pdfdoc::text_string("Иван"),
            },
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Popup",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            },
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                "T" => pdfdoc::text_string("поле"),
            },
        ]);
        let removed = super::remove_annotations(&mut doc);
        assert!(!removed.is_empty(), "отчёт молчит");
        let left = pdfdoc::annotation_ids(&doc, first_page(&doc));
        assert_eq!(left.len(), 2, "ссылка и поле формы должны остаться");
        let text = doc
            .objects
            .values()
            .filter_map(|object| object.as_dict().ok())
            .any(|dict| dict.get(b"Contents").is_ok());
        assert!(!text, "текст заметки остался в документе");
    }

    #[test]
    fn authors_are_blanked_and_field_names_survive() {
        let mut doc = page_with_annots(vec![
            dictionary! {
                "Subtype" => "Text",
                "T" => pdfdoc::text_string("Иван"),
                "M" => "D:20240101000000",
                "Subj" => pdfdoc::text_string("Тема"),
                "Contents" => pdfdoc::text_string("Заметка"),
            },
            dictionary! {
                "Subtype" => "Widget",
                "T" => pdfdoc::text_string("поле"),
            },
        ]);
        assert_eq!(super::anonymize_annotations(&mut doc), 1);
        let ids = pdfdoc::annotation_ids(&doc, first_page(&doc));
        let note = doc.get_dictionary(ids[0]).expect("заметка");
        assert!(note.get(b"T").expect("автор").as_str().expect("строка").is_empty());
        assert!(note.get(b"M").expect("дата").as_str().expect("строка").is_empty());
        assert_eq!(
            lopdf::decode_text_string(note.get(b"Contents").expect("текст")).expect("декодировать"),
            "Заметка"
        );
        let widget = doc.get_dictionary(ids[1]).expect("поле");
        assert_eq!(
            lopdf::decode_text_string(widget.get(b"T").expect("имя")).expect("декодировать"),
            "поле"
        );
    }

    #[test]
    fn hidden_attachments_and_outlines_are_removed() {
        let mut doc = page_with_annots(Vec::new());
        let names_id = doc.add_object(dictionary! { "EmbeddedFiles" => Vec::<Object>::new() });
        let outlines_id = doc.new_object_id();
        let catalog_id = doc
            .trailer
            .get(b"Root")
            .expect("корень")
            .as_reference()
            .expect("ссылка на каталог");
        {
            let catalog = doc.get_dictionary_mut(catalog_id).expect("каталог");
            catalog.set("Names", Object::Reference(names_id));
            catalog.set("Outlines", Object::Reference(outlines_id));
            catalog.set("SpiderInfo", Object::Null);
        }

        assert!(!super::clear_catalog_extras(&mut doc).is_empty());
        assert!(!super::clear_outlines(&mut doc).is_empty());
        let catalog = doc.get_dictionary(catalog_id).expect("каталог");
        assert!(catalog.get(b"Outlines").is_err(), "закладки остались");
        assert!(catalog.get(b"SpiderInfo").is_err(), "сведения об обходе остались");
        assert!(
            doc.get_dictionary(names_id)
                .expect("имена")
                .get(b"EmbeddedFiles")
                .is_err(),
            "вложения остались"
        );
    }

    /// Сценарии документа в `/Names` — скрытое содержимое, и очистка
    /// обещает снять его.
    #[test]
    fn document_scripts_in_names_go_away() {
        let mut doc = page_with_annots(Vec::new());
        let names_id = doc.add_object(dictionary! {
            "JavaScript" => dictionary! { "Names" => Vec::<Object>::new() },
            "Dests" => dictionary! { "Names" => Vec::<Object>::new() },
        });
        let catalog_id = doc
            .trailer
            .get(b"Root")
            .expect("корень")
            .as_reference()
            .expect("ссылка на каталог");
        {
            let catalog = doc.get_dictionary_mut(catalog_id).expect("каталог");
            catalog.set("Names", Object::Reference(names_id));
        }

        let report = super::clear_catalog_extras(&mut doc);
        assert!(
            report.iter().any(|line| line.contains("JavaScript")),
            "отчёт молчит о сценариях: {report:?}"
        );
        let names = doc.get_dictionary(names_id).expect("имена");
        assert!(names.get(b"JavaScript").is_err(), "сценарии остались");
        assert!(names.get(b"Dests").is_ok(), "назначения пропали зря");
    }

    /// Ссылка и поле остаются, но опасных действий у них больше нет.
    #[test]
    fn links_and_widgets_lose_dangerous_actions() {
        let mut doc = page_with_annots(vec![
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Link",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                "A" => dictionary! {
                    "S" => "Launch",
                    "F" => pdfdoc::text_string("C:\\run.exe"),
                },
                "AA" => dictionary! {
                    "E" => dictionary! {
                        "S" => "JavaScript",
                        "JS" => pdfdoc::text_string("app.alert(1)"),
                    },
                    "X" => dictionary! { "S" => "GoTo", "D" => vec![Object::Null, "Fit".into()] },
                },
            },
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
                "A" => dictionary! {
                    "S" => "URI",
                    "URI" => pdfdoc::text_string("javascript:app.alert(2)"),
                },
            },
        ]);
        super::remove_annotations(&mut doc);
        let ids = pdfdoc::annotation_ids(&doc, first_page(&doc));
        assert_eq!(ids.len(), 2, "ссылка и поле должны остаться");

        let link = doc.get_dictionary(ids[0]).expect("ссылка");
        assert!(link.get(b"A").is_err(), "запуск программы остался");
        let triggers = link.get(b"AA").expect("триггеры").as_dict().expect("словарь");
        assert!(triggers.get(b"E").is_err(), "сценарий в триггере остался");
        assert!(triggers.get(b"X").is_ok(), "переход по событию сняли зря");

        let widget = doc.get_dictionary(ids[1]).expect("поле");
        assert!(widget.get(b"A").is_err(), "адрес сценария остался");
    }

    #[test]
    fn exif_inside_an_embedded_photo_is_cut_out() {
        let mut doc = page_with_annots(Vec::new());
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 1,
                "Height" => 1,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
                "Metadata" => Object::Null,
            },
            jpeg_with_metadata(),
        ));

        let report = super::clean_images(&mut doc);
        assert!(!report.is_empty(), "отчёт молчит");
        let stream = doc.get_object(image_id).expect("картинка").as_stream().expect("поток");
        assert!(!has_marker(&stream.content, 0xE1), "Exif остался в картинке");
        assert!(stream.dict.get(b"Metadata").is_err(), "словарные метаданные остались");
    }

    #[test]
    fn a_raw_raster_keeps_its_pixels() {
        let mut doc = page_with_annots(Vec::new());
        let pixels = vec![7u8; 12];
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 2,
                "Height" => 2,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "FlateDecode",
            },
            pixels.clone(),
        ));
        super::clean_images(&mut doc);
        let stream = doc.get_object(image_id).expect("картинка").as_stream().expect("поток");
        assert_eq!(stream.content, pixels, "пиксели растровой картинки изменились");
    }
}
