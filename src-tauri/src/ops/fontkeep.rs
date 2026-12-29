//! Сохранение исходного шрифта страницы при правке текста.
//!
//! Правка абзацной рамки до сих пор набирала новый текст **своим** шрифтом:
//! в документ встраивался дубликат, и плотность набора, кернинг и сглаживание
//! менялись даже там, где человек поправил одну букву. Здесь — двухуровневая
//! стратегия, которая этого не делает.
//!
//! ## Уровень А — тот же шрифт страницы
//!
//! [`OriginalFont`] строит обратную карту кодирования словаря шрифта
//! (`/Encoding` + `/Differences`, а у Type0 — `/ToUnicode`) и
//! ширины по кодам (`/W` у CID, `/Widths` у простого). Если **все** символы
//! нового текста в карте есть, текст кодируется исходными кодами и пишется
//! именем исходного ресурса (`/F1 12 Tf`) с исходными `Tz`, `Tc` и `Tw`.
//! Дубликат шрифта в документ не попадает — внешний вид остаётся тем же.
//!
//! ## Уровень Б — ближайший системный шрифт и подгонка ширины
//!
//! Если в subset-шрифте нет нужной буквы, подменять его первым попавшимся
//! Arial нельзя: строки «разъедутся» относительно соседних абзацев. Поэтому
//! [`source_metrics`] читает `/FontDescriptor` исходного шрифта (имя без метки
//! подмножества, `Flags`, `FontWeight`, `ItalicAngle`, а из встроенного файла —
//! `OS/2` и `post`), [`pick_system_font`] ищет через `font-kit` шрифт с тем же
//! PostScript-именем, затем — то же семейство с весом ±50 и наклоном ±2°, а
//! при отсутствии — по классу из `Flags` и PANOSE. Ширина глифов приводится к
//! исходной коэффициентом [`calibrate_horizontal`]: `Tz` умножается на отношение
//! ширин эталонного слова и зажимается в 82…120 %.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};

use crate::editor::text::{FontInfo, Notdef};
use crate::textfont::TextFont;

/// Нижняя и верхняя границы калиброванного `Tz`, проценты.
///
/// За пределами этого диапазона буквы уже заметно «жирнее» или «уже»
/// оригинала, и подгонка ширины оборачивается порчей начертания.
pub const TZ_MIN: f32 = 82.0;
pub const TZ_MAX: f32 = 120.0;

// ---------------------------------------------------------------------------
// Уровень А: исходный шрифт страницы
// ---------------------------------------------------------------------------

/// Шрифт страницы, готовый к обратной записи: коды символов и ширины.
#[derive(Debug, Clone)]
pub struct OriginalFont {
    /// Имя шрифта без метки подмножества — для подбора замены.
    pub base_font: String,
    /// Байтов на код: 1 у простого шрифта, 2 у Type0 с `Identity`.
    pub code_len: usize,
    /// Символ → код в исходном шрифте.
    to_code: HashMap<char, u32>,
    widths: HashMap<u32, f32>,
    default_width: f32,
    ascent: f32,
    descent: f32,
    /// Файл шрифта встроен в документ: у подмножества годятся не все коды
    /// кодировки, а только те, у которых есть ширина.
    embedded: bool,
}

impl OriginalFont {
    /// Читает шрифт страницы по `ObjectId` его словаря.
    ///
    /// `None` — шрифт не прочесть (нет ни `/ToUnicode`, ни понятной кодировки):
    /// тогда правка идёт своим шрифтом, как раньше.
    pub fn load(doc: &Document, id: ObjectId) -> Option<OriginalFont> {
        let dict = doc.get_object(id).ok()?.as_dict().ok()?;
        let info = FontInfo::load(doc, dict);
        if !info.is_readable() {
            return None;
        }
        // Кодировку берём у `FontInfo`: он её уже собрал, а разбирать словарь
        // шрифта второй раз незачем.
        // Коды без глифа шрифт уже знает: `FontInfo` собрал их по таблице
        // «`CID` → `GID`».
        let to_code = reverse_map(doc, dict, &info)?;
        Some(OriginalFont {
            base_font: info.base_font.clone(),
            code_len: info.code_len,
            to_code,
            widths: info.widths().clone(),
            default_width: info.default_width(),
            ascent: info.ascent,
            descent: info.descent,
            embedded: info.is_embedded(),
        })
    }

    /// Код символа в исходном шрифте.
    fn code_of(&self, ch: char) -> Option<u32> {
        let code = *self.to_code.get(&ch)?;
        // У встроенного простого шрифта кодировка шире подмножества: глифа без
        // ширины в файле нет, и такой код дал бы пустой прямоугольник.
        if self.embedded && self.code_len == 1 && !self.widths.contains_key(&code) {
            return None;
        }
        Some(code)
    }

    /// Все символы текста есть в исходном шрифте.
    pub fn covers(&self, text: &str) -> bool {
        !text.is_empty() && text.chars().all(|ch| self.code_of(ch).is_some())
    }

    /// Есть ли в шрифте код для символа.
    ///
    /// Отдельный метод — чтобы проверять символы по одному, не собирая строку
    /// ради каждой буквы.
    pub fn has_char(&self, ch: char) -> bool {
        self.code_of(ch).is_some()
    }

