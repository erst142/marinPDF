//! Урезание встроенных шрифтов.
//!
//! ## Зачем
//!
//! В документ, вынесенный из Word или LibreOffice, шрифт встроен целиком:
//! вместе со всеми глифами, каких в тексте нет. У Arial весит мегабайт, а
//! в документе используется десяток букв. Подмножество оставляет только нужные
//! глифы, и файл худеет на десятки и сотни килобайт.
//!
//! ## Почему так сложно
//!
//! Глиф в шрифте и код символа в потоке страницы — разные вещи, и связаны
//! они таблицей. Для составного шрифта (`Type0` с `Identity-H`) код в потоке
//! — это `CID`, а `CIDToGIDMap` говорит, какой это глиф. Подмножество
//! перенумеровывает глифы, поэтому таблицу приходится переписать.
//!
//! Остальное менять не нужно: `/W` (ширины) и `/ToUnicode` (текст для
//! копирования) адресованы по `CID`, а он остаётся прежним. Поток страницы
//! тоже не трогаем — а это значит, что выделение, поиск и копирование
//! продолжают работать.
//!
//! ## Когда шрифт не трогаем
//!
//! * Кодировка не `Identity-H`: код в потоке и `CID` — разные числа, и
//!   пересчитывать их без разбора `CMap` нельзя.
//! * Потомок не `CIDFontType2` с TrueType-программой: для `CIDFontType0`
//!   адресация глифов идёт через `CFF`-charset, и подмножество перенумерует
//!   его так, что старые `CID` перестают работать.
//! * Шрифт из формы (`/AcroForm`): человек вводит в поле любые символы, и
//!   глифы, которых нет в тексте, понадобятся ему.
//! * Шрифт, чья лицензия запрещает подмножество (`fsType`).
//! * Шрифт, чья программа поделена с другим шрифтом: подмножество для
//!   одного сломало бы второй.
//! * Шрифт, в использовании которого мы не уверены: глифы собраны по
//!   потокам страниц, форм, узоров и внешнего вида аннотаций, и если хоть
//!   один поток прочитать не удалось, шрифт не трогаем вовсе — текст поедет.
//!
//! В любом из этих случаев шрифт остаётся как был. Лучше файл на два
//! килобайта тяжелее, чем испорченный текст.

use std::collections::{BTreeSet, HashMap, HashSet};

use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use crate::editor::content as page_content;
use crate::editor::tokens::{self, Operand};

/// Что удалось сделать со шрифтами.
#[derive(Debug, Default, Clone, Copy)]
pub struct FontSubsetStats {
    /// Сколько шрифтов урезано.
    pub fonts: u32,
    /// На сколько байт похудели программы шрифтов.
    pub saved: u64,
    /// Сколько шрифтов пропущено.
    pub skipped: u32,
}

/// Путь от словаря объекта до вложенного словаря: ключи по дороге.
///
/// Все ключи в цепочке ведут в **прямые** словари: прямые словари лежат
/// внутри своего родителя и правятся на месте.
type Chain = Vec<Vec<u8>>;

/// Словарь объекта: у обычного объекта он сам, у потока — в его словаре.
fn object_dict(object: &Object) -> Option<&Dictionary> {
    match object {
        Object::Dictionary(dictionary) => Some(dictionary),
        Object::Stream(stream) => Some(&stream.dict),
        _ => None,
    }
}

/// То же, но с правом записи.
fn object_dict_mut(doc: &mut Document, id: ObjectId) -> Option<&mut Dictionary> {
    match doc.objects.get_mut(&id)? {
        Object::Dictionary(dictionary) => Some(dictionary),
        Object::Stream(stream) => Some(&mut stream.dict),
        _ => None,
    }
}

/// Заменить значение по пути в словаре.
///
/// Путь ведёт через **прямые** словари: они лежат внутри своего родителя,
/// и до них можно дойти, не выпуская родителя из рук.
fn replace_in_dict(dict: &mut Dictionary, path: &[Vec<u8>], value: Object) -> bool {
    let Some((first, rest)) = path.split_first() else {
        return false;
    };
    if rest.is_empty() {
        dict.set(first.clone(), value);
        return true;
    }
    let Ok(slot) = dict.get_mut(first) else {
        return false;
    };
    match slot {
        Object::Dictionary(inner) => replace_in_dict(inner, rest, value),
        _ => false,
    }
}

/// Выносит шрифты и их части в отдельные объекты.
///
/// ## Зачем
///
/// Часть документов пишет словари шрифтов прямо на месте:
/// `/Font << /F1 << /Subtype /Type0 … >> >>`. Мысля о шрифте мы адресуем по
/// номеру объекта, а у прямого словаря номера нет — такой шрифт не попадал
/// ни в сбор кодов, ни в урезание, и молчал.
///
/// Вынос ничего не меняет в документе: те же словари, те же значения, только
/// адресуемые. Так поступают и сами писатели PDF.
///
/// Выносим три уровня: сам шрифт, его потомок (`/DescendantFonts`) и
/// описание (`/FontDescriptor`). После этого про шрифт можно говорить
/// «объект такой-то» — и менять его содержимое.
fn externalize(doc: &mut Document) {
    externalize_fonts(doc);
    externalize_descendants(doc);
    externalize_descriptors(doc);
}

/// Словари шрифтов из ресурсов — в отдельные объекты.
fn externalize_fonts(doc: &mut Document) {
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(object) = doc.objects.get(&id) else {
            continue;
        };
        let Some(dict) = object_dict(object) else {
            continue;
        };
        let mut chain: Chain = Vec::new();
        let mut found: Vec<(Chain, Dictionary)> = Vec::new();
        collect_font_dicts(dict, &mut chain, &mut found, 0);
        if found.is_empty() {
            continue;
        }
        // Копия словаря объекта: в ней меняем ссылки на шрифты.
        let mut copy = dict.clone();
        for (path, font) in &found {
            let new_id = doc.add_object(Object::Dictionary(font.clone()));
            replace_in_dict(&mut copy, path, Object::Reference(new_id));
        }
        if let Some(target) = object_dict_mut(doc, id) {
            *target = copy;
        }
    }
}

