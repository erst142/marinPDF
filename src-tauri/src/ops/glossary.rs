//! Глоссарий: сокращения и их расшифровки, найденные в самом документе.
//!
//! ## Зачем
//!
//! В медицинских статьях десятки сокращений: HFrEF, eGFR, SGLT2i, PCI.
//! Расшифровка даётся один раз — на третьей странице, — а пользуются ею до
//! шестидесятой. Без подсказки читатель листает назад и ищет.
//!
//! ## Как ищется
//!
//! Расшифровка живёт в тексте в трёх видах:
//!
//! * **«HFrEF (heart failure with reduced ejection fraction)»** — прямо в
//!   предложении, при первом употреблении;
//! * **«heart failure with reduced ejection fraction (HFrEF)»** — наоборот;
//! * **«HFrEF — heart failure with reduced ejection fraction»** — строкой
//!   списка сокращений в конце статьи.
//!
//! Сокращением считается слово, где идут подряд хотя бы две заглавные
//! буквы: `CKD`, `eGFR`, `SGLT2i`. Обычные слова, начинающиеся с заглавной,
//! так не выглядят.
//!
//! Модуль ничего не знает про Tauri: на входе — текстовый слой страницы,
//! на выходе — список сокращений и их расшифровок.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use regex::Regex;
use serde::Serialize;

use crate::error::AppResult;

/// Служебные слова: в инициалах они не участвуют.
///
/// «heart failure **with** reduced ejection fraction» → HFrEF, а не HFwREF.
fn is_stop_word(word: &str) -> bool {
    matches!(
        word.to_lowercase().as_str(),
        "of"
            | "the"
            | "and"
            | "with"
            | "for"
            | "a"
            | "an"
            | "in"
            | "on"
            | "from"
            | "by"
            | "to"
            | "at"
            | "as"
            | "is"
            | "are"
            | "was"
            | "were"
            | "or"
            | "от"
            | "и"
            | "в"
            | "на"
            | "с"
            | "по"
            | "для"
            | "не"
            | "что"
            | "как"
            | "из"
            | "у"
            | "к"
    )
}

/// Инициалы значимых слов фразы: «chronic kidney disease» → «ckd».
///
/// Служебные слова пропускаются. Кириллица учитывается: у русской
/// расшифровки «злокачественное новообразование» инициалы «зно» — это
/// сокращение ЗНО.
fn initials_of(phrase: &str) -> String {
    let mut out = String::new();
    for word in phrase.split_whitespace() {
        let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
        if trimmed.is_empty() || is_stop_word(trimmed) {
            continue;
        }
        let Some(first) = trimmed.chars().next() else {
            continue;
        };
        if !first.is_alphabetic() {
            continue;
        }
        out.extend(first.to_lowercase());
    }
    out
}

/// Совпадают ли буквы сокращения с инициалами фразы.
///
/// Нужно, чтобы буквы сокращения шли по инициалам в том же порядке
/// (`CKD` ↔ «chronic kidney disease»). Порядок иногда сбит, но тогда
/// набор букв должен совпасть целиком: у «MSI» расшифровка
/// «microsatellite instability» даёт инициалы «mi» — буква «s» в них
/// потерялась, и это уже не расшифровка.
fn letters_match(letters: &[char], initials: &[char]) -> bool {
    if letters.len() < 2 || initials.is_empty() {
        return false;
    }
    let mut cursor = 0usize;
    let mut ordered = 0usize;
    for wanted in letters {
        while cursor < initials.len() && initials[cursor] != *wanted {
            cursor += 1;
        }
        if cursor == initials.len() {
            break;
        }
        ordered += 1;
        cursor += 1;
    }
    if ordered == letters.len() {
        return true;
    }
    // Порядок сбит, но буквы те же — принимаем.
    let common = letters
        .iter()
        .filter(|wanted| initials.contains(wanted))
        .count();
    common == letters.len()
}