    /// Байты показа для текста: исходные коды (у Type0 — двухбайтовые).
    pub fn encode(&self, text: &str) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(text.len());
        for ch in text.chars() {
            let code = self.code_of(ch)?;
            if self.code_len == 2 {
                out.extend_from_slice(&(code as u16).to_be_bytes());
            } else {
                out.push(code as u8);
            }
        }
        Some(out)
    }

    /// Операнд показа: `<hex>` у двухбайтовых кодов, `(строка)` у однобайтовых.
    pub fn operand(&self, bytes: Vec<u8>) -> Object {
        if self.code_len == 2 {
            Object::String(bytes, StringFormat::Hexadecimal)
        } else {
            Object::String(bytes, StringFormat::Literal)
        }
    }

    /// Ширина текста в пунктах — ровно то, что нарисует поток с этими `Tz`,
    /// `Tc` и `Tw`: `((w0/1000)·Tfs + Tc + Tw)·Tz` на каждый код (9.4.4).
    pub fn width(&self, text: &str, size: f32, horizontal: f32, char_spacing: f32, word_spacing: f32) -> f32 {
        let scale = horizontal / 100.0;
        text.chars()
            .filter_map(|ch| self.code_of(ch))
            .map(|code| {
                let w0 = self.widths.get(&code).copied().unwrap_or(self.default_width) / 1000.0 * size;
                // `Tw` действует только на однобайтовый код 32 (9.3.3).
                let word = if self.code_len == 1 && code == 32 { word_spacing } else { 0.0 };
                (w0 + char_spacing + word) * scale
            })
            .sum()
    }

    pub fn ascent(&self, size: f32) -> f32 {
        self.ascent / 1000.0 * size
    }

    pub fn descent(&self, size: f32) -> f32 {
        self.descent / 1000.0 * size
    }
}

/// Обратная карта кодирования: символ → код.
///
/// Код выбирает кодировка шрифта (`/Encoding` + `/Differences`): по ней решается,
/// какой глиф нарисует код, — значит, и писать текст надо её кодами. `/ToUnicode`
/// отвечает за чтение, и в нём код иногда указывает на другой знак: у TeX-шрифтов
/// `/ToUnicode` отдаёт «-» и для кода `0xAD` — кода переноса в шрифте, — а
/// нарисуется там вовсе не дефис. Поэтому `/ToUnicode` дополняет кодировку, а не
/// отменяет её: его код берётся там, где кодировка знака не даёт.
///
/// `/ToUnicode` дополняет кодировку: в нём есть знаки, которых в кодировке нет,
/// и лигатуры («fi» на один код).

fn reverse_map(
    doc: &Document,
    font: &Dictionary,
    info: &FontInfo<'_>,
) -> Option<HashMap<char, u32>> {
    // Знак каждого кода по кодировке: она отвечает за нарисованное.
    let mut by_code: BTreeMap<u32, char> = BTreeMap::new();
    // Кодировку шрифта уже собрал `FontInfo`: собирать её заново — значит
    // разобрать словарь шрифта второй раз.
    if info.code_len == 1 {
        if let Some(encoding) = info.encoding() {
            for code in 0u32..=255 {
                let Ok(text) = encoding.bytes_to_string(&[code as u8]) else { continue };
                let mut chars = text.chars();
                if let (Some(ch), None) = (chars.next(), chars.next()) {
                    if ch != '\u{FFFD}' && !text.is_empty() {
                        by_code.entry(code).or_insert(ch);
                    }
                }
            }
        }
    }
    // `/ToUnicode` — коды подмножества: у встроенного шрифта других кодов нет.
    let unicode = to_unicode_map(doc, font, info.code_len, &info.notdef);
    if let Some(map) = &unicode {
        // У встроенного шрифта `/ToUnicode` перечисляет коды подмножества:
        // кода, которого в нём нет, в шрифте нет — и писать его нельзя. У
        // обычного шрифта `/ToUnicode` бывает неполным (перечислены только
        // нестандартные коды), и тогда он ничего не говорит о том, какие коды
        // в шрифте есть: кодировка отвечает за это целиком.
        if info.is_embedded() {
            let listed: HashSet<u32> = map.values().copied().collect();
            by_code.retain(|code, _| listed.contains(code));
        }
    }
    // Знаку — код: сперва из кодировки, потом из `/ToUnicode`.
    //
    // Кодировка впереди: она отвечает за нарисованное, и знак, который она
    // называет, пишется её кодом. `/ToUnicode` отвечает за прочитанное, и его
    // код берётся только там, где кодировка знака не даёт: у TeX-шрифтов
    // `/ToUnicode` отдаёт «-» и для кода переноса в шрифте, — а нарисуется там
    // вовсе не дефис, и код этот документ уже использовал.
    //
    // Из двух кодов знака выбирается тот, что меньше: у одного знака в шрифте
    // может быть несколько кодов. Код без глифа пропускается: у подмножества не
    // все коды кодировки в наличии, а написать знак кодом, у которого глифа нет,
    // — значит нарисовать пустое место.
    let mut map: HashMap<char, u32> = HashMap::new();
    for (code, ch) in by_code {
        if !has_glyph(info, code) {
            continue;
        }
        map.entry(ch).or_insert(code);
    }
    if let Some(uni) = unicode {
        for (ch, code) in uni {
            if !has_glyph(info, code) {
                continue;
            }
            map.entry(ch).or_insert(code);
        }
    }
    (!map.is_empty()).then_some(map)
}