/// Ищет прямые словари шрифтов, доходя до них через прямые словари.
///
/// Прямой словарь шрифта узнаём по `/Subtype`: `/Type0`, `/TrueType` и
/// прочие. Где он лежит — в словаре ресурсов или ещё где-то — неважно:
/// выносим любой.
fn collect_font_dicts(
    dict: &Dictionary,
    chain: &mut Chain,
    out: &mut Vec<(Chain, Dictionary)>,
    depth: usize,
) {
    // Глубина вложенности ограничена: документ с сотнями уровней вложенных
    // словарей — это уже не документ, а ошибка.
    if depth > 6 {
        return;
    }
    for (key, value) in dict.iter() {
        let Object::Dictionary(inner) = value else {
            continue;
        };
        if is_font_dict(inner) {
            let mut path = chain.clone();
            path.push(key.clone());
            out.push((path, inner.clone()));
        }
        chain.push(key.clone());
        collect_font_dicts(inner, chain, out, depth + 1);
        chain.pop();
    }
}

/// Шрифт ли это: у шрифта есть `/Subtype` одного из шрифтовых типов.
fn is_font_dict(dict: &Dictionary) -> bool {
    let Ok(subtype) = dict.get(b"Subtype") else {
        return false;
    };
    let Ok(name) = subtype.as_name() else {
        return false;
    };
    matches!(
        name,
        b"Type0" | b"Type1" | b"TrueType" | b"Type3" | b"MMType1" | b"CIDFontType0" | b"CIDFontType2"
    )
}