/// Найти расшифровку сокращения в строке.
///
/// Расшифровка — это *суффикс* строки, инициалы которого дают сокращение:
/// у «KGCA — the Korean Gastric Cancer Association» расшифровкой будет
/// «Korean Gastric Cancer Association» — без предлога.
///
/// Так проверка отсекает мусор из списка литературы: у «MAGIC — Council
/// Adjuvant Gastric Infusional Chemotherapy» инициалы не дают «MAGIC» —
/// это обрывок названия исследования, а не расшифровка.
///
/// Возвращает найденный суффикс или `None`.
fn match_expansion(abbr: &str, phrase: &str) -> Option<String> {
    let letters: Vec<char> = abbr
        .chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(|c| c.to_lowercase())
        .collect();
    if letters.len() < 2 {
        return None;
    }
    // Цифры в сокращении должны быть и в расшифровке: у «PD-1» единица
    // есть в тексте, а у «KLASS-01» нет ни одного.
    let digits: String = abbr.chars().filter(|c| c.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let phrase_digits: String = phrase.chars().filter(|c| c.is_ascii_digit()).collect();
        if !phrase_digits.contains(&digits) {
            return None;
        }
    }

    // Расшифровка — суффикс строки, инициалы которого дают сокращение.
    // Берём кратчайший подходящий суффикс: длинный захватил бы слова,
    // стоящие перед расшифровкой («patients with metastatic gastric
    // cancer» вместо «metastatic gastric cancer»).
    let words: Vec<&str> = phrase.split_whitespace().collect();
    let mut loose: Option<usize> = None;
    for start in (0..words.len()).rev() {
        let suffix = words[start..].join(" ");
        let initials: Vec<char> = initials_of(&suffix).chars().collect();
        if initials.is_empty() {
            continue;
        }
        // Точное совпадение инициалов — истина; иначе запоминаем
        // приблизительное и ищем дальше.
        let mut cursor = 0usize;
        let mut ordered = 0usize;
        for wanted in &letters {
            while cursor < initials.len() && initials[cursor] != *wanted {
                cursor += 1;
            }
            if cursor == initials.len() {
                break;
            }
            ordered += 1;
            cursor += 1;
        }
        if ordered == letters.len() {
            return Some(clean_expansion(&words[start..]));
        }
        if loose.is_none() && letters_match(&letters, &initials) {
            loose = Some(start);
        }
    }
    loose.map(|start| clean_expansion(&words[start..]))
}

/// Почистить найденный суффикс: убрать ведущие служебные слова и лишние
/// знаки по краям.
fn clean_expansion(words: &[&str]) -> String {
    let mut begin = 0usize;
    while begin < words.len() {
        let word = words[begin].trim_matches(|c: char| !c.is_alphanumeric());
        if !is_stop_word(word) {
            break;
        }
        begin += 1;
    }
    let text = words[begin..].join(" ");
    text.trim()
        .trim_matches(['(', ')', ',', ';', ':', '—', '–', '.'])
        .to_string()
}

/// Сокращение и его расшифровка.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GlossaryEntry {
    /// Сокращение: «HFrEF».
    pub abbr: String,
    /// Расшифровка: «heart failure with reduced ejection fraction».
    pub definition: String,
    /// Страница, на которой расшифровка найдена.
    pub page: u32,
}

/// Сокращение на странице — с рамкой, как и другие элементы слоя.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AbbrevBox {
    /// Сокращение, как оно напечатано: «eGFR».
    pub abbr: String,
    /// Расшифровка.
    pub definition: String,
    /// Страница, на которой стоит сокращение.
    pub page: u32,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Кэш глоссариев по документам.
fn glossary_cache() -> &'static Mutex<HashMap<String, Arc<Vec<GlossaryEntry>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<GlossaryEntry>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ключ кэша: путь, пароль и отпечаток файла.
fn cache_key(path: &Path, password: Option<&str>) -> String {
    let stamp = path
        .metadata()
        .ok()
        .map(|meta| {
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{}:{}", meta.len(), modified)
        })
        .unwrap_or_else(|| "0:0".to_string());
    format!(
        "{}|{}|{}",
        path.to_string_lossy(),
        password.unwrap_or_default(),
        stamp
    )
}

/// Сокращение ли это?
///
/// Правило: в слове идут подряд хотя бы две заглавные буквы, длина — от
/// двух до двенадцати знаков. Так отсеиваются обычные слова с заглавной
/// буквы, но остаются `CKD`, `eGFR`, `SGLT2i`.
fn is_abbreviation(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() < 2 || chars.len() > 12 {
        return false;
    }
    if !chars.iter().any(|c| c.is_alphabetic()) {
        return false;
    }
    // Подряд идущие заглавные.
    let mut run = 0;
    let mut best = 0;
    for ch in &chars {
        if ch.is_uppercase() {
            run += 1;
            best = best.max(run);
        } else {
            run = 0;
        }
    }
    best >= 2
}