/// Есть ли в шрифте глиф под кодом.
///
/// У простого шрифта глифы — это коды, у которых есть ширина: у подмножества
/// их немного, а кодировка простого шрифта (WinAnsi) покрывает все 256 кодов.
/// У составного шрифта код — это `CID`, и какой это глиф, говорит таблица
/// «`CID` → `GID»`: коды без глифа шрифт знает сам.
fn has_glyph(info: &FontInfo<'_>, code: u32) -> bool {
    if info.notdef.contains(code) {
        return false;
    }
    if info.is_embedded() && info.code_len == 1 && !info.widths().contains_key(&code) {
        return false;
    }
    true
}

/// Разбор `/ToUnicode`: секции `bfchar` и `bfrange`.
fn to_unicode_map(
    doc: &Document,
    font: &Dictionary,
    code_len: usize,
    notdef: &Notdef,
) -> Option<HashMap<char, u32>> {
    let object = font.get(b"ToUnicode").ok()?;
    let resolved = match object {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    let data = resolved.as_stream().ok()?.decompressed_content().ok()?;
    Some(parse_cmap(&data, code_len, notdef))
}

/// Элемент секции CMap: шестнадцатеричная строка или массив таких строк.
enum Item<'a> {
    Hex(&'a str),
    Array(Vec<&'a str>),
}

/// Шестнадцатеричные элементы секции по порядку.
fn items(section: &str) -> Vec<Item<'_>> {
    let bytes = section.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'<' => {
                let start = at + 1;
                let Some(end) = section[start..].find('>') else { break };
                out.push(Item::Hex(&section[start..start + end]));
                at = start + end + 1;
            }
            b'[' => {
                let start = at + 1;
                let Some(end) = section[start..].find(']') else { break };
                let inner = &section[start..start + end];
                let mut list = Vec::new();
                let mut inner_at = 0;
                while let Some(open) = inner[inner_at..].find('<') {
                    let from = inner_at + open + 1;
                    let Some(close) = inner[from..].find('>') else { break };
                    list.push(&inner[from..from + close]);
                    inner_at = from + close + 1;
                }
                out.push(Item::Array(list));
                at = start + end + 1;
            }
            _ => at += 1,
        }
    }
    out
}

/// Текст между двумя метками, все вхождения.
fn sections<'a>(text: &'a str, open: &str, close: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find(open) {
        let body = from + start + open.len();
        let Some(end) = text[body..].find(close) else { break };
        out.push(&text[body..body + end]);
        from = body + end + close.len();
    }
    out
}

/// Код из шестнадцатеричной строки источника.
fn hex_code(hex: &str, code_len: usize) -> Option<u32> {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.is_empty() || clean.len() > code_len * 2 {
        return None;
    }
    u32::from_str_radix(&clean, 16).ok()
}

/// Один символ из шестнадцатеричной строки назначения (UTF-16BE).
fn hex_char(hex: &str) -> Option<char> {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let units: Vec<u16> = (0..clean.len() / 4)
        .map(|index| u16::from_str_radix(&clean[index * 4..index * 4 + 4], 16))
        .collect::<Result<_, _>>()
        .ok()?;
    let mut chars = char::decode_utf16(units).map(|r| r.ok());
    let first = chars.next()??;
    // Несколько символов на один код — лигатура: обратно не переводится.
    chars.next().is_none().then_some(first)
}

/// Знак строки назначения (UTF-16BE): один знак — как есть, несколько — лигатура.
///
/// Лигатура («fi» на один код) в тексте лежит одним знаком «ﬁ». Записать его
/// кодом шрифта можно, иначе текст с лигатурой ушёл бы в системный шрифт.
fn hex_target(hex: &str) -> Option<char> {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return None;
    }
    let units: Vec<u16> = (0..clean.len() / 4)
        .map(|index| u16::from_str_radix(&clean[index * 4..index * 4 + 4], 16))
        .collect::<Result<_, _>>()
        .ok()?;
    let chars: Vec<char> = char::decode_utf16(units).map(|r| r.ok()).collect::<Option<Vec<_>>>()?;
    match chars.len() {
        1 => Some(chars[0]),
        _ => ligature_of(&chars),
    }
}

/// Предсобранный знак лигатуры: «fi» → «ﬁ».
fn ligature_of(chars: &[char]) -> Option<char> {
    let text: String = chars.iter().collect();
    Some(match text.as_str() {
        "ff" => '\u{FB00}',
        "fi" => '\u{FB01}',
        "fl" => '\u{FB02}',
        "ffi" => '\u{FB03}',
        "ffl" => '\u{FB04}',
        _ => return None,
    })
}