/// Потомки составных шрифтов (`/DescendantFonts`) — в отдельные объекты.
///
/// Массив потомков лежит либо прямо в словаре шрифта, либо за ссылкой —
/// тогда он сам отдельный объект. Оба вида встречаются.
fn externalize_descendants(doc: &mut Document) {
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let array_id = {
            let Some(dict) = object_dict_mut(doc, id) else {
                continue;
            };
            let Ok(value) = dict.get(b"DescendantFonts") else {
                continue;
            };
            match value {
                Object::Array(_) => None,
                Object::Reference(array_id) => Some(*array_id),
                _ => continue,
            }
        };
        match array_id {
            // Массив — за ссылкой: он отдельный объект.
            Some(array_id) => {
                let copy = match doc.get_object(array_id) {
                    Ok(Object::Array(items)) => match items.first() {
                        Some(Object::Dictionary(descendant)) => Some(descendant.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let Some(copy) = copy else {
                    continue;
                };
                let new_id = doc.add_object(Object::Dictionary(copy));
                if let Ok(Object::Array(items)) = doc.get_object_mut(array_id) {
                    items[0] = Object::Reference(new_id);
                }
            }
            // Массив — прямо в словаре шрифта.
            None => {
                let copy = {
                    let Some(dict) = object_dict_mut(doc, id) else {
                        continue;
                    };
                    let Ok(value) = dict.get(b"DescendantFonts") else {
                        continue;
                    };
                    let Object::Array(items) = value else {
                        continue;
                    };
                    match items.first() {
                        Some(Object::Dictionary(descendant)) => Some(descendant.clone()),
                        _ => None,
                    }
                };
                let Some(copy) = copy else {
                    continue;
                };
                let new_id = doc.add_object(Object::Dictionary(copy));
                let Some(dict) = object_dict_mut(doc, id) else {
                    continue;
                };
                let Ok(value) = dict.get_mut(b"DescendantFonts") else {
                    continue;
                };
                let Object::Array(items) = value else {
                    continue;
                };
                items[0] = Object::Reference(new_id);
            }
        }
    }
}

/// Описания шрифтов (`/FontDescriptor`) — в отдельные объекты.
fn externalize_descriptors(doc: &mut Document) {
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let copy = {
            let Some(dict) = object_dict_mut(doc, id) else {
                continue;
            };
            match dict.get(b"FontDescriptor") {
                Ok(Object::Dictionary(descriptor)) => Some(descriptor.clone()),
                _ => None,
            }
        };
        let Some(copy) = copy else {
            continue;
        };
        let new_id = doc.add_object(Object::Dictionary(copy));
        let Some(dict) = object_dict_mut(doc, id) else {
            continue;
        };
        if matches!(dict.get(b"FontDescriptor"), Ok(Object::Dictionary(_))) {
            dict.set(b"FontDescriptor", Object::Reference(new_id));
        }
    }
}

/// Коды символов, встретившиеся у шрифта.
#[derive(Default)]
struct Usage {
    codes: BTreeSet<u16>,
}

/// Что за шрифт и что с ним можно сделать.
struct Plan {
    /// Потомок: `CIDFontType2`, у него `/CIDToGIDMap` и `/FontDescriptor`.
    descendant: ObjectId,
    /// Файл шрифта: `/FontFile2`.
    program: ObjectId,
    /// Описание шрифта: там живёт `/Length1`.
    descriptor: ObjectId,
}

/// Урезает встроенные шрифты документа.
///
/// Возвращает, сколько шрифтов урезано и сколько байт на этом сэкономлено.
pub fn subset_fonts(doc: &mut Document) -> FontSubsetStats {
    // Прямые словари шрифтов — в отдельные объекты: дальше мы адресуем
    // шрифты по номеру объекта, а у прямого словаря номера нет.
    externalize(doc);
    let mut usage: HashMap<ObjectId, Usage> = HashMap::new();
    // Шрифты, про которые нельзя сказать, что ими нарисовано: их не трогаем.
    let mut unsure: HashSet<ObjectId> = HashSet::new();
    collect_usage(doc, &mut usage, &mut unsure);
    if usage.is_empty() {
        return FontSubsetStats::default();
    }

    // Шрифты полей формы: человек вводит в них любые символы.
    let interactive = interactive_fonts(doc);

    // Одна и та же программа у двух шрифтов: урезать её нельзя — второй
    // шрифт останется со старыми номерами глифов.
    let mut programs: HashMap<ObjectId, u32> = HashMap::new();
    for font in usage.keys() {
        if let Some(plan) = plan_font(doc, *font) {
            *programs.entry(plan.program).or_default() += 1;
        }
    }

    let mut stats = FontSubsetStats::default();
    let fonts: Vec<ObjectId> = usage.keys().copied().collect();
    for font in fonts {
        let Some(plan) = plan_font(doc, font) else {
            stats.skipped += 1;
            continue;
        };
        if interactive.contains(&font) {
            stats.skipped += 1;
            continue;
        }
        if unsure.contains(&font) {
            stats.skipped += 1;
            continue;
        }
        if programs.get(&plan.program).copied().unwrap_or(0) > 1 {
            stats.skipped += 1;
            continue;
        }
        let codes = &usage[&font].codes;
        if codes.is_empty() {
            stats.skipped += 1;
            continue;
        }
        match subset_font(doc, &plan, codes) {
            Some(saved) => {
                stats.fonts += 1;
                stats.saved += saved;
            }
            None => {
                stats.skipped += 1;
            }
        }
    }
    stats
}

/// Урезает один шрифт. `Some` — сколько байт сэкономлено.
fn subset_font(doc: &mut Document, plan: &Plan, codes: &BTreeSet<u16>) -> Option<u64> {
    // Читаем программу шрифта.
    let program = doc.get_object(plan.program).ok()?.as_stream().ok()?;
    let data = program.decompressed_content().ok()?;
    if data.is_empty() {
        return None;
    }
    let face = ttf_parser::Face::parse(&data, 0).ok()?;
    // Лицензия может запрещать подмножество: тогда шрифт идёт целиком.
    let allowed = face
        .tables()
        .os2
        .map(|os2| os2.is_subsetting_allowed())
        .unwrap_or(true);
    if !allowed {
        return None;
    }
    // Коллекция шрифтов: какой из них наш — неизвестно, а подмножество
    // берёт номер извне.
    if ttf_parser::fonts_in_collection(&data).is_some() {
        return None;
    }

    // Таблица «CID → GID»: какие глифы нужны.
    let max_cid = *codes.iter().next_back()?;
    let (map, table_len) = cid_to_gid(doc, plan.descendant, max_cid)?;
    let mut gids: Vec<u16> = vec![0];
    for cid in codes {
        let gid = *map.get(*cid as usize)?;
        if gid != 0 {
            gids.push(gid);
        }
    }
    gids.sort_unstable();
    gids.dedup();

    let remapper = subsetter::GlyphRemapper::new_from_glyphs_sorted(&gids);
    let bytes = subsetter::subset(&data, 0, &remapper).ok()?;

    // Экономия считается в сжатом виде — тем же кодеком, каким поток шрифта
    // ляжет в файл: иначе в заметке стояли бы килобайты «до сжатия», а
    // человек сравнивал бы их с размером файла и удивлялся.
    let before = crate::ops::optimize::deflate_bytes(&data)
        .map(|packed| packed.len())
        .unwrap_or(data.len());
    let after = crate::ops::optimize::deflate_bytes(&bytes)
        .map(|packed| packed.len())
        .unwrap_or(bytes.len());
    if after >= before {
        // Выигрыша нет: оставляем как есть.
        return None;
    }
    let saved = (before - after) as u64;

    // Новая таблица «CID → GID»: глифы перенумерованы, а коды в потоке
    // прежние. Длина таблицы прежняя: сокращать её нельзя — читатель может
    // спросить `CID` и из большего, чем мы собрали.
    let len = table_len.max(max_cid as usize + 1);
    let mut mapped = vec![0u8; len * 2];
    for cid in codes {
        let old_gid = map[*cid as usize];
        let new_gid = remapper.get(old_gid).unwrap_or(0);
        let at = *cid as usize * 2;
        mapped[at..at + 2].copy_from_slice(&new_gid.to_be_bytes());
    }

    // Записываем: сначала программу, потом таблицу, потом длину.
    if let Ok(object) = doc.get_object_mut(plan.program) {
        if let Ok(stream) = object.as_stream_mut() {
            // Поток без фильтра: сожмёт его уже общий проход сжатия.
            stream.set_plain_content(bytes.clone());
            // Некоторые производители кладут `/Length1` и в словарь потока.
            stream.dict.set("Length1", Object::Integer(bytes.len() as i64));
        }
    }
    if let Ok(object) = doc.get_object_mut(plan.descriptor) {
        if let Ok(dictionary) = object.as_dict_mut() {
            dictionary.set("Length1", Object::Integer(bytes.len() as i64));
        }
    }
    let map_id = doc.add_object(Stream::new(Dictionary::new(), mapped));
    if let Ok(object) = doc.get_object_mut(plan.descendant) {
        if let Ok(dictionary) = object.as_dict_mut() {
            dictionary.set("CIDToGIDMap", Object::Reference(map_id));
        }
    }
    Some(saved)
}

/// Таблица «CID → GID» из потомка шрифта.
///
/// Возвращает саму таблицу и число записей в ней — столько же, сколько было
/// в исходной.
///
/// `None` — таблицы нет или она неразборчива: такой шрифт не трогаем.
fn cid_to_gid(doc: &Document, descendant: ObjectId, max_cid: u16) -> Option<(Vec<u16>, usize)> {
    let dictionary = doc.get_object(descendant).ok()?.as_dict().ok()?;
    let raw = dictionary.get(b"CIDToGIDMap").ok()?;
    match raw {
        // Без таблицы или с `/Identity` номер глифа равен `CID`.
        Object::Name(name) if name.as_slice() == b"Identity" => {
            Some(((0..=max_cid).collect(), max_cid as usize + 1))
        }
        Object::Reference(id) => {
            let stream = doc.get_object(*id).ok()?.as_stream().ok()?;
            let data = stream.decompressed_content().ok()?;
            let count = max_cid as usize + 1;
            if data.len() < count * 2 {
                return None;
            }
            let entries = data.len() / 2;
            let map = (0..=max_cid)
                .map(|cid| {
                    let at = cid as usize * 2;
                    u16::from_be_bytes([data[at], data[at + 1]])
                })
                .collect();
            Some((map, entries))
        }
        _ => None,
    }
}

/// Номер объекта первого потомка составного шрифта.
///
/// `/DescendantFonts` бывает массивом прямо в шрифте и ссылкой на массив —
/// второй вид встречается не реже.
fn descendant_id(doc: &Document, font: ObjectId) -> Option<ObjectId> {
    let dictionary = doc.get_object(font).ok()?.as_dict().ok()?;
    let descendants = dictionary.get(b"DescendantFonts").ok()?;
    let first = match descendants {
        Object::Array(items) => items.first()?,
        Object::Reference(array_id) => match doc.get_object(*array_id).ok()? {
            Object::Array(items) => items.first()?,
            _ => return None,
        },
        _ => return None,
    };
    match first {
        Object::Reference(id) => Some(*id),
        _ => None,
    }
}

/// Что за шрифт: подходит ли он под урезание.
fn plan_font(doc: &Document, font: ObjectId) -> Option<Plan> {
    let dictionary = doc.get_object(font).ok()?.as_dict().ok()?;
    if dictionary.get(b"Subtype").ok()?.as_name().ok()? != b"Type0" {
        return None;
    }
    // Только `Identity-H`: там код в потоке — это и есть `CID`.
    if dictionary.get(b"Encoding").ok()?.as_name().ok()? != b"Identity-H" {
        return None;
    }
    let descendant = descendant_id(doc, font)?;
    let descendant_dictionary = doc.get_object(descendant).ok()?.as_dict().ok()?;
    if descendant_dictionary.get(b"Subtype").ok()?.as_name().ok()? != b"CIDFontType2" {
        return None;
    }
    let descriptor = match descendant_dictionary.get(b"FontDescriptor").ok()? {
        Object::Reference(id) => *id,
        _ => return None,
    };
    let descriptor_dictionary = doc.get_object(descriptor).ok()?.as_dict().ok()?;
    let program = match descriptor_dictionary.get(b"FontFile2").ok()? {
        Object::Reference(id) => *id,
        _ => return None,
    };
    Some(Plan {
        descendant,
        program,
        descriptor,
    })
}

/// Шрифты, с которыми работает человек: поля формы.
fn interactive_fonts(doc: &Document) -> HashSet<ObjectId> {
    let mut fonts = HashSet::new();
    let Some(raw) = doc.trailer.get(b"AcroForm").ok() else {
        return fonts;
    };
    let acroform = match resolve(doc, raw) {
        Object::Dictionary(dictionary) => dictionary,
        _ => return fonts,
    };
    // Шрифты формы по умолчанию.
    if let Some(resources) = dict_entry(doc, acroform, b"DR") {
        collect_font_names(doc, resources, &mut fonts);
    }
    // И шрифты, объявленные прямо в полях: у каждого поля своя `/DR`.
    if let Ok(fields) = acroform.get(b"Fields") {
        if let Object::Array(items) = resolve(doc, fields) {
            let mut queue: Vec<&Object> = items.iter().collect();
            let mut guard = 0;
            while let Some(item) = queue.pop() {
                guard += 1;
                if guard > 4096 {
                    break;
                }
                let Object::Dictionary(field) = resolve(doc, item) else {
                    continue;
                };
                if let Ok(raw) = field.get(b"DR") {
                    if let Some(resources) = dict_of(doc, raw) {
                        collect_font_names(doc, resources, &mut fonts);
                    }
                }
                if let Ok(kids) = field.get(b"Kids") {
                    if let Object::Array(children) = resolve(doc, kids) {
                        queue.extend(children.iter());
                    }
                }
            }
        }
    }
    fonts
}

/// Шрифты из словаря ресурсов: имя в потоке — какой объект шрифта.
fn collect_font_names(doc: &Document, resources: &Dictionary, fonts: &mut HashSet<ObjectId>) {
    let Some(bucket) = dict_entry(doc, resources, b"Font") else {
        return;
    };
    for (_, value) in bucket.iter() {
        if let Object::Reference(id) = value {
            fonts.insert(*id);
        }
    }
}

/// Обходит документ и собирает, какие коды каким шрифтом нарисованы.
fn collect_usage(
    doc: &Document,
    usage: &mut HashMap<ObjectId, Usage>,
    unsure: &mut HashSet<ObjectId>,
) {
    let pages = crate::pdfdoc::page_ids(doc);
    for page_id in pages {
        let resources = crate::pdfdoc::effective_resources(doc, page_id);
        let fonts = font_map(doc, &resources);
        match page_content::read_raw(doc, page_id) {
            Ok(raw) => {
                scan(
                    doc,
                    &raw.bytes,
                    &resources,
                    &fonts,
                    usage,
                    unsure,
                    &mut HashSet::new(),
                );
            }
            // Поток страницы не прочитали: какие шрифты на ней работают —
            // неизвестно, трогать их нельзя.
            Err(_) => mark_unsure(&fonts, unsure),
        }
        // Внешний вид аннотации — тоже поток содержимого, и в нём может быть
        // текст.
        let Ok(page) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(annots) = page.get(b"Annots") else {
            continue;
        };
        let Object::Array(items) = resolve(doc, annots) else {
            continue;
        };
        for item in items {
            let Object::Dictionary(annotation) = resolve(doc, item) else {
                continue;
            };
            let Ok(appearance) = annotation.get(b"AP") else {
                continue;
            };
            let Object::Dictionary(appearance) = resolve(doc, appearance) else {
                continue;
            };
            for key in [b"N".as_slice(), b"D".as_slice(), b"R".as_slice()] {
                let Some(raw) = appearance.get(key).ok() else {
                    continue;
                };
                let Object::Reference(form_id) = resolve(doc, raw) else {
                    continue;
                };
                let Ok(form) = doc.get_object(*form_id).and_then(|object| object.as_stream()) else {
                    continue;
                };
                // Внешний вид бывает и картинкой: тогда это не поток
                // содержимого, а пиксели, и текста в них нет.
                if form.dict.get(b"Subtype").ok().and_then(|value| value.as_name().ok())
                    != Some(b"Form".as_slice())
                {
                    continue;
                }
                let own = dict_entry(doc, &form.dict, b"Resources").unwrap_or(&resources);
                let form_fonts = font_map(doc, own);
                match form.decompressed_content_with_limit(page_content::MAX_CONTENT_BYTES) {
                    Ok(bytes) => {
                        scan(
                            doc,
                            &bytes,
                            own,
                            &form_fonts,
                            usage,
                            unsure,
                            &mut HashSet::new(),
                        );
                    }
                    Err(_) => mark_unsure(&form_fonts, unsure),
                }
            }
        }
    }
}

/// Шрифты ресурсов: имя в потоке — какой объект шрифта.
fn font_map(doc: &Document, resources: &Dictionary) -> HashMap<Vec<u8>, ObjectId> {
    let mut map = HashMap::new();
    let Some(fonts) = dict_entry(doc, resources, b"Font") else {
        return map;
    };
    for (name, value) in fonts.iter() {
        if let Object::Reference(id) = value {
            map.insert(name.clone(), *id);
        }
    }
    map
}

/// Помечает шрифты, про которых ничего не известно.
fn mark_unsure(fonts: &HashMap<Vec<u8>, ObjectId>, unsure: &mut HashSet<ObjectId>) {
    for id in fonts.values() {
        unsure.insert(*id);
    }
}

/// Разбирает поток содержимого и записывает коды по шрифтам.
fn scan(
    doc: &Document,
    bytes: &[u8],
    resources: &Dictionary,
    fonts: &HashMap<Vec<u8>, ObjectId>,
    usage: &mut HashMap<ObjectId, Usage>,
    unsure: &mut HashSet<ObjectId>,
    visited: &mut HashSet<ObjectId>,
) {
    let ops = match tokens::parse_ops(bytes) {
        Ok(ops) => ops,
        Err(_) => {
            // Поток не разобрался: какие шрифты в нём работают — неизвестно.
            mark_unsure(fonts, unsure);
            return;
        }
    };
    // Узоры — тоже потоки содержимого, и в них бывает текст.
    scan_patterns(doc, resources, usage, unsure, visited);
    // Шрифт Type3 рисует глифы сам, и в его `CharProcs` могут быть другие
    // шрифты: их глифы тоже надо собрать.
    scan_type3(doc, resources, usage, unsure, visited);
    let xobjects = dict_entry(doc, resources, b"XObject");
    let mut current: Option<ObjectId> = None;
    for op in ops {
        match op.operator.as_str() {
            "Tf" => {
                let named = match op.operands.first() {
                    Some(Operand::Name(name)) => Some(name.clone()),
                    _ => None,
                };
                current = named.as_ref().and_then(|name| fonts.get(name).copied());
                if current.is_none() {
                    // Шрифт назван, но в ресурсах его нет: значит, мы не знаем,
                    // какой именно это шрифт, — трогать ничего нельзя.
                    mark_unsure(fonts, unsure);
                }
            }
            "Tj" => {
                if let (Some(font), Some(Operand::String(text))) = (current, op.operands.first()) {
                    record(doc, font, text, usage);
                }
            }
            "TJ" => {
                if let Some(font) = current {
                    for operand in &op.operands {
                        match operand {
                            Operand::String(text) => record(doc, font, text, usage),
                            // Обычная запись текста — массив: строки вперемешку с
                            // числами-разрядками. Сами строки лежат внутри.
                            Operand::Array(items) => {
                                for item in items {
                                    if let Operand::String(text) = item {
                                        record(doc, font, text, usage);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "'" | "\"" => {
                if let (Some(font), Some(Operand::String(text))) = (current, op.operands.last()) {
                    record(doc, font, text, usage);
                }
            }
            // Форма: у неё свои ресурсы и свой поток содержимого.
            "Do" => {
                let Some(Operand::Name(name)) = op.operands.first() else {
                    continue;
                };
                let Some(form_id) = xobjects
                    .and_then(|bucket| bucket.get(name).ok())
                    .and_then(|value| value.as_reference().ok())
                else {
                    continue;
                };
                if !visited.insert(form_id) {
                    continue;
                }
                let Ok(form) = doc.get_object(form_id).and_then(|object| object.as_stream()) else {
                    continue;
                };
                // Рисовать можно и картинку: её «поток содержимого» — это
                // пиксели, а текста в них нет. Поток содержимого есть только
                // у формы.
                if form.dict.get(b"Subtype").ok().and_then(|value| value.as_name().ok())
                    != Some(b"Form".as_slice())
                {
                    continue;
                }
                // Форма без своих ресурсов берёт ресурсы того, кто её рисует.
                let own = dict_entry(doc, &form.dict, b"Resources").unwrap_or(resources);
                let form_fonts = font_map(doc, own);
                match form.decompressed_content_with_limit(page_content::MAX_CONTENT_BYTES) {
                    Ok(content) => scan(
                        doc,
                        &content,
                        own,
                        &form_fonts,
                        usage,
                        unsure,
                        visited,
                    ),
                    Err(_) => mark_unsure(&form_fonts, unsure),
                }
            }
            _ => {}
        }
    }
}

/// Обходит узоры ресурсов: в заливке узора тоже бывает текст.
fn scan_patterns(
    doc: &Document,
    resources: &Dictionary,
    usage: &mut HashMap<ObjectId, Usage>,
    unsure: &mut HashSet<ObjectId>,
    visited: &mut HashSet<ObjectId>,
) {
    let Some(bucket) = dict_entry(doc, resources, b"Pattern") else {
        return;
    };
    for (_, value) in bucket.iter() {
        let Some(id) = value.as_reference().ok() else {
            continue;
        };
        if !visited.insert(id) {
            continue;
        }
        let Ok(pattern) = doc.get_object(id).and_then(|object| object.as_stream()) else {
            continue;
        };
        // Узор-заливка (`PatternType 1`) — это форма со своим потоком.
        if pattern.dict.get(b"PatternType").ok().and_then(|o| o.as_i64().ok()) != Some(1) {
            continue;
        }
        let own = dict_entry(doc, &pattern.dict, b"Resources").unwrap_or(resources);
        let pattern_fonts = font_map(doc, own);
        match pattern.decompressed_content_with_limit(page_content::MAX_CONTENT_BYTES) {
            Ok(content) => scan(
                doc,
                &content,
                own,
                &pattern_fonts,
                usage,
                unsure,
                visited,
            ),
            Err(_) => mark_unsure(&pattern_fonts, unsure),
        }
    }
}

/// Обходит шрифты Type3: их глифы рисуются сами, и в `CharProcs` могут быть
/// другие шрифты.
///
/// Шрифт Type3 — это карточка с командами рисования, а не набор глифов. В
/// этих командах может быть текст другим шрифтом, и тот шрифт мы иначе не
/// увидим: а не увидев — вырежем из него глифы, и текст пропадёт.
fn scan_type3(
    doc: &Document,
    resources: &Dictionary,
    usage: &mut HashMap<ObjectId, Usage>,
    unsure: &mut HashSet<ObjectId>,
    visited: &mut HashSet<ObjectId>,
) {
    let Some(bucket) = dict_entry(doc, resources, b"Font") else {
        return;
    };
    for (_, value) in bucket.iter() {
        let Ok(id) = value.as_reference() else {
            continue;
        };
        let Ok(font) = doc.get_object(id).and_then(|object| object.as_dict()) else {
            continue;
        };
        if font.get(b"Subtype").ok().and_then(|v| v.as_name().ok()) != Some(b"Type3".as_slice()) {
            continue;
        }
        let own = dict_entry(doc, font, b"Resources").unwrap_or(resources);
        let own_fonts = font_map(doc, own);
        let Some(procs) = font.get(b"CharProcs").ok().and_then(|v| v.as_dict().ok()) else {
            continue;
        };
        for (_, glyph) in procs.iter() {
            let Ok(glyph_id) = glyph.as_reference() else {
                continue;
            };
            if !visited.insert(glyph_id) {
                continue;
            }
            let Ok(stream) = doc.get_object(glyph_id).and_then(|object| object.as_stream()) else {
                continue;
            };
            match stream.decompressed_content_with_limit(page_content::MAX_CONTENT_BYTES) {
                Ok(content) => scan(
                    doc,
                    &content,
                    own,
                    &own_fonts,
                    usage,
                    unsure,
                    visited,
                ),
                Err(_) => mark_unsure(&own_fonts, unsure),
            }
        }
    }
}

/// Записывает коды символов, нарисованные шрифтом.
fn record(doc: &Document, font: ObjectId, bytes: &[u8], usage: &mut HashMap<ObjectId, Usage>) {
    // Запись заводится всегда, даже когда коды разобрать не удалось: шрифт
    // в документе есть, и его надо посчитать пропущенным, а не потерять.
    let entry = usage.entry(font).or_default();
    match code_width(doc, font) {
        // Простой шрифт: код — один байт.
        Some(1) => {
            for byte in bytes {
                entry.codes.insert(*byte as u16);
            }
        }
        // Составной шрифт с `Identity-H`: код — два байта, и это `CID`.
        Some(2) => {
            for pair in bytes.chunks(2) {
                if pair.len() == 2 {
                    entry.codes.insert(u16::from_be_bytes([pair[0], pair[1]]));
                }
            }
        }
        // Кодировка нестандартная: какие коды означают какие глифы, неизвестно.
        _ => {}
    }
}

/// Ширина кода символа у шрифта: один байт или два.
///
/// `None` — код определить не удалось: такой шрифт мы не урезаем.
fn code_width(doc: &Document, font: ObjectId) -> Option<usize> {
    let dictionary = doc.get_object(font).ok()?.as_dict().ok()?;
    match dictionary.get(b"Subtype").ok()?.as_name().ok()? {
        b"Type0" => {
            if dictionary.get(b"Encoding").ok()?.as_name().ok()? == b"Identity-H" {
                Some(2)
            } else {
                None
            }
        }
        b"TrueType" | b"Type1" | b"MMType1" => Some(1),
        // Type3 рисует глифы сам, и код у него — свой.
        _ => None,
    }
}

/// Разворачивает ссылку.
fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(&Object::Null),
        other => other,
    }
}

/// Словарь по ссылке или на месте.
fn dict_of<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    match resolve(doc, object) {
        Object::Dictionary(found) => Some(found),
        _ => None,
    }
}

/// Словарь по ссылке или на месте.
fn dict_entry<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    dict_of(doc, dict.get(key).ok()?)
}


#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    /// Arial из системной папки: подмножество на нём и проверяем.
    ///
    /// Настоящий шрифт нужен именно потому, что подмножество обязано оставить
    /// читаемый `glyf`: на выдуманном файле проверять нечего.
    fn arial() -> Option<Vec<u8>> {
        std::fs::read(r"C:\Windows\Fonts\arial.ttf").ok()
    }

    /// Собранный документ: что в нём важно для проверки.
    struct Built {
        doc: Document,
        /// Объект шрифта `Type0`.
        font: ObjectId,
        /// Поток с программой шрифта.
        program: ObjectId,
        /// Страница.
        page: ObjectId,
    }

    /// Документ с одним составным шрифтом и страницей, где этим шрифтом
    /// нарисован текст.
    ///
    /// `codes` — коды символов в потоке страницы; `glyphs` — таблица
    /// «CID → GID» (на каждый `CID` — свой глиф).
    fn document(codes: &[u16], glyphs: &[u16], encoding: &[u8]) -> Built {
        document_named(codes, glyphs, encoding, "F1")
    }

    /// То же, но шрифт в потоке называется иначе — так проверяется поведение
    /// при имени, которого в ресурсах нет.
    fn document_named(codes: &[u16], glyphs: &[u16], encoding: &[u8], name: &str) -> Built {
        let mut doc = Document::with_version("1.7");
        let program_id = match arial() {
            Some(font) => doc.add_object(Stream::new(dictionary! {}, font)),
            // Шрифта нет — тест всё равно разбирает логику, только не урезает.
            None => doc.add_object(Stream::new(dictionary! {}, vec![0u8; 4])),
        };

        // Таблица «CID → GID»: длиннее, чем нужно, — в этом суть проверки.
        let mut map = vec![0u8; 64 * 2];
        for (cid, gid) in glyphs.iter().enumerate() {
            let at = cid * 2;
            map[at..at + 2].copy_from_slice(&gid.to_be_bytes());
        }
        let map_id = doc.add_object(Stream::new(dictionary! {}, map));

        let descriptor = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "AAAAAA+Arial",
            "Flags" => 32,
            "FontBBox" => vec![
                Object::Integer(-100),
                Object::Integer(-200),
                Object::Integer(1000),
                Object::Integer(900),
            ],
            "ItalicAngle" => 0,
            "Ascent" => 900,
            "Descent" => -200,
            "CapHeight" => 700,
            "StemV" => 80,
            "FontFile2" => Object::Reference(program_id),
        });
        let descendant = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => "AAAAAA+Arial",
            "CIDSystemInfo" => dictionary! {
                "Registry" => "Adobe",
                "Ordering" => "Identity",
                "Supplement" => 0,
            },
            "FontDescriptor" => Object::Reference(descriptor),
            "DW" => 1000,
            "W" => vec![
                Object::Integer(0),
                Object::Integer(63),
                Object::Array(vec![Object::Integer(500)]),
            ],
            "CIDToGIDMap" => Object::Reference(map_id),
        });
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "AAAAAA+Arial",
            "Encoding" => Object::Name(encoding.to_vec()),
            "DescendantFonts" => vec![Object::Reference(descendant)],
        });

        let mut content: Vec<u8> = Vec::new();
        content.extend_from_slice(format!("/{name} 12 Tf\n").as_bytes());
        for code in codes {
            // Строка — в синтаксисе PDF: двухбайтовый код иначе не разобрать.
            content.extend_from_slice(&tokens::write_string(&code.to_be_bytes()));
            content.extend_from_slice(b" Tj\n");
        }
        let content_id = doc.add_object(Stream::new(dictionary! {}, content));

        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! {
                "F1" => Object::Reference(font),
            },
        });
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ],
            "Resources" => Object::Reference(resources_id),
            "Contents" => Object::Reference(content_id),
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page)],
            "Count" => 1,
        });
        if let Ok(Object::Dictionary(page_dict)) = doc.get_object_mut(page) {
            page_dict.set("Parent", Object::Reference(pages));
        }
        // Корень документа — каталог: без него дерево страниц не ищется.
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages),
        });
        doc.trailer.set("Root", Object::Reference(catalog));
        Built {
            doc,
            font,
            program: program_id,
            page,
        }
    }

    /// Глифы, оставшиеся в шрифте после урезания.
    fn subset_glyphs(doc: &Document) -> Vec<u16> {
        let mut glyphs = Vec::new();
        for object in doc.objects.values() {
            let Ok(dict) = object.as_dict() else { continue };
            if dict.get(b"Subtype").and_then(|s| s.as_name()).ok() != Some(b"CIDFontType2".as_slice())
            {
                continue;
            }
            let Ok(Object::Reference(map_id)) = dict.get(b"CIDToGIDMap") else {
                continue;
            };
            let Ok(stream) = doc.get_object(*map_id).and_then(|o| o.as_stream()) else {
                continue;
            };
            let data = stream.decompressed_content().unwrap_or_else(|_| stream.content.clone());
            for pair in data.chunks(2) {
                if pair.len() == 2 {
                    let gid = u16::from_be_bytes([pair[0], pair[1]]);
                    if gid != 0 {
                        glyphs.push(gid);
                    }
                }
            }
        }
        glyphs.sort_unstable();
        glyphs.dedup();
        glyphs
    }

    /// Поток содержимого страницы.
    fn content_id(doc: &Document, page: ObjectId) -> Option<ObjectId> {
        doc.get_dictionary(page)
            .ok()
            .and_then(|page| page.get(b"Contents").ok())
            .and_then(|value| value.as_reference().ok())
    }

    /// Заменяет поток содержимого страницы.
    fn set_page_content(doc: &mut Document, page: ObjectId, content: &[u8]) {
        let Some(content_id) = content_id(doc, page) else {
            return;
        };
        if let Ok(Object::Stream(stream)) = doc.get_object_mut(content_id) {
            stream.set_content(content.to_vec());
        }
    }

    /// Рисует на странице XObject и объявляет его в ресурсах.
    fn draw_xobject(doc: &mut Document, page: ObjectId, name: &str, image: ObjectId) {
        let resources_id = doc
            .get_dictionary(page)
            .ok()
            .and_then(|page| page.get(b"Resources").ok())
            .and_then(|value| value.as_reference().ok());
        if let Some(resources_id) = resources_id {
            if let Ok(Object::Dictionary(resources)) = doc.get_object_mut(resources_id) {
                let mut bucket = match resources.get(b"XObject").ok() {
                    Some(Object::Dictionary(existing)) => existing.clone(),
                    _ => Dictionary::new(),
                };
                bucket.set(name, Object::Reference(image));
                resources.set(b"XObject", Object::Dictionary(bucket));
            }
        }
        let Some(content_id) = content_id(doc, page) else {
            return;
        };
        if let Ok(Object::Stream(stream)) = doc.get_object_mut(content_id) {
            let mut content = stream.content.clone();
            content.extend_from_slice(format!("/{name} Do\n").as_bytes());
            stream.set_content(content);
        }
    }

    #[test]
    fn собираются_коды_из_потока_страницы() {
        let built = document(&[3, 5, 9], &[0, 1, 2, 3], b"Identity-H");
        let mut usage = HashMap::new();
        let mut unsure = HashSet::new();
        collect_usage(&built.doc, &mut usage, &mut unsure);
        assert!(unsure.is_empty(), "шрифт не должен считаться неизвестным");
        assert_eq!(usage.len(), 1, "шрифт на странице один");
        let codes: Vec<u16> = usage.values().next().unwrap().codes.iter().copied().collect();
        assert_eq!(codes, vec![3, 5, 9], "собраны не те коды");
    }

    /// Текст в PDF пишут массивом: строки вперемешку с разрядками. Раньше
    /// такой текст молчал, а документ оставался целиком.
    #[test]
    fn собираются_коды_из_массива_текста() {
        let mut built = document(&[], &[0, 1, 2, 3], b"Identity-H");
        set_page_content(
            &mut built.doc,
            built.page,
            b"/F1 12 Tf\n[<0003> 62 <0005> 18 <0009>] TJ\n",
        );
        let mut usage = HashMap::new();
        let mut unsure = HashSet::new();
        collect_usage(&built.doc, &mut usage, &mut unsure);
        assert!(unsure.is_empty(), "шрифт не должен считаться неизвестным");
        let codes: Vec<u16> = usage.values().next().unwrap().codes.iter().copied().collect();
        assert_eq!(codes, vec![3, 5, 9], "собраны не те коды");
    }

    /// Массив потомков шрифта бывает за ссылкой — такой шрифт тоже урезаем.
    #[test]
    fn потомок_за_ссылкой_на_массив_урезается() {
        let Some(_) = arial() else {
            return;
        };
        let mut built = document(&[3, 5], &[0, 1, 2, 3, 4, 5], b"Identity-H");
        // Массив потомков — отдельным объектом.
        let descendant = built
            .doc
            .get_dictionary(built.font)
            .ok()
            .and_then(|font| font.get(b"DescendantFonts").ok())
            .and_then(|value| value.as_array().ok())
            .and_then(|items| items.first())
            .and_then(|item| item.as_reference().ok());
        let Some(descendant) = descendant else {
            panic!("потомок не найден");
        };
        let array_id = built
            .doc
            .add_object(vec![Object::Reference(descendant)]);
        if let Ok(Object::Dictionary(font)) = built.doc.get_object_mut(built.font) {
            font.set("DescendantFonts", Object::Reference(array_id));
        }
        let stats = subset_fonts(&mut built.doc);
        assert_eq!(stats.fonts, 1, "шрифт должен быть урезан: {stats:?}");
    }

    /// Картинку, нарисованную на странице, нельзя читать как поток
    /// содержимого: там пиксели, а не операторы. Раньше такая картинка
    /// ломала разбор всей страницы, и шрифты не урезались.
    #[test]
    fn картинка_на_странице_не_ломает_разбор() {
        let mut built = document(&[3, 5], &[0, 1, 2, 3], b"Identity-H");
        // «Пиксели»: скобка и знак «меньше» разорвали бы поток содержимого.
        let image = built.doc.add_object(Stream::new(
            dictionary! {
                "Subtype" => "Image",
                "Width" => 2,
                "Height" => 2,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8,
            },
            vec![0x5B, 0x00, 0x3C, 0x00],
        ));
        draw_xobject(&mut built.doc, built.page, "Im1", image);
        let mut usage = HashMap::new();
        let mut unsure = HashSet::new();
        collect_usage(&built.doc, &mut usage, &mut unsure);
        assert!(unsure.is_empty(), "картинка не должна ломать разбор");
        let codes: Vec<u16> = usage.values().next().unwrap().codes.iter().copied().collect();
        assert_eq!(codes, vec![3, 5], "собраны не те коды");
    }

    #[test]
    fn шрифт_урезается_до_нужных_глифов() {
        let Some(_) = arial() else {
            // Без Arial тест нечего проверять.
            return;
        };
        let mut built = document(&[3, 5], &[0, 1, 2, 3, 4, 5], b"Identity-H");
        let before = built
            .doc
            .get_object(built.program)
            .ok()
            .and_then(|object| object.as_stream().ok())
            .map(|stream| stream.content.len())
            .unwrap_or(0);
        let stats = subset_fonts(&mut built.doc);
        assert_eq!(stats.fonts, 1, "шрифт должен быть урезан: {stats:?}");
        assert!(stats.saved > 0, "программа шрифта должна похулеть");
        let after = built
            .doc
            .get_object(built.program)
            .ok()
            .and_then(|object| object.as_stream().ok())
            .map(|stream| stream.content.len())
            .unwrap_or(0);
        assert!(after < before, "шрифт не похудел: {before} → {after}");
        // В шрифте остались только глифы наших кодов.
        let glyphs = subset_glyphs(&built.doc);
        assert_eq!(glyphs.len(), 2, "осталось лишних глифов: {glyphs:?}");
        // Длина новой программы записана в описание шрифта.
        let descriptor = built
            .doc
            .objects
            .values()
            .filter_map(|object| object.as_dict().ok())
            .find(|dict| dict.get(b"Type").and_then(|v| v.as_name()).ok() == Some(b"FontDescriptor".as_slice()))
            .expect("описание шрифта");
        let length1 = descriptor
            .get(b"Length1")
            .ok()
            .and_then(|value| value.as_i64().ok())
            .expect("длина программы");
        assert_eq!(length1 as usize, after, "длина программы записана неверно");
    }

    #[test]
    fn нестандартная_кодировка_не_трогается() {
        let Some(_) = arial() else { return };
        let mut built = document(&[3, 5], &[0, 1, 2], b"Custom-H");
        let stats = subset_fonts(&mut built.doc);
        assert_eq!(stats.fonts, 0, "шрифт с нестандартной кодировкой не трогаем");
        assert_eq!(stats.skipped, 1, "шрифт должен быть пропущен");
    }

    #[test]
    fn шрифт_формы_не_трогается() {
        let Some(_) = arial() else { return };
        let mut built = document(&[3, 5], &[0, 1, 2], b"Identity-H");
        // Записываем шрифт в ресурсы формы: человек вводит в поле любые
        // символы, и лишние глифы ему понадобятся.
        let dr = built.doc.add_object(dictionary! {
            "Font" => dictionary! {
                "F1" => Object::Reference(built.font),
            },
        });
        let acroform = built.doc.add_object(dictionary! {
            "DR" => Object::Reference(dr),
            "Fields" => vec![],
        });
        built.doc.trailer.set("AcroForm", Object::Reference(acroform));
        let stats = subset_fonts(&mut built.doc);
        assert_eq!(stats.fonts, 0, "шрифт поля формы не трогаем");
    }

    #[test]
    fn общая_программа_шрифтов_не_трогается() {
        let Some(_) = arial() else { return };
        let mut built = document(&[3, 5], &[0, 1, 2], b"Identity-H");
        // Второй шрифт делит программу с первым: урезать её нельзя, второй
        // шрифт остался бы со старыми номерами глифов.
        let descriptor = built.doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "BBBBBB+Arial",
            "Flags" => 32,
            "FontFile2" => Object::Reference(built.program),
        });
        let descendant = built.doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => "BBBBBB+Arial",
            "CIDSystemInfo" => dictionary! {
                "Registry" => "Adobe",
                "Ordering" => "Identity",
                "Supplement" => 0,
            },
            "FontDescriptor" => Object::Reference(descriptor),
            "DW" => 1000,
            "CIDToGIDMap" => Object::Name(b"Identity".to_vec()),
        });
        let font2 = built.doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "BBBBBB+Arial",
            "Encoding" => Object::Name(b"Identity-H".to_vec()),
            "DescendantFonts" => vec![Object::Reference(descendant)],
        });
        // Второй шрифт рисуется на той же странице.
        let resources_id = built
            .doc
            .get_dictionary(built.page)
            .ok()
            .and_then(|page| page.get(b"Resources").ok())
            .and_then(|value| value.as_reference().ok())
            .expect("ресурсы страницы");
        if let Ok(Object::Dictionary(dict)) = built.doc.get_object_mut(resources_id) {
            if let Ok(Object::Dictionary(fonts)) = dict.get(b"Font").map(|v| v.clone()) {
                let mut fonts = fonts;
                fonts.set("F2", Object::Reference(font2));
                dict.set("Font", Object::Dictionary(fonts));
            }
        }
        // И второй шрифт рисуется на странице — иначе про него и не знать.
        let content_id = built
            .doc
            .get_dictionary(built.page)
            .ok()
            .and_then(|page| page.get(b"Contents").ok())
            .and_then(|value| value.as_reference().ok())
            .expect("поток страницы");
        if let Ok(Object::Stream(stream)) = built.doc.get_object_mut(content_id) {
            let mut content = stream.content.clone();
            content.extend_from_slice(b"/F2 12 Tf\n");
            content.extend_from_slice(&tokens::write_string(&7u16.to_be_bytes()));
            content.extend_from_slice(b" Tj\n");
            stream.set_content(content);
        }
        let stats = subset_fonts(&mut built.doc);
        assert_eq!(stats.fonts, 0, "общую программу урезать нельзя");
    }

    #[test]
    fn неизвестный_шрифт_в_потоке_останавливает_урезание() {
        let Some(_) = arial() else { return };
        // В потоке назван шрифт, которого в ресурсах нет: какой это шрифт —
        // неизвестно, трогать ничего нельзя.
        let mut built = document_named(&[3, 5], &[0, 1, 2], b"Identity-H", "F9");
        let stats = subset_fonts(&mut built.doc);
        assert_eq!(stats.fonts, 0, "шрифт с неизвестным использованием не трогаем");
    }
}