/// Похоже ли это на расшифровку?
///
/// Расшифровка — слова, а не числа и не «н = 12».
fn looks_like_definition(text: &str) -> bool {
    let trimmed = text.trim();
    let length = trimmed.chars().count();
    if length < 3 || length > 150 {
        return false;
    }
    if !trimmed.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    // Расшифровка не начинается с числа: «mFOLFOX6 — 12 курсов» — это не
    // расшифровка, а дозировка.
    if trimmed.chars().next().is_some_and(|c| c.is_numeric()) {
        return false;
    }
    // Скобки и точки внутри — обычное дело, а вот одни цифры с пробелами —
    // это размер выборки, а не расшифровка.
    !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_whitespace() || "=±<>".contains(c))
}

/// Расшифровка из скобок: она должна быть длиннее, чем одно слово.
///
/// «FISH (CISH, ISH) in situ» — перечисление сокращений, а не расшифровка:
/// в скобках стоят другие сокращения, а «in situ» идёт после.
fn looks_like_expansion(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.chars().count() < 8 || !looks_like_definition(trimmed) {
        return false;
    }
    // Перечисление сокращений расшифровкой не считается: «(CISH, ISH)».
    let words: Vec<&str> = trimmed
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    !words.is_empty() && !words.iter().all(|word| is_abbreviation(word))
}

/// Строки страницы, готовые к разбору: перенесённые строки склеены.
///
/// В списке сокращений расшифровка часто переносится на следующую строку:
/// «CTCAE — общие терминологические критерии нежелательных явлений (common»
/// и следом «terminology criteria for adverse events)». Без склейки
/// расшифровка обрывается на полуслове.
///
/// Склеиваются только строки списка сокращений: строка, начинающаяся с
/// сокращения и тире, и строка, у которой скобки не закрыты.
fn merged_lines(layer: &crate::ops::info::PageTextLayer) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = Vec::new();
    let mut index = 0usize;
    while index < layer.lines.len() {
        let mut text = layer.lines[index].text.trim().to_string();
        let top = layer.lines[index].top;
        // Строка списка: сокращение, тире, текст.
        let is_list_row = dash_pattern()
            .captures(&text)
            .map(|_| true)
            .unwrap_or(false);
        loop {
            let Some(next) = layer.lines.get(index + 1) else {
                break;
            };
            let next_text = next.text.trim();
            if next_text.is_empty() {
                break;
            }
            let unbalanced = text.matches('(').count() > text.matches(')').count();
            // Следующая строка с тире — это новая строка списка, а не
            // продолжение: «en bloc — удаление элементов опухоли» после
            // «EMR — эндоскопическая резекция слизистой желудка».
            let own_row = next_text.contains('—') || next_text.contains('–');
            let continues = next_text
                .chars()
                .next()
                .map(|first| first.is_lowercase() || first == '(')
                .unwrap_or(false);
            if own_row || !(unbalanced || (is_list_row && continues)) {
                break;
            }
            text.push(' ');
            text.push_str(next_text);
            index += 1;
        }
        out.push((text, top));
        index += 1;
    }
    out
}