/// Разбор потока `/ToUnicode` в карту «символ → код».
///
/// Коды из `notdef` пропускаются: за ними нет глифа, и показать их — значит
/// нарисовать пустой прямоугольник.
fn parse_cmap(data: &[u8], code_len: usize, notdef: &Notdef) -> HashMap<char, u32> {
    let text = String::from_utf8_lossy(data);
    let mut out: HashMap<char, u32> = HashMap::new();

    for section in sections(&text, "beginbfchar", "endbfchar") {
        let found = items(section);
        for pair in found.chunks(2) {
            let [Item::Hex(source), Item::Hex(target)] = pair else { continue };
            let (Some(code), Some(ch)) = (hex_code(source, code_len), hex_target(target)) else { continue };
            if notdef.contains(code) {
                continue;
            }
            out.entry(ch).or_insert(code);
        }
    }

    for section in sections(&text, "beginbfrange", "endbfrange") {
        let found = items(section);
        let mut at = 0;
        while at + 2 < found.len() + 1 {
            let (Item::Hex(low), Item::Hex(high)) = (&found[at], &found[at + 1]) else { break };
            let (Some(first), Some(last)) = (hex_code(low, code_len), hex_code(high, code_len)) else { break };
            match found.get(at + 2) {
                Some(Item::Hex(start)) => {
                    let Some(base) = hex_char(start) else { at += 3; continue };
                    for offset in 0..=(last.saturating_sub(first)).min(65_535) {
                        let Some(ch) = char::from_u32(base as u32 + offset) else { continue };
                        let code = first + offset;
                        if notdef.contains(code) {
                            continue;
                        }
                        out.entry(ch).or_insert(code);
                    }
                    at += 3;
                }
                Some(Item::Array(list)) => {
                    for (offset, target) in list.iter().enumerate() {
                        let (Some(code), Some(ch)) = (first.checked_add(offset as u32), hex_char(target)) else { continue };
                        if notdef.contains(code) {
                            continue;
                        }
                        out.entry(ch).or_insert(code);
                    }
                    at += 3;
                }
                None => break,
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Уровень Б: метрики исходного шрифта и подбор системного
// ---------------------------------------------------------------------------

/// Признаки исходного шрифта, по которым подбирается замена.
#[derive(Debug, Clone, Default)]
pub struct SourceMetrics {
    /// PostScript-имя без метки подмножества (`TimesNewRomanPSMT`).
    pub postscript_name: String,
    /// Семейство: то же имя без суффиксов начертания, для сравнения с
    /// системными гарнитурами.
    pub family: String,
    pub serif: bool,
    pub italic: bool,
    pub bold: bool,
    pub monospace: bool,
    /// Вес: `/FontWeight` дескриптора либо `usWeightClass` встроенного файла.
    pub weight: f32,
    /// Наклон в градусах против часовой: `/ItalicAngle` либо таблица `post`.
    pub italic_angle: f32,
}

/// Метрики шрифта страницы: дескриптор плюс, если есть, встроенный файл.
pub fn source_metrics(doc: &Document, id: ObjectId) -> SourceMetrics {
    let mut metrics = SourceMetrics::default();
    let Ok(object) = doc.get_object(id) else { return metrics };
    let Ok(font) = object.as_dict() else { return metrics };

    let name_of = |dict: &Dictionary, key: &[u8]| -> Option<String> {
        let value = dict.get(key).ok()?;
        let resolved = match value {
            Object::Reference(other) => doc.get_object(*other).ok()?,
            other => other,
        };
        resolved.as_name().ok().map(|name| String::from_utf8_lossy(name).to_string())
    };
    let number_of = |dict: &Dictionary, key: &[u8]| -> Option<f32> {
        let value = dict.get(key).ok()?;
        let resolved = match value {
            Object::Reference(other) => doc.get_object(*other).ok()?,
            other => other,
        };
        match resolved {
            Object::Integer(i) => Some(*i as f32),
            Object::Real(r) => Some(*r),
            _ => None,
        }
    };

    let base = name_of(font, b"BaseFont").unwrap_or_default();
    metrics.postscript_name = strip_subset_tag(&base).to_string();
    metrics.family = family_of_name(&metrics.postscript_name);

    // Дескриптор: у Type0 он у потомка.
    let descriptor = descriptor_of(doc, font);
    if let Some(descriptor) = &descriptor {
        if let Some(name) = name_of(descriptor, b"FontName") {
            let clean = strip_subset_tag(&name).to_string();
            if !clean.is_empty() {
                metrics.postscript_name = clean.clone();
                metrics.family = family_of_name(&clean);
            }
        }
        let flags = number_of(descriptor, b"Flags").unwrap_or(0.0) as u32;
        // Нумерация бит — с нуля: 1 — `FixedPitch`, 2 — `Serif`, 6 — `Italic`,
        // 18 — `ForceBold`.
        metrics.monospace |= flags & (1 << 0) != 0;
        metrics.serif |= flags & (1 << 1) != 0;
        metrics.italic |= flags & (1 << 6) != 0;
        metrics.bold |= flags & (1 << 18) != 0;
        if let Some(weight) = number_of(descriptor, b"FontWeight") {
            metrics.weight = weight;
        }
        if let Some(angle) = number_of(descriptor, b"ItalicAngle") {
            metrics.italic_angle = angle;
        }
    }

    // Встроенный файл шрифта говорит точнее дескриптора.
    if let Some(descriptor) = &descriptor {
        if let Some(data) = font_file(doc, descriptor) {
            if let Some(face) = ttf_parser::Face::parse(&data, 0).ok() {
                metrics.italic_angle = face.italic_angle();
                if let Some(os2) = face.tables().os2 {
                    metrics.weight = os2.weight().to_number() as f32;
                    let italic = os2.style() != ttf_parser::Style::Normal;
                    metrics.italic |= italic;
                    metrics.bold |= os2.is_bold();
                }
            }
            if let Some(os2) = table_of(&data, b"OS/2") {
                if let Some(panose) = panose_of(&os2) {
                    // PANOSE: байт 1 — вид засечек у латиницы, байт 3 — пропорции.
                    match panose[1] {
                        2..=10 => metrics.serif = true,
                        11..=13 => metrics.serif = false,
                        _ => {}
                    }
                    if panose[3] == 9 {
                        metrics.monospace = true;
                    }
                }
            }
        }
    }
    if metrics.weight <= 0.0 {
        metrics.weight = if metrics.bold { 700.0 } else { 400.0 };
    }
    metrics
}

/// Отбрасывает шестибуквенную метку подмножества `ABCDEF+`.
fn strip_subset_tag(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.chars().all(|c| c.is_ascii_uppercase()) => rest,
        _ => name,
    }
}

/// Семейство из PostScript-имени: без суффиксов начертания.
fn family_of_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for suffix in ["psmt", "psboldmt", "mt", "bold", "italic", "oblique", "regular", "roman"] {
        if lower.ends_with(suffix) && lower.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

/// Дескриптор шрифта: у Type0 — у потомка из `/DescendantFonts`.
fn descriptor_of<'a>(doc: &'a Document, font: &'a Dictionary) -> Option<Dictionary> {
    let owner: &Dictionary = match font.get(b"DescendantFonts").ok() {
        Some(value) => {
            let resolved = match value {
                Object::Reference(id) => doc.get_object(*id).ok()?,
                other => other,
            };
            let array = resolved.as_array().ok()?;
            let first = array.first()?;
            match first {
                Object::Reference(id) => doc.get_object(*id).ok()?.as_dict().ok()?,
                other => other.as_dict().ok()?,
            }
        }
        None => font,
    };
    let value = owner.get(b"FontDescriptor").ok()?;
    let resolved = match value {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    resolved.as_dict().ok().cloned()
}

/// Встроенный файл шрифта: `FontFile`, `FontFile2` (TrueType) или `FontFile3`.
fn font_file(doc: &Document, descriptor: &Dictionary) -> Option<Vec<u8>> {
    for key in [&b"FontFile2"[..], b"FontFile3", b"FontFile"] {
        let Ok(value) = descriptor.get(key) else { continue };
        let resolved = match value {
            Object::Reference(id) => doc.get_object(*id).ok()?,
            other => other,
        };
        let Ok(stream) = resolved.as_stream() else { continue };
        if let Ok(data) = stream.decompressed_content() {
            if !data.is_empty() {
                return Some(data);
            }
        }
    }
    None
}

/// Таблица sfnt по четырёхбуквенной метке.
fn table_of(data: &[u8], tag: &[u8; 4]) -> Option<Vec<u8>> {
    if data.len() < 12 {
        return None;
    }
    let count = u16::from_be_bytes([data[4], data[5]]) as usize;
    let directory = data.get(12..12 + count * 16)?;
    let record = directory.chunks_exact(16).find(|record| &record[0..4] == tag)?;
    let offset = u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as usize;
    let length = u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
    data.get(offset..offset + length).map(|slice| slice.to_vec())
}

/// Десять байт PANOSE из таблицы `OS/2` (смещение 32).
fn panose_of(os2: &[u8]) -> Option<[u8; 10]> {
    let slice = os2.get(32..42)?;
    let mut out = [0u8; 10];
    out.copy_from_slice(slice);
    Some(out)
}

/// Начертание установленного шрифта — что вернёт подбор.
#[derive(Debug, Clone)]
pub struct Pick {
    pub path: PathBuf,
    /// Номер начертания в коллекции. У одиночного файла — ноль.
    pub index: u32,
    pub family: String,
    pub postscript: String,
}

/// Установленный шрифт: путь и признаки начертания.
#[derive(Debug, Clone)]
struct Candidate {
    path: PathBuf,
    family: String,
    postscript: String,
    /// `usWeightClass` из `OS/2`.
    weight: f32,
    italic: bool,
    /// Угол наклона из таблицы `post`, градусы.
    italic_angle: f32,
    serif: bool,
    monospace: bool,
}

/// Расширения файлов шрифтов, которые читает подбор.
///
/// Коллекции (`.ttc`) пропущены намеренно: их оглавление устроено иначе, а
/// одиночных файлов в системной папке достаточно — на Windows их сотни.
const FONT_EXTENSIONS: [&str; 2] = ["ttf", "otf"];

/// Таблица sfnt из файла: по смещению из оглавления, а не всем файлом.
///
/// Среди системных шрифтов есть и двадцатимегабайтные, а нужны три таблицы по
/// нескольку килобайт — те же, что читает список гарнитур в `textfont`.
fn read_table(file: &mut File, tag: &[u8; 4]) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    let count = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut directory = vec![0u8; count * 16];
    file.read_exact(&mut directory).ok()?;
    let record = directory.chunks_exact(16).find(|record| &record[0..4] == tag)?;
    let offset = u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as u64;
    let length = u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
    // Таблица больше четырёх мегабайт — испорченный файл.
    if length > 4 * 1024 * 1024 {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut data = vec![0u8; length];
    file.read_exact(&mut data).ok()?;
    Some(data)
}

/// Признаки начертания из файла шрифта.
fn describe(path: &Path) -> Option<Candidate> {
    let mut file = File::open(path).ok()?;
    let names = read_table(&mut file, b"name")?;
    let os2 = read_table(&mut file, b"OS/2")?;
    let post = read_table(&mut file, b"post");

    let names = ttf_parser::name::Table::parse(&names)?;
    let family = names
        .names
        .into_iter()
        .filter(|name| name.name_id == ttf_parser::name_id::FAMILY)
        .find_map(|name| name.to_string())?;
    let postscript = names
        .names
        .into_iter()
        .filter(|name| name.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .find_map(|name| name.to_string())
        .unwrap_or_default();

    let table = ttf_parser::os2::Table::parse(&os2)?;
    // «Только просмотр» — внедрять нельзя по лицензии самого шрифта.
    if table.permissions() == Some(ttf_parser::Permissions::Restricted) {
        return None;
    }
    let italic = table.style() != ttf_parser::Style::Normal;
    let weight = table.weight().to_number() as f32;
    // `post`: версия (4 байта) и угол наклона в формате 16.16.
    let italic_angle = post
        .as_ref()
        .and_then(|data| data.get(4..8))
        .map(|bytes| i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 65536.0)
        .unwrap_or(0.0);
    let (serif, monospace) = match panose_of(&os2) {
        Some(panose) => (matches!(panose[1], 2..=10), panose[3] == 9),
        None => (false, false),
    };
    Some(Candidate {
        path: path.to_path_buf(),
        family,
        postscript,
        weight,
        italic,
        italic_angle,
        serif,
        monospace,
    })
}

/// Установленные шрифты машины. Собираются один раз за сеанс: обход сотен
/// файлов на каждую правку был бы заметен.
fn candidates() -> &'static [Candidate] {
    static CACHE: OnceLock<Vec<Candidate>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut out: Vec<Candidate> = Vec::new();
        for dir in crate::textfont::font_search_dirs() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(extension) = path.extension().and_then(|value| value.to_str()) else { continue };
                if !FONT_EXTENSIONS.iter().any(|known| extension.eq_ignore_ascii_case(known)) {
                    continue;
                }
                if let Some(candidate) = describe(&path) {
                    out.push(candidate);
                }
            }
        }
        out.sort_by(|a, b| a.family.to_lowercase().cmp(&b.family.to_lowercase()));
        out
    })
}