/// Расшифровки со страницы.
///
/// Три вида, о которых написано в заголовке модуля. Ищем по тексту строки:
/// слова в слое разбиты по пробелам, и скобки в расшифровке отделились бы
/// друг от друга.
fn definitions_in_layer(layer: &crate::ops::info::PageTextLayer) -> Vec<GlossaryEntry> {
    let mut found: Vec<Found> = Vec::new();
    for (text, top) in merged_lines(layer) {
        found.extend(definitions_of_line(&text, top));
    }

    // Строка списка сокращений — это **серия** строк подряд: «TNM — …»,
    // «AJCC — …», «CIS — …». Одиночная строка с тире — обычный текст
    // («PD — L1 CPS≥10 …»), и принимать её за расшифровку нельзя: такая
    // строка попадает в глоссарий и подсвечивает сокращение неверной
    // расшифровкой.
    //
    // А серия строк с тире — это ещё и таблица ссылок на исследования
    // («KLASS-01 — multicenter randomized controlled trial»). Отличают её
    // заголовки: список сокращений стоит под заголовком «Сокращения»,
    // «Abbreviations» или «Условные обозначения».
    let has_header = layer.lines.iter().any(|line| {
        let text = line.text.trim();
        // Заголовок — короткая строка, начинающаяся со слова «сокращения»:
        // иначе подойдёт любое «условных» в тексте.
        if text.chars().count() > 60 {
            return false;
        }
        let lower = text.to_lowercase();
        lower.starts_with("сокращени")
            || lower.starts_with("abbreviation")
            || lower.starts_with("acronym")
            || lower.starts_with("условные обозначения")
            || lower.starts_with("список сокращений")
    });
    let mut list: Vec<&Found> = found.iter().filter(|item| item.from_list).collect();
    list.sort_by(|a, b| a.top.partial_cmp(&b.top).unwrap_or(std::cmp::Ordering::Equal));
    let mut groups: Vec<Vec<&Found>> = Vec::new();
    for item in list {
        match groups.last_mut() {
            Some(group) => {
                let previous = group.last().map(|last| last.top).unwrap_or(item.top);
                if item.top - previous < LIST_LINE_GAP {
                    group.push(item);
                } else {
                    groups.push(vec![item]);
                }
            }
            None => groups.push(vec![item]),
        }
    }

    let mut out = Vec::new();
    for item in found.iter().filter(|item| !item.from_list) {
        out.push(GlossaryEntry {
            page: layer.page,
            ..item.entry.clone()
        });
    }
    for group in groups {
        // Без заголовка раздела серию из трёх строк не берём: это таблица
        // ссылок. Длинную серию — берём: настоящий список сокращений без
        // заголовка встречается, а таблица ссылок на полстраницы — нет.
        let enough = group.len() >= LIST_MIN_LINES && (has_header || group.len() >= LIST_LONG_LINES);
        if !enough {
            continue;
        }
        for item in group {
            out.push(GlossaryEntry {
                page: layer.page,
                ..item.entry.clone()
            });
        }
    }
    out
}

/// Насколько строк списка сокращений могут отстоять друг от друга, чтобы
/// считаться одной серией, в пунктах.
const LIST_LINE_GAP: f32 = 40.0;

/// Сколько строк подряд нужно, чтобы строка с тире считалась расшифровкой.
const LIST_MIN_LINES: usize = 3;

/// Сколько строк подряд нужно, когда заголовка раздела нет.
const LIST_LONG_LINES: usize = 5;

/// Регулярка «сокращение (расшифровка)».
fn caps_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(r"(?i)([A-Za-z][A-Za-z0-9]{1,11})\s*\(([^()]{3,150})\)").expect("скобки")
    })
}

/// Регулярка «полная фраза (сокращение)»: «chronic kidney disease (CKD)».
fn phrase_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?i)((?:[A-Za-z][A-Za-z0-9\-]{0,20}\s+){1,4}[A-Za-z][A-Za-z0-9]{0,20})\s*\(([^()]{3,150})\)",
        )
        .expect("фраза")
    })
}

/// Регулярка списка сокращений: «HFrEF — heart failure …».
///
/// Тире здесь только длинное: короткое в обычном тексте — это «слово-слово»,
/// а не строка списка. Между сокращением и тире может стоять пояснение в
/// скобках: «TNM (от tumor, nodus и metastasis) — классификация стадий».
fn dash_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        Regex::new(
            r"(?m)^\s*([A-Za-z][A-Za-z0-9]{1,11}(?:-[A-Za-z0-9]{1,4})?)\s*(?:\([^()]{0,80}\))?\s*[—–]\s*(\S.{2,149})$",
        )
        .expect("тире")
    })
}

/// Слова, по которым видно, что это не расшифровка, а название исследования.
///
/// «KLASS-01 — multicenter randomized controlled trial»: это описание
/// исследования из списка литературы, а не расшифровка сокращения.
fn looks_like_citation(text: &str) -> bool {
    const MARKERS: [&str; 16] = [
        "trial",
        "study",
        "studies",
        "randomized",
        "randomised",
        "controlled",
        "phase",
        "cohort",
        "meta-analysis",
        "registry",
        "protocol",
        "placebo",
        "multicenter",
        "prospective",
        "retrospective",
        "review",
    ];
    let lower = text.to_lowercase();
    MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Найденная расшифровка — с пометкой, откуда она.
#[derive(Debug)]
struct Found {
    entry: GlossaryEntry,
    /// Из строки списка сокращений («X — …»), а не из скобок.
    from_list: bool,
    /// Где строка на странице — нужно, чтобы отличить список от одиночки.
    top: f32,
}

/// Расшифровки одной строки.
fn definitions_of_line(text: &str, top: f32) -> Vec<Found> {
    let mut out = Vec::new();

    // «HFrEF (heart failure …)» и «heart failure … (HFrEF)».
    for capture in caps_pattern().captures_iter(text) {
        let before = capture.get(1).map(|m| m.as_str()).unwrap_or("");
        let inside = capture.get(2).map(|m| m.as_str()).unwrap_or("");
        if is_abbreviation(before) && looks_like_expansion(inside) {
            if let Some(definition) = match_expansion(before, inside) {
                out.push(found(before, &definition, false, top));
            }
        } else if is_abbreviation(inside) && looks_like_expansion(before) {
            if let Some(definition) = match_expansion(inside, before) {
                out.push(found(inside, &definition, false, top));
            }
        }
    }

    // «chronic kidney disease (CKD)»: сокращение в скобках, а перед ним
    // полная фраза.
    for capture in phrase_pattern().captures_iter(text) {
        let before = capture.get(1).map(|m| m.as_str()).unwrap_or("");
        let inside = capture.get(2).map(|m| m.as_str()).unwrap_or("");
        if is_abbreviation(inside) && looks_like_expansion(before) {
            if let Some(definition) = match_expansion(inside, before) {
                out.push(found(inside, &definition, false, top));
            }
        }
    }

    // «HFrEF — heart failure with reduced ejection fraction»: строка списка
    // сокращений. Проверка инициалов здесь не нужна: у списка есть
    // заголовок, а строка стоит рядом с другими такими же.
    for capture in dash_pattern().captures_iter(text) {
        let abbr = capture.get(1).map(|m| m.as_str()).unwrap_or("");
        let definition = capture.get(2).map(|m| m.as_str()).unwrap_or("");
        if is_abbreviation(abbr) && looks_like_definition(definition) && !looks_like_citation(definition)
        {
            out.push(found(abbr, definition, true, top));
        }
    }

    out
}

/// Найденная расшифровка.
fn found(abbr: &str, definition: &str, from_list: bool, top: f32) -> Found {
    Found {
        entry: entry(abbr, definition),
        from_list,
        top,
    }
}

/// Запись глоссария.
fn entry(abbr: &str, definition: &str) -> GlossaryEntry {
    GlossaryEntry {
        abbr: abbr.trim().to_string(),
        definition: definition.trim().trim_end_matches(['.', ';', ',']).to_string(),
        page: 0,
    }
}

/// Сокращения страницы: слова, похожие на сокращения, — все, какие есть.
///
/// Их расшифровка может быть не в документе: тогда расшифровку ищут в
/// справочнике Минздрава (`ops::terms`).
fn candidates_in_layer(layer: &crate::ops::info::PageTextLayer) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in &layer.lines {
        for word in &line.words {
            let text = word.text.trim();
            if text.is_empty() || !is_abbreviation(text) {
                continue;
            }
            if !out.iter().any(|item| item.eq_ignore_ascii_case(text)) {
                out.push(text.to_string());
            }
        }
    }
    out
}