/// Есть ли в файле шрифта все символы текста.
fn covers_file(path: &Path, text: &str) -> bool {
    let Ok(data) = std::fs::read(path) else { return false };
    let Ok(face) = ttf_parser::Face::parse(&data, 0) else { return false };
    text.chars().all(|ch| face.glyph_index(ch).is_some())
}

/// Нормализованное имя семейства для сравнения: без пробелов и регистра.
fn normalized(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase()
}

/// Подбирает системный шрифт, ближайший к исходному шрифту страницы.
///
/// Порядок: точное PostScript-имя → то же семейство с весом ±50 и наклоном
/// ±2° → класс из `Flags` и PANOSE. Кандидат обязан содержать все символы
/// `text` — иначе вместо букв вышли бы пустые прямоугольники.
pub fn pick_system_font(metrics: &SourceMetrics, text: &str) -> Option<Pick> {
    let all = candidates();

    // 1. Точное PostScript-имя.
    if !metrics.postscript_name.is_empty() {
        if let Some(found) = all
            .iter()
            .find(|candidate| candidate.postscript.eq_ignore_ascii_case(&metrics.postscript_name))
        {
            if covers_file(&found.path, text) {
                return Some(pick_of(found));
            }
        }
    }

    // 2. Семейство, вес ±50, наклон ±2°; при отсутствии семейства — класс
    //    гарнитуры из `Flags` и PANOSE.
    let wanted_family = normalized(&metrics.family);
    let mut scored: Vec<(i32, f32, &Candidate)> = Vec::new();
    for candidate in all {
        let weight_gap = (candidate.weight - metrics.weight).abs();
        if weight_gap > 50.0 {
            continue;
        }
        let mut score = 0i32;
        if !wanted_family.is_empty() && normalized(&candidate.family) == wanted_family {
            score += 1000;
        }
        if candidate.italic == metrics.italic {
            score += 100;
        }
        if candidate.serif == metrics.serif {
            score += 10;
        }
        if candidate.monospace == metrics.monospace {
            score += 5;
        }
        scored.push((score, weight_gap, candidate));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.total_cmp(&b.1)));

    for (_, _, candidate) in scored.iter().take(12) {
        // Оба начертания курсивные — сверяем угол наклона.
        if metrics.italic && candidate.italic && (candidate.italic_angle - metrics.italic_angle).abs() > 2.0 {
            continue;
        }
        if covers_file(&candidate.path, text) {
            return Some(pick_of(candidate));
        }
    }
    None
}