/// Глоссарий всего документа.
///
/// Проход по всем страницам стоит времени, поэтому результат кэшируется —
/// так же, как индекс целей (`ops::crossref`).
pub fn document_glossary(path: &Path, password: Option<&str>) -> AppResult<Arc<Vec<GlossaryEntry>>> {
    let key = cache_key(path, password);
    if let Ok(cache) = glossary_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Ok(hit.clone());
        }
    }

    let doc = crate::pdfium_engine::open(path, password)?;
    let total = doc.pages().len() as u32;
    let mut entries: Vec<GlossaryEntry> = Vec::new();
    let mut candidates: Vec<String> = Vec::new();
    for number in 1..=total {
        let layer = match crate::ops::info::page_text_layer_of(&doc, number) {
            Ok(layer) => layer,
            Err(_) => continue,
        };
        entries.extend(definitions_in_layer(&layer));
        candidates.extend(candidates_in_layer(&layer));
    }

    // Одно сокращение может раскрыться несколько раз; берём первое
    // расшифровку — обычно её пишут один раз, при первом употреблении.
    let mut unique: Vec<GlossaryEntry> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for item in entries {
        let key = item.abbr.to_lowercase();
        match seen.get(&key) {
            Some(index) => {
                // Расшифровка короче — она и полнее: в списке сокращений пишут
                // «HFrEF — heart failure with reduced ejection fraction», а в
                // скобках при первом употреблении — «HF with reduced EF».
                let current = unique[*index].definition.chars().count();
                if item.definition.chars().count() > current {
                    unique[*index] = item;
                }
            }
            None => {
                seen.insert(key, unique.len());
                unique.push(item);
            }
        }
    }

    // Справочник Минздрава — запасной источник расшифровок. Свои находки
    // важнее: в самом документе расшифровка написана так, как её понимают
    // авторы, а в справочнике — как в рубрикаторе.
    if let Some(reference) = crate::ops::terms::reference() {
        let mut known: HashMap<String, usize> = HashMap::new();
        for (index, item) in unique.iter().enumerate() {
            known.insert(item.abbr.to_lowercase(), index);
        }
        // Справочник — в карту: сокращений в статье сотни, а справочник
        // большой, и искать перебором приходилось бы слишком долго.
        let table: HashMap<String, &str> = reference
            .iter()
            .map(|item| (item.term.to_lowercase(), item.definition.as_str()))
            .collect();
        for candidate in candidates {
            let key = candidate.to_lowercase();
            if known.contains_key(&key) {
                continue;
            }
            let Some(definition) = table.get(&key) else {
                continue;
            };
            known.insert(key, unique.len());
            unique.push(GlossaryEntry {
                abbr: candidate,
                definition: (*definition).to_string(),
                // Расшифровка не из документа — страницы у неё нет.
                page: 0,
            });
        }
    }

    let value = Arc::new(unique);
    if let Ok(mut cache) = glossary_cache().lock() {
        if cache.len() > 8 {
            cache.clear();
        }
        cache.insert(key, value.clone());
    }
    Ok(value)
}