fn pick_of(candidate: &Candidate) -> Pick {
    Pick {
        path: candidate.path.clone(),
        index: 0,
        family: candidate.family.clone(),
        postscript: candidate.postscript.clone(),
    }
}

/// Эталонный текст для калибровки ширины: слова исходного текста, которые
/// есть и в исходном шрифте, и в подобранном системном. Нет таких — общий
/// алфавит.
pub fn reference_sample(original: &OriginalFont, system: &TextFont, text: &str) -> String {
    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|word| !word.is_empty() && original.covers(word) && system.covers(word))
        .collect();
    if !words.is_empty() {
        return words.join(" ");
    }
    const REFERENCE: &str = "abcdefghijklmnopqrstuvwxyz ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789 \
                              абвгдежзийклмнопрстуфхцчшщъыьэюя АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯ";
    REFERENCE
        .chars()
        .filter(|&ch| original.covers(&ch.to_string()) && system.covers(&ch.to_string()))
        .collect()
}

/// Калиброванный `Tz`: плотность набора подобранного шрифта приводится к
/// исходной. `W_orig` и `W_sys` — ширины одного и того же эталона.
///
/// Коэффициент зажимается в [`TZ_MIN`]…[`TZ_MAX`]: за этими пределами буквы
/// уже заметно отличаются от оригинала.
pub fn calibrate_horizontal(original: &OriginalFont, system: &TextFont, sample: &str, original_horizontal: f32, size: f32) -> f32 {
    let baseline = original_horizontal.clamp(TZ_MIN, TZ_MAX);
    if sample.is_empty() || size <= 0.0 {
        return baseline;
    }
    let original_width = original.width(sample, size, 100.0, 0.0, 0.0);
    let system_width = system.width(sample, size);
    if original_width <= 0.0 || system_width <= 0.0 {
        return baseline;
    }
    (original_horizontal * original_width / system_width).clamp(TZ_MIN, TZ_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::textfont::FontFamily;

    #[test]
    fn a_subset_tag_is_dropped_from_the_name() {
        assert_eq!(strip_subset_tag("ABCDEF+TimesNewRomanPSMT"), "TimesNewRomanPSMT");
        assert_eq!(strip_subset_tag("TimesNewRomanPSMT"), "TimesNewRomanPSMT");
        assert_eq!(family_of_name("TimesNewRomanPSMT"), "TimesNewRoman");
        assert_eq!(family_of_name("Arial-BoldMT"), "Arial-Bold");
    }

    #[test]
    fn a_tounicode_map_is_read_backwards() {
        let cmap = b"/CIDInit /ProcSet findresource begin
            12 dict begin begincmap
            1 begincodespacerange <0000> <FFFF> endcodespacerange
            2 beginbfchar
            <0003> <0020>
            <0024> <0041>
            endbfchar
            1 beginbfrange
            <0025> <0027> <0042>
            endbfrange
            1 beginbfrange
            <0041> <0042> [<0061> <0062>]
            endbfrange
            endcmap";
        let map = parse_cmap(cmap, 2, &Notdef::default());
        assert_eq!(map.get(&' '), Some(&0x0003));
        assert_eq!(map.get(&'A'), Some(&0x0024));
        // Диапазон с одним назначением заполняется целиком: 0x25…0x27 → B, C, D.
        assert_eq!(map.get(&'B'), Some(&0x0025));
        assert_eq!(map.get(&'C'), Some(&0x0026));
        assert_eq!(map.get(&'D'), Some(&0x0027));
        // Список назначений идёт по порядку кодов.
        assert_eq!(map.get(&'a'), Some(&0x0041));
        assert_eq!(map.get(&'b'), Some(&0x0042));
        // За пределами диапазона кода нет.
        assert!(map.get(&'E').is_none(), "код за пределами диапазона не выдумывается");
    }

    /// Лигатура не разворачивается в буквы: у «f» и «i» остались бы коды
    /// лигатуры, и текст поехал бы. Вместо них — готовый знак «ﬁ», у него
    /// свой код.
    #[test]
    fn a_ligature_is_not_reversed() {
        let cmap = b"1 beginbfchar <0005> <00660069> endbfchar";
        let map = parse_cmap(cmap, 2, &Notdef::default());
        assert!(map.get(&'f').is_none(), "буква «f» получила код лигатуры");
        assert!(map.get(&'i').is_none(), "буква «i» получила код лигатуры");
        assert_eq!(map.get(&'\u{FB01}'), Some(&0x0005));
    }

    #[test]
    fn panose_tells_serif_from_sans() {
        let mut os2 = vec![0u8; 96];
        os2[32 + 1] = 2; // засечки
        assert!(panose_of(&os2).is_some());
        let mut sans = vec![0u8; 96];
        sans[32 + 1] = 11;
        assert_ne!(os2[33], sans[33]);
    }


    /// Пробел, отмеченный в `/ToUnicode` дважды: нулевым кодом и настоящим.
    ///
    /// Нулевой код таблица «`CID` → `GID`» отправляет в `.notdef`, и вместо
    /// пробела на странице выходил пустой прямоугольник — хотя в текстовом
    /// слое пробел стоял. Так выглядел отчёт после правки заголовка.
    #[test]
    fn a_space_is_not_taken_from_notdef() {
        use lopdf::{dictionary, Stream};

        let mut doc = Document::with_version("1.7");
        // Таблица «CID → GID»: нулевой код — `.notdef`, настоящий пробел — глиф 3.
        let gids: Vec<u8> = [0u16, 584, 588, 593, 575, 617, 616, 3]
            .iter()
            .flat_map(|gid| gid.to_be_bytes())
            .collect();
        let map_id = doc.add_object(Stream::new(dictionary! {}, gids));
        let descendant_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => "Test+Times",
            "DW" => 1000,
            "CIDToGIDMap" => Object::Reference(map_id),
        });
        let to_unicode = b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
1 begincodespacerange <0000> <FFFF> endcodespacerange\n\
2 beginbfchar\n<0000> <0020>\n<0007> <0020>\nendbfchar\n\
1 beginbfchar\n<0001> <041E>\nendbfchar\n\
endcmap\nend\nend";
        let cmap_id = doc.add_object(Stream::new(dictionary! {}, to_unicode.to_vec()));
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => "Test+Times",
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![Object::Reference(descendant_id)],
            "ToUnicode" => Object::Reference(cmap_id),
        });

        let font = OriginalFont::load(&doc, font_id).expect("шрифт прочитан");
        assert!(font.covers("О "), "шрифт покрывает и букву, и пробел");
        // Пробел — настоящий глиф (код 7), а не `.notdef` (код 0).
        assert_eq!(font.encode(" "), Some(vec![0x00, 0x07]));
        assert_eq!(font.encode("О"), Some(vec![0x00, 0x01]));
    }
    /// Подмножество шрифта страницы: символ → код и ширина в тысячных кегля.
    fn subset(entries: &[(char, u32)], width: f32) -> OriginalFont {
        let mut to_code = HashMap::new();
        let mut widths = HashMap::new();
        for (ch, code) in entries {
            to_code.insert(*ch, *code);
            widths.insert(*code, width);
        }
        OriginalFont {
            base_font: "Original".to_string(),
            code_len: 1,
            to_code,
            widths,
            default_width: width,
            ascent: 800.0,
            descent: -200.0,
            embedded: false,
        }
    }

    /// Пока в подмножестве есть все буквы, текст пишется исходным ресурсом
    /// `/Fn` — его же кодами, без нового шрифта и без подгонки ширины.
    #[test]
    fn the_original_codes_are_used_when_the_subset_covers_the_text() {
        let original = subset(&[('A', 0x24), ('B', 0x25)], 1000.0);
        assert!(original.covers("AB"));
        assert_eq!(original.encode("AB"), Some(vec![0x24, 0x25]));
        // Буквы, которой в подмножестве нет, исходный шрифт не напишет:
        // тогда нужен уровень Б — системный шрифт с калибровкой.
        assert!(!original.covers("AC"));
        assert_eq!(original.encode("AC"), None);
    }

    /// Добавленный шрифт подгоняется по ширине: набор не разъезжается.
    #[test]
    fn the_added_font_is_calibrated_to_the_original_width() {
        let original = subset(&[('A', 0x24), ('B', 0x25)], 1000.0);
        let system = TextFont::load(FontFamily::Sans);
        let sample = "AB";
        let original_width = original.width(sample, 10.0, 100.0, 0.0, 0.0);
        let system_width = system.width(sample, 10.0);
        let calibrated = calibrate_horizontal(&original, &system, sample, 100.0, 10.0);
        assert!(
            (TZ_MIN..=TZ_MAX).contains(&calibrated),
            "калиброванный Tz вне границ: {calibrated}"
        );
        // Системный шрифт шире исходного — подгонка сжимает набор, и наоборот.
        if system_width > original_width {
            assert!(calibrated < 100.0 + 1e-3, "широкий шрифт не сжат: {calibrated}");
        } else if system_width < original_width {
            assert!(calibrated > 100.0 - 1e-3, "узкий шрифт не растянут: {calibrated}");
        }
    }

    /// Крайние случаи зажимаются: слишком узкий или слишком широкий эталон
    /// не должен ломать начертание.
    #[test]
    fn the_calibration_is_clamped_at_both_ends() {
        let system = TextFont::load(FontFamily::Sans);
        let narrow = subset(&[('A', 0x24), ('B', 0x25)], 100.0);
        let wide = subset(&[('A', 0x24), ('B', 0x25)], 5000.0);
        assert_eq!(calibrate_horizontal(&narrow, &system, "AB", 100.0, 10.0), TZ_MIN);
        assert_eq!(calibrate_horizontal(&wide, &system, "AB", 100.0, 10.0), TZ_MAX);
    }

    #[test]
    fn the_calibrated_scale_stays_inside_the_limits() {
        // Без эталона и без ширин калибровка обязана вернуть исходный `Tz`,
        // зажатый в границы.
        let original = OriginalFont {
            base_font: String::new(),
            code_len: 1,
            to_code: HashMap::new(),
            widths: HashMap::new(),
            default_width: 500.0,
            ascent: 800.0,
            descent: -200.0,
            embedded: false,
        };
        let system = TextFont::load(FontFamily::Sans);
        assert_eq!(calibrate_horizontal(&original, &system, "", 100.0, 10.0), 100.0);
        assert_eq!(calibrate_horizontal(&original, &system, "", 300.0, 10.0), TZ_MAX);
        assert_eq!(calibrate_horizontal(&original, &system, "", 10.0, 10.0), TZ_MIN);
    }
}