/// Сокращения на странице — с расшифровками из глоссария.
///
/// Глоссарий нужен весь: сокращение может встретиться раньше, чем его
/// расшифровка, — но показывать подсказку можно только там, где расшифровка
/// уже известна.
pub fn abbreviations_in_layer(
    layer: &crate::ops::info::PageTextLayer,
    glossary: &[GlossaryEntry],
) -> Vec<AbbrevBox> {
    if glossary.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for line in &layer.lines {
        for word in &line.words {
            let Some(definition) = glossary
                .iter()
                .find(|item| item.abbr.eq_ignore_ascii_case(word.text.trim()))
            else {
                continue;
            };
            out.push(AbbrevBox {
                abbr: word.text.trim().to_string(),
                definition: definition.definition.clone(),
                page: layer.page,
                left: word.left,
                top: word.top,
                width: word.width,
                height: word.height,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abbr(word: &str) -> bool {
        is_abbreviation(word)
    }

    #[test]
    fn сокращение_узнаётся() {
        assert!(abbr("CKD"));
        assert!(abbr("eGFR"));
        assert!(abbr("SGLT2i"));
        assert!(abbr("PCI"));
    }

    #[test]
    fn обычное_слово_не_сокращение() {
        assert!(!abbr("The"));
        assert!(!abbr("Patients"));
        assert!(!abbr("and"));
        assert!(!abbr("12"));
    }

    #[test]
    fn расшифровка_в_скобках() {
        let found = definitions_of_line(
            "see HFrEF (heart failure with reduced ejection fraction)",
            0.0,
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entry.abbr, "HFrEF");
        assert!(found[0].entry.definition.contains("ejection"));
    }

    #[test]
    fn расшифровка_перед_скобками() {
        let found = definitions_of_line("chronic kidney disease (CKD) is common", 0.0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entry.abbr, "CKD");
        assert!(found[0].entry.definition.contains("kidney"));
    }

    #[test]
    fn список_сокращений_строкой() {
        let found =
            definitions_of_line("eGFR — estimated glomerular filtration rate", 0.0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].entry.abbr, "eGFR");
        assert!(found[0].entry.definition.contains("filtration"));
    }

    #[test]
    fn число_в_скобках_не_расшифровка() {
        let found = definitions_of_line("the sample (n = 12) was small", 0.0);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn перечисление_сокращений_не_расшифровка() {
        // «FISH (CISH, ISH) in situ»: в скобках другие сокращения.
        let found = definitions_of_line("FISH (CISH, ISH) in situ", 0.0);
        assert!(found.is_empty(), "{found:?}");
    }

    /// Слой из строк — по одному тексту на строку.
    fn слой(тексты: &[&str]) -> crate::ops::info::PageTextLayer {
        let lines = тексты
            .iter()
            .enumerate()
            .map(|(index, text)| crate::ops::info::TextLineBox {
                text: text.to_string(),
                left: 0.0,
                top: index as f32 * 20.0,
                width: 100.0,
                height: 12.0,
                words: Vec::new(),
            })
            .collect();
        crate::ops::info::PageTextLayer {
            page: 1,
            width_pt: 600.0,
            height_pt: 800.0,
            rotation: 0,
            lines,
            columns: Vec::new(),
            links: Vec::new(),
            mentions: Vec::new(),
            fills: Vec::new(),
        }
    }

    #[test]
    fn одиночная_строка_с_тире_не_расшифровка() {
        // «PD — L1 CPS≥10 …» — это строка таблицы, а не список сокращений.
        let found = definitions_in_layer(&слой(&["PD — L1 CPS≥10 Капецитабин 2000 мг/м²"]));
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn серия_строк_читается_как_список() {
        let found = definitions_in_layer(&слой(&[
            "Сокращения",
            "TNM — tumor, nodus and metastasis",
            "AJCC — American Joint Committee on Cancer",
            "CIS — carcinoma in situ",
        ]));
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found[0].abbr, "TNM");
    }

    #[test]
    fn таблица_ссылок_не_список_сокращений() {
        // Строки с тире в таблице ссылок на исследования — это не
        // расшифровки: заголовка раздела нет, а строк мало.
        let found = definitions_in_layer(&слой(&[
            "KLASS-01 — multicenter randomized controlled trial",
            "JLSSG0901 — locally advanced gastric cancer",
            "CLASS — Chinese Laparoscopic Gastrointestinal Surgery Study",
        ]));
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn название_исследования_не_расшифровка() {
        // «multicenter randomized controlled trial (KLASS-01)» — ссылка из
        // списка литературы, а не расшифровка.
        let found = definitions_of_line(
            "multicenter randomized controlled trial (KLASS-01). AnnSurg 2016",
            0.0,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn название_исследования_не_расшифровка_через_тире() {
        let found = definitions_of_line(
            "JCOG0607 — Japan Clinical Oncology Group study for resectable cancer",
            0.0,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn расшифровка_берётся_по_инициалам() {
        let found = definitions_of_line(
            "the Korean Gastric Cancer Association (KGCA) published a guideline",
            0.0,
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].entry.abbr, "KGCA");
        assert!(
            found[0].entry.definition.starts_with("Korean"),
            "{found:?}"
        );
    }

    #[test]
    fn цифры_сокращения_должны_быть_в_расшифровке() {
        // У «PD-1» единица есть в тексте, у «KLASS-01» — нет.
        assert!(match_expansion("PD-1", "programmed death-1 receptor").is_some());
        assert!(match_expansion("KLASS-01", "multicenter randomized trial").is_none());
    }

    #[test]
    fn расшифровка_считается_по_словам() {
        let layer = crate::ops::info::PageTextLayer {
            page: 2,
            width_pt: 600.0,
            height_pt: 800.0,
            rotation: 0,
            lines: Vec::new(),
            columns: Vec::new(),
            links: Vec::new(),
            mentions: Vec::new(),
            fills: Vec::new(),
        };
        let glossary = vec![GlossaryEntry {
            abbr: "CKD".to_string(),
            definition: "chronic kidney disease".to_string(),
            page: 1,
        }];
        let mut line = crate::ops::info::TextLineBox {
            text: "CKD and eGFR".to_string(),
            left: 0.0,
            top: 0.0,
            width: 100.0,
            height: 10.0,
            words: vec![
                crate::ops::info::TextWordBox {
                    text: "CKD".to_string(),
                    left: 0.0,
                    top: 0.0,
                    width: 20.0,
                    height: 10.0,
                    ink_top: None,
                    ink_height: None,
                    font_size: 10.0,
                    table_cell: None,
                },
                crate::ops::info::TextWordBox {
                    text: "eGFR".to_string(),
                    left: 30.0,
                    top: 0.0,
                    width: 20.0,
                    height: 10.0,
                    ink_top: None,
                    ink_height: None,
                    font_size: 10.0,
                    table_cell: None,
                },
            ],
        };
        line.text = "CKD and eGFR".to_string();
        let mut layer = layer;
        layer.lines = vec![line];
        let found = abbreviations_in_layer(&layer, &glossary);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].abbr, "CKD");
    }
}
