//! Перекрёстные ссылки: упоминания («Table 4», «Figure 2», «Section 3.2»)
//! и цели, на которые они указывают.
//!
//! ## Зачем
//!
//! В медицинских рекомендациях текст постоянно ссылается на таблицы, рисунки
//! и список литературы («see Table 4», «[128]»). В половине файлов внутренние
//! ссылки не проставлены вовсе, а где проставлены — уводят на сорок страниц
//! вниз, и читатель теряет контекст. Здесь собираются две вещи:
//!
//! * **упоминания** — что именно написано в тексте и где это написано;
//! * **цели** — на какой странице стоит сама таблица или рисунок.
//!
//! ## Два пути к цели
//!
//! 1. **Ссылка в файле.** Если автор проставил аннотацию `/Link` на само
//!    упоминание, цель известна точно: это ближайшая ссылка на страницу под
//!    рамкой упоминания.
//! 2. **Заголовок в тексте.** Если ссылки нет, цель ищется по заголовку
//!    («Table 4. Baseline characteristics…») — это отдельный проход по всему
//!    документу, он кэшируется.
//!
//! ## Правила разбора
//!
//! * Слово-ключ не должно быть множественным: «Tables 1 and 2» не упоминание,
//!   а «Table 1» — упоминание.
//! * Номер идёт сразу за ключевым словом: «Table 4», но не «Table of 4».
//! * Регистр ключевого слова не важен: в разных журналах пишут и «table 1».
//! * Номер — короткий: цифры, буквы и точки, до шести знаков. «Table of
//!   contents» номером не считается.
//!
//! Модуль ничего не знает про Tauri: на входе — готовый текстовый слой
//! страницы, на выходе — список упоминаний и целей.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use pdfium_render::prelude::{PdfPage, PdfPageObjectCommon, PdfPageObjectsCommon};
use serde::{Deserialize, Serialize};

use crate::error::AppResult;
use crate::ops::info::{PageDisplay, TextLineBox};
use crate::ops::links::{LinkTarget, PageLinkBox};

/// Что за цель упомянуто.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MentionKind {
    /// Таблица.
    Table,
    /// Рисунок.
    Figure,
    /// Раздел документа.
    Section,
    /// Приложение.
    Appendix,
    /// Ссылка на список литературы.
    Reference,
}

impl MentionKind {
    /// Все ключевые слова этого вида — вместе с сокращениями.
    ///
    /// Русские названия нужны не для галочки: в приложении половина
    /// документов — приказы и методички, где таблица зовётся «Таблица 1», а
    /// рисунок — «Рисунок 2».
    fn keywords(self) -> &'static [&'static str] {
        match self {
            MentionKind::Table => &["table", "таблица", "табл"],
            MentionKind::Figure => &["figure", "fig", "рисунок", "рис"],
            MentionKind::Section => &["section", "раздел"],
            MentionKind::Appendix => &["appendix", "приложение"],
            MentionKind::Reference => &[],
        }
    }

    /// Как цель называется в тексте: «Table 4», «Таблица 4».
    fn label_keyword(self) -> &'static str {
        match self {
            MentionKind::Table => "Table",
            MentionKind::Figure => "Figure",
            MentionKind::Section => "Section",
            MentionKind::Appendix => "Appendix",
            MentionKind::Reference => "",
        }
    }
}

/// Упоминание цели на странице — в координатах экрана, как строки слоя.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MentionBox {
    /// Что именно упомянуто.
    pub kind: MentionKind,
    /// Номер цели: «4», «2A», «3.2», «128».
    pub number: String,
    /// Как это выглядит в тексте: «Table 4».
    pub label: String,
    /// Страница, на которой стоит упоминание.
    pub page: u32,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Целевая страница — если её удалось узнать по ссылке в файле.
    pub target_page: Option<u32>,
}

/// Цель документа — заголовок таблицы, рисунка или раздела.
///
/// Из него сложится рамка превью: от заголовка до конца блока и по ширине
/// полосы, в которой цель стоит.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadingBox {
    pub kind: MentionKind,
    /// Номер цели: «4», «2A», «3.2».
    pub number: String,
    /// Как это выглядит в тексте: «Table 4».
    pub label: String,
    /// Заголовок цели целиком: «Table 4. Baseline characteristics…».
    ///
    /// Это то, что человек видит под рисунком или над таблицей, — в
    /// превью показывать его нужно вместе с самим рисунком: по одному
    /// номеру «Figure 2» не сказать, что это за рисунок.
    pub title: String,
    /// Страница, на которой стоит цель.
    pub page: u32,
    /// Рамка заголовка.
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Низ блока цели — до конца таблицы или рисунка.
    pub block_bottom: f32,
    /// Полоса, в которой стоит цель: колонка или вся страница.
    pub band_left: f32,
    pub band_right: f32,
    /// Рамка самого рисунка — если под подписью есть картинка.
    ///
    /// У таблицы рисунка нет: она набрана текстом, и превью показывает
    /// полосу блока.
    pub image: Option<ImageBox>,
}

/// Рамка рисунка на странице — в координатах экрана, как строки слоя.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageBox {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Упоминание, найденное в строке, — до привязки к странице и рамке.
struct RawMention {
    kind: MentionKind,
    number: String,
    /// Ключевое слово в том написании, в каком оно стоит в тексте: «Table»
    /// или «Таблица». По нему и собирается подпись.
    keyword: String,
    /// Индексы слов строки: с какого по какой.
    from: usize,
    to: usize,
}

/// Находит упоминания целей в строках страницы.
///
/// Слова нужны для рамки: по ним видно, где именно стоит «Table 4».
pub fn mentions_in_lines(
    page: u32,
    lines: &[TextLineBox],
    links: &[PageLinkBox],
) -> Vec<MentionBox> {
    let mut out = Vec::new();
    for line in lines {
        for raw in parse_line(line) {
            let (left, top, width, height) = span_of(line, raw.from, raw.to);
            let target_page = target_under(links, left, top, width, height);
            let label = label_of(raw.kind, &raw.keyword, &raw.number);
            out.push(MentionBox {
                kind: raw.kind,
                number: raw.number,
                label,
                page,
                left,
                top,
                width,
                height,
                target_page,
            });
        }
    }
    out
}

/// Находит упоминания целей в готовом слое страницы.
pub fn mentions_in_layer(layer: &crate::ops::info::PageTextLayer) -> Vec<MentionBox> {
    mentions_in_lines(layer.page, &layer.lines, &layer.links)
}

/// Разбирает строку на упоминания.
fn parse_line(line: &TextLineBox) -> Vec<RawMention> {
    let mut out = Vec::new();
    let words: Vec<&str> = line.words.iter().map(|word| word.text.as_str()).collect();
    if words.is_empty() {
        return out;
    }

    let mut index = 0usize;
    while index < words.len() {
        let word = words[index].trim();
        // Ссылка на литературу: «[128]». Может прийти с точкой или запятой
        // после — «[128].» — отбрасываем хвостовую пунктуацию.
        if let Some(number) = reference_number(word) {
            out.push(RawMention {
                kind: MentionKind::Reference,
                number,
                keyword: String::new(),
                from: index,
                to: index,
            });
            index += 1;
            continue;
        }

        let Some(kind) = kind_of(word) else {
            // Слитное написание: «Рис.1, 2. …».
            if let Some((keyword, number)) = glued_target(word) {
                if let Some(kind) = kind_of(&keyword) {
                    out.push(RawMention {
                        kind,
                        number,
                        keyword: cleaned_keyword(&keyword),
                        from: index,
                        to: index,
                    });
                    index += 1;
                    continue;
                }
            }
            index += 1;
            continue;
        };
        // Номер идёт сразу за ключевым словом. Иногда между ними стоит
        // знак номера: «Приложение № 1».
        let (number, last) = match words.get(index + 1) {
            Some(next) if is_number_sign(next) => match words.get(index + 2) {
                Some(after) => match number_after(after) {
                    Some(number) => (number, index + 2),
                    None => {
                        index += 1;
                        continue;
                    }
                },
                None => {
                    index += 1;
                    continue;
                }
            },
            Some(next) => match number_after(next) {
                Some(number) => (number, index + 1),
                None => {
                    index += 1;
                    continue;
                }
            },
            None => {
                index += 1;
                continue;
            }
        };
        out.push(RawMention {
            kind,
            number,
            keyword: cleaned_keyword(word),
            from: index,
            to: last,
        });
        index = last + 1;
    }
    out
}

/// Ключевое слово без окружающих скобок и точек: «(Figure» → «Figure».
fn cleaned_keyword(word: &str) -> String {
    word.trim_matches(|c: char| {
        c == '(' || c == ')' || c == '[' || c == ']' || c == '.' || c == ','
    })
    .to_string()
}

/// Ключевое слово с номером, слитые в одно слово: «Рис.1», «Табл.2».
///
/// В вёрстке так печатают часто, и по пробелу такое не разобрать: слова
/// в текстовом слое приходят как «Рис.1,».
fn glued_target(word: &str) -> Option<(String, String)> {
    let cleaned = word.trim_matches(|c: char| {
        c == '(' || c == ')' || c == '[' || c == ']' || c == ',' || c == ';'
    });
    // «Рис.1» — по точке.
    if let Some((head, tail)) = cleaned.split_once('.') {
        if !head.is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
            return Some((head.to_string(), tail.to_string()));
        }
    }
    // «Рис1» — по границе буквы и цифры.
    let mut split = None;
    for (index, character) in cleaned.char_indices() {
        if character.is_ascii_digit() {
            split = Some(index);
            break;
        }
    }
    let index = split?;
    let (head, tail) = cleaned.split_at(index);
    if head.is_empty() || !tail.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((head.to_string(), tail.to_string()))
}

/// Ключевое слово упоминания — по нему определяется вид цели.
fn kind_of(word: &str) -> Option<MentionKind> {
    // Точка и запятая отбрасываются: сокращения печатают с точкой — «рис. 1»,
    // «табл. 2».
    let cleaned = word.trim_matches(|c: char| {
        c == '(' || c == ')' || c == '[' || c == ']' || c == '.' || c == ','
    });
    // Регистр здесь общий, а не ASCII: иначе «Таблица» и «таблица» были бы
    // разными словами, а в русском документе встречаются оба.
    let lower = cleaned.to_lowercase();
    // Множественное число — не упоминание: «Tables 1 and 2» перечисление,
    // «Таблицы 1 и 2» — тоже.
    if lower.ends_with('s') || lower.ends_with('ы') || lower.ends_with('и') {
        return None;
    }
    for kind in [
        MentionKind::Table,
        MentionKind::Figure,
        MentionKind::Section,
        MentionKind::Appendix,
    ] {
        if kind.keywords().contains(&lower.as_str()) {
            return Some(kind);
        }
    }
    None
}

/// Знак номера: «№ 1», «N 1». В русских документах номер почти всегда с
/// знаком, а без него «Приложение N» — это буква, а не номер.
fn is_number_sign(word: &str) -> bool {
    let trimmed = word.trim().trim_matches(|c: char| c == '.' || c == ',');
    // «N» латинская и «N» кириллическая — разные буквы, обе встречаются.
    trimmed == "№" || trimmed == "N" || trimmed == "\u{041D}"
}

/// Номер цели из слова после ключевого: «4», «4A», «3.2», «S1».
fn number_after(word: &str) -> Option<String> {
    let trimmed = word.trim_matches(|c: char| {
        c == '.' || c == ',' || c == ';' || c == ':' || c == ')' || c == '(' || c == ']'
    });
    let trimmed = trimmed.trim_matches(|c: char| c == '[' || c == ']');
    if trimmed.is_empty() || trimmed.len() > 6 {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !first.is_ascii_digit() && !first.is_ascii_alphabetic() {
        return None;
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || c.is_ascii_alphabetic() || c == '.' || c == '-')
    {
        return None;
    }
    // Слово из одних букв — это не номер, а слово: «table of», «figure out».
    // Номер начинается с цифры; буквенный номер («S1», «A2») — только у
    // приложений, и в нём всегда есть цифра.
    if !first.is_ascii_digit() && !trimmed.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Номер ссылки на литературу: «[128]».
fn reference_number(word: &str) -> Option<String> {
    let trimmed = word.trim_end_matches(['.', ',', ';', ':']);
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?;
    if inner.is_empty() || inner.len() > 3 || !inner.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(inner.to_string())
}

/// Рамка упоминания по словам строки.
fn span_of(line: &TextLineBox, from: usize, to: usize) -> (f32, f32, f32, f32) {
    let mut left = f32::MAX;
    let mut top = f32::MAX;
    let mut right = f32::MIN;
    let mut bottom = f32::MIN;
    for word in line.words.iter().skip(from).take(to - from + 1) {
        left = left.min(word.left);
        top = top.min(word.top);
        right = right.max(word.left + word.width);
        bottom = bottom.max(word.top + word.height);
    }
    if left > right || top > bottom {
        return (line.left, line.top, line.width, line.height);
    }
    (left, top, right - left, bottom - top)
}

/// Целевая страница: ближайшая ссылка на страницу под рамкой упоминания.
fn target_under(
    links: &[PageLinkBox],
    left: f32,
    top: f32,
    width: f32,
    height: f32,
) -> Option<u32> {
    let right = left + width;
    let bottom = top + height;
    links
        .iter()
        .filter(|link| {
            matches!(link.target, LinkTarget::Page { .. })
                && link.left < right
                && left < link.left + link.width
                && link.top < bottom
                && top < link.top + link.height
        })
        .map(|link| match link.target {
            LinkTarget::Page { page, .. } => page,
            _ => unreachable!(),
        })
        .min()
}

/// Как цель выглядит в тексте: «Table 4», «Таблица 4».
fn label_of(kind: MentionKind, keyword: &str, number: &str) -> String {
    if kind == MentionKind::Reference {
        return format!("[{number}]");
    }
    if keyword.is_empty() {
        return format!("{} {number}", kind.label_keyword());
    }
    format!("{keyword} {number}")
}

// ---------------------------------------------------------------------------
// Цели: заголовки в тексте документа
// ---------------------------------------------------------------------------

/// Находит цели на странице — заголовки таблиц, рисунков и разделов.
///
/// Заголовком считается строка, которая начинается с ключевого слова и
/// номера («Table 4. Baseline characteristics…»). Отличать заголовок от
/// обычного текста («Table 4 shows the results…») трудно, поэтому есть
/// два признака, и оба нужны:
///
/// * строка короткая — не больше 160 знаков;
/// * после номера либо знак («.», «:»), либо слово с заглавной буквы —
///   у заголовка «Baseline characteristics», у обычного текста «shows».
pub fn headings_in_layer(layer: &crate::ops::info::PageTextLayer) -> Vec<HeadingBox> {
    let mut headings = Vec::new();
    let lines = &layer.lines;
    for (index, line) in lines.iter().enumerate() {
        let Some(raw) = heading_of(line) else {
            continue;
        };
        let (band_left, band_right) = band_of(layer, line);
        let block_bottom = block_bottom(lines, index, band_left, band_right, raw.kind);
        headings.push(HeadingBox {
            kind: raw.kind,
            number: raw.number.clone(),
            label: label_of(raw.kind, &raw.keyword, &raw.number),
            title: line.text.trim().to_string(),
            page: layer.page,
            left: line.left,
            top: line.top,
            width: line.width,
            height: line.height,
            block_bottom,
            band_left,
            band_right,
            image: None,
        });
    }
    headings
}

/// Заголовок строки — если строка им начинается.
///
/// Заголовок отличается от обычного текста («Table 4 shows the results…»)
/// одним из двух признаков:
///
/// * после номера стоит знак — `.`, `:` или `|`. Подпись рисунка в
///   гайдлайнах часто печатается как «Figure 1 | Associations of…», и такой
///   знак виден даже в длинной строке;
/// * после номера идёт слово с заглавной буквы, и строка короткая — не
///   больше 160 знаков. У заголовка «Baseline characteristics», у обычного
///   текста «shows».
fn heading_of(line: &TextLineBox) -> Option<RawMention> {
    let words: Vec<&str> = line.words.iter().map(|word| word.text.as_str()).collect();
    let first = words.first()?.trim();

    // Слитное написание: «Рис.1, 2. Слабость передних зубчатых мышц».
    // Номер стоит внутри слова, и после него сразу идёт текст подписи —
    // по правилам «знак после номера» такой заголовок не узнать.
    if let Some((keyword, number)) = glued_target(first) {
        let kind = kind_of(&keyword)?;
        if kind == MentionKind::Section {
            return None;
        }
        if line.text.trim().len() > 160 {
            return None;
        }
        return Some(RawMention {
            kind,
            number,
            keyword: cleaned_keyword(&keyword),
            from: 0,
            to: 0,
        });
    }

    let kind = kind_of(first)?;
    // Раздел — это не «цель» с блоком под ним, а место в тексте: у него нет
    // картинки под заголовком, и искать нечего.
    if kind == MentionKind::Section {
        return None;
    }
    // Номер — сразу за ключевым словом, иногда через знак: «Приложение № 1».
    let number_index = if is_number_sign(words.get(1)?) { 2 } else { 1 };
    let number = number_after(words.get(number_index)?)?;

    let after = words.get(number_index + 1).map(|word| word.trim()).unwrap_or("");
    let sign_after_number = words
        .get(number_index)
        .map(|word| {
            let trimmed = word.trim();
            trimmed.ends_with('.') || trimmed.ends_with(':') || trimmed.ends_with('|')
        })
        .unwrap_or(false);
    // Знак может стоять и отдельным словом: «Figure 1 | Associations…».
    let sign_after = sign_after_number || after == "|" || after.starts_with('|');
    let capital_next = after.chars().next().map(|c| c.is_uppercase()).unwrap_or(false);
    // Строка кончилась на номере — типичный заголовок: «Приложение № 1».
    let ends_with_number = after.is_empty();
    // После номера стоит ещё один номер: «Fig. 1, 2. Weakness…» — два
    // рисунка подряд, подпись общая.
    let next_is_number = words
        .get(number_index + 1)
        .and_then(|word| number_after(word))
        .is_some();

    if !sign_after
        && !ends_with_number
        && !next_is_number
        && !(capital_next && line.text.trim().len() <= 160)
    {
        return None;
    }
    Some(RawMention {
        kind,
        number,
        keyword: cleaned_keyword(first),
        from: 0,
        to: number_index,
    })
}

/// Полоса, в которой стоит строка: колонка или вся страница.
fn band_of(layer: &crate::ops::info::PageTextLayer, line: &TextLineBox) -> (f32, f32) {
    let right = line.left + line.width;
    for column in &layer.columns {
        let column_right = column.left + column.width;
        if line.left < column_right && column.left < right {
            return (column.left, column_right);
        }
    }
    (0.0, layer.width_pt)
}

/// Рисунки страницы — рамки в координатах экрана.
///
/// PDFium отдаёт рамки объектов в собственном пространстве страницы (начало
/// в левом нижнем углу, поворот не применён), поэтому каждый прямоугольник
/// пересчитывается тем же `PageDisplay`, что и строки слоя: на повёрнутой
/// странице картинка иначе уехала бы в угол.
fn image_boxes(page: &PdfPage, display: &PageDisplay) -> Vec<ImageBox> {
    let mut boxes = Vec::new();
    for object in page.objects().iter() {
        let Some(image) = object.as_image_object() else {
            continue;
        };
        let Ok(bounds) = image.bounds() else {
            continue;
        };
        let rect = bounds.to_rect();
        let width = rect.width().value;
        let height = rect.height().value;
        // Крохотные значки и линейки пропускаем: в превью они бесполезны, а
        // на странице их бывает десяток.
        if width < 24.0 || height < 24.0 {
            continue;
        }
        let (ax, ay) = display.to_display(rect.left().value, rect.top().value);
        let (bx, by) = display.to_display(rect.right().value, rect.bottom().value);
        boxes.push(ImageBox {
            left: ax.min(bx),
            top: ay.min(by),
            width: (bx - ax).abs(),
            height: (by - ay).abs(),
        });
    }
    boxes
}

/// Насколько далеко рисунок от подписи, если они не пересекаются.
///
/// Подпись рисунка стоит под картинкой или над ней — рядом. Поэтому ищем
/// тот рисунок, до которого меньше всего места.
fn vertical_gap(top_a: f32, bottom_a: f32, top_b: f32, bottom_b: f32) -> f32 {
    if top_b >= bottom_a {
        top_b - bottom_a
    } else if top_a >= bottom_b {
        top_a - bottom_b
    } else {
        0.0
    }
}

/// Привязывает рисунки к подписям.
///
/// Логика та же, что в `pdffigures2`: сначала предлагаются области рядом с
/// подписью, потом выбирается лучшая. Здесь область одна — картинка, —
/// и «лучшая» та, что ближе всего к подписи по вертикали и пересекается с
/// полосой, в которой подпись стоит.
fn attach_images(headings: &mut [HeadingBox], images: &[ImageBox]) {
    for heading in headings.iter_mut() {
        if heading.kind != MentionKind::Figure {
            continue;
        }
        let mut best: Option<(f32, ImageBox)> = None;
        for image in images {
            let image_right = image.left + image.width;
            if image.left >= heading.band_right || image_right <= heading.band_left {
                continue;
            }
            let gap = vertical_gap(
                heading.top,
                heading.top + heading.height,
                image.top,
                image.top + image.height,
            );
            if gap > MAX_FIGURE_GAP {
                continue;
            }
            let better = match &best {
                Some((best_gap, _)) => gap < *best_gap,
                None => true,
            };
            if better {
                best = Some((gap, image.clone()));
            }
        }
        if let Some((_, image)) = best {
            heading.image = Some(image);
        }
    }
}

/// Насколько далеко от подписи может стоять рисунок, чтобы считаться своим.
///
/// Лист A4 — 842 пункта; подпись и рисунок стоят рядом, а не через пол
/// страницы. Порог берём с запасом: у крупных рисунков подпись может
/// отстоять на полметра.
const MAX_FIGURE_GAP: f32 = 600.0;

/// Низ блока цели: строки под заголовком до следующего заголовка, разрыва
/// или конца полосы.
///
/// Сколько строк брать — зависит от вида цели: таблица длинная, подпись
/// рисунка короткая, а подпись приложения — это абзац текста, и тащить его
/// в превью незачем.
fn block_bottom(
    lines: &[TextLineBox],
    heading: usize,
    band_left: f32,
    band_right: f32,
    kind: MentionKind,
) -> f32 {
    let limit = match kind {
        MentionKind::Table => 40,
        _ => 8,
    };
    // Медианный интервал между строками полосы — мера для разрыва: пустая
    // строка или отбивка дают интервал заметно больше обычного.
    let mut gaps: Vec<f32> = Vec::new();
    let mut previous: Option<f32> = None;
    for line in lines {
        if !in_band(line, band_left, band_right) {
            continue;
        }
        if let Some(bottom) = previous {
            let gap = line.top - bottom;
            if gap > 0.0 && gap < 200.0 {
                gaps.push(gap);
            }
        }
        previous = Some(line.top + line.height);
    }
    let typical = median(&mut gaps).unwrap_or(12.0);

    let mut bottom = lines[heading].top + lines[heading].height;
    let mut count = 0usize;
    for line in lines.iter().skip(heading + 1) {
        if !in_band(line, band_left, band_right) {
            continue;
        }
        if heading_of(line).is_some() {
            break;
        }
        let gap = line.top - bottom;
        if gap > typical * 1.8 {
            break;
        }
        bottom = line.top + line.height;
        count += 1;
        if count >= limit {
            break;
        }
    }
    bottom
}

/// Строка попадает в полосу по X.
fn in_band(line: &TextLineBox, left: f32, right: f32) -> bool {
    let line_right = line.left + line.width;
    line.left < right && left < line_right
}

/// Медиана списка: средний из двух центральных.
fn median(values: &mut [f32]) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        Some(values[middle])
    } else {
        Some((values[middle - 1] + values[middle]) / 2.0)
    }
}

// ---------------------------------------------------------------------------
// Индекс целей по документу
// ---------------------------------------------------------------------------

/// Кэш индексов: ключ — файл и пароль, значение — найденные цели.
fn index_cache() -> &'static Mutex<HashMap<String, Arc<Vec<HeadingBox>>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Vec<HeadingBox>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ключ кэша: путь, пароль и отпечаток файла.
///
/// Отпечаток — размер и время изменения: правка документа на месте должна
/// перестроить индекс, а не отдать прежний.
fn cache_key(path: &Path, password: Option<&str>) -> String {
    let stamp = std::fs::metadata(path)
        .map(|meta| {
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{}:{}", meta.len(), modified)
        })
        .unwrap_or_else(|_| "0:0".to_string());
    format!(
        "{}|{}|{}",
        path.to_string_lossy(),
        password.unwrap_or_default(),
        stamp
    )
}

/// Собирает цели всего документа: заголовки таблиц, рисунков и приложений.
///
/// Проход по всем страницам стоит времени — на гайдлайне в сто с лишним
/// страниц это десятки секунд, — поэтому результат кэшируется, а на практике
/// индекс строят один раз на документ и берут из кэша.
pub fn document_headings(path: &Path, password: Option<&str>) -> AppResult<Arc<Vec<HeadingBox>>> {
    let key = cache_key(path, password);
    if let Ok(cache) = index_cache().lock() {
        if let Some(hit) = cache.get(&key) {
            return Ok(hit.clone());
        }
    }

    let doc = crate::pdfium_engine::open(path, password)?;
    let total = doc.pages().len() as u32;
    let mut headings: Vec<HeadingBox> = Vec::new();
    for number in 1..=total {
        let layer = match crate::ops::info::page_text_layer_of(&doc, number) {
            Ok(layer) => layer,
            // Страница, которую не удалось разобрать, — не повод отменять
            // весь проход: остальные страницы разберутся.
            Err(_) => continue,
        };
        let mut page_headings = headings_in_layer(&layer);
        // Рисунки ищем только там, где есть подпись рисунка: обход объектов
        // страницы стоит времени, а лишние рамки никому не нужны.
        if page_headings
            .iter()
            .any(|heading| heading.kind == MentionKind::Figure)
        {
            if let Ok(page) = doc.pages().get((number - 1) as i32) {
                let display = PageDisplay::of(&page);
                let images = image_boxes(&page, &display);
                attach_images(&mut page_headings, &images);
            }
        }
        headings.extend(page_headings);
    }

    let value = Arc::new(headings);
    if let Ok(mut cache) = index_cache().lock() {
        // Индексов в памяти немного: каждый — на один открытый документ.
        if cache.len() > 8 {
            cache.clear();
        }
        cache.insert(key, value.clone());
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str) -> crate::ops::info::TextWordBox {
        crate::ops::info::TextWordBox {
            text: text.to_string(),
            left: 0.0,
            top: 0.0,
            width: 10.0,
            height: 10.0,
            ink_top: None,
            ink_height: None,
            font_size: 10.0,
            table_cell: None,
        }
    }

    fn line(texts: &[&str]) -> TextLineBox {
        let words: Vec<crate::ops::info::TextWordBox> = texts.iter().map(|t| word(t)).collect();
        TextLineBox {
            text: texts.join(" "),
            left: 0.0,
            top: 0.0,
            width: 100.0,
            height: 10.0,
            words,
        }
    }

    /// Заголовок рисунка со всеми полями — для проверки привязки.
    fn figure_heading() -> HeadingBox {
        HeadingBox {
            kind: MentionKind::Figure,
            number: "1".to_string(),
            label: "Figure 1".to_string(),
            title: "Figure 1. Something".to_string(),
            page: 3,
            left: 40.0,
            top: 100.0,
            width: 100.0,
            height: 12.0,
            block_bottom: 120.0,
            band_left: 0.0,
            band_right: 300.0,
            image: None,
        }
    }

    #[test]
    fn рисунок_привязывается_к_ближайшей_подписи() {
        let images = vec![
            ImageBox {
                left: 40.0,
                top: 10.0,
                width: 200.0,
                height: 60.0,
            },
            ImageBox {
                left: 40.0,
                top: 700.0,
                width: 200.0,
                height: 60.0,
            },
        ];
        let mut headings = vec![figure_heading()];
        attach_images(&mut headings, &images);
        let image = headings[0].image.as_ref().expect("рисунок найден");
        assert!((image.top - 10.0).abs() < 0.01, "{image:?}");
    }

    #[test]
    fn рисунок_из_другой_полосы_не_привязывается() {
        let images = vec![ImageBox {
            left: 320.0,
            top: 10.0,
            width: 200.0,
            height: 60.0,
        }];
        let mut headings = vec![figure_heading()];
        attach_images(&mut headings, &images);
        assert!(headings[0].image.is_none());
    }

    #[test]
    fn упоминание_таблицы_находится() {
        let line = line(&["See", "Table", "4", "for", "details"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Table);
        assert_eq!(found[0].number, "4");
        assert_eq!(found[0].from, 1);
        assert_eq!(found[0].to, 2);
    }

    #[test]
    fn упоминание_рисунка_со_сокращением_находится() {
        let line = line(&["Figure", "2A", "shows"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Figure);
        assert_eq!(found[0].number, "2A");
    }

    #[test]
    fn множественное_число_не_упоминание() {
        let line = line(&["Tables", "1", "and", "2"]);
        assert!(parse_line(&line).is_empty());
    }

    #[test]
    fn слово_без_номера_не_упоминание() {
        let line = line(&["Figure", "out"]);
        assert!(parse_line(&line).is_empty());
    }

    #[test]
    fn буквенное_слово_не_номер() {
        // «Gene table of monogenic disorders» — из списка литературы: «table
        // of» не упоминание, а обычные слова.
        let line = line(&["Gene", "table", "of", "monogenic", "disorders"]);
        assert!(parse_line(&line).is_empty());
    }

    #[test]
    fn буквенный_номер_с_цифрой_читается() {
        let line = line(&["see", "Table", "S1", "for", "details"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].number, "S1");
    }

    #[test]
    fn ссылка_на_литературу_находится() {
        let line = line(&["as", "shown", "before", "[128]."]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Reference);
        assert_eq!(found[0].number, "128");
    }

    #[test]
    fn раздел_находится_как_упоминание() {
        let line = line(&["See", "Section", "3.2"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Section);
        assert_eq!(found[0].number, "3.2");
    }

    #[test]
    fn заголовок_отличается_от_обычного_текста() {
        let heading = line(&["Table", "4.", "Baseline", "characteristics"]);
        assert!(heading_of(&heading).is_some());
        let plain = line(&["Table", "4", "shows", "the", "results"]);
        assert!(heading_of(&plain).is_none());
    }

    #[test]
    fn раздел_не_считается_целью() {
        let heading = line(&["Section", "3.2", "Methods"]);
        assert!(heading_of(&heading).is_none());
    }

    #[test]
    fn подпись_рисунка_с_знаком_считается_заголовком() {
        // Подпись в гайдлайнах печатается как «Figure 1 | Associations of…».
        let heading = line(&["Figure", "1", "|", "Associations", "of", "chronic"]);
        let found = heading_of(&heading).expect("заголовок");
        assert_eq!(found.kind, MentionKind::Figure);
        assert_eq!(found.number, "1");
    }

    #[test]
    fn длинная_подпись_с_знаком_всё_ещё_заголовок() {
        let mut words = vec!["Figure", "2.", "Some"];
        for index in 0..60 {
            words.push("word");
            let _ = index;
        }
        let heading = line(&words);
        assert!(heading_of(&heading).is_some());
    }

    #[test]
    fn русское_название_таблицы_находится() {
        let line = line(&["см.", "Таблица", "1", "—", "данные"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Table);
        assert_eq!(found[0].number, "1");
        assert_eq!(found[0].keyword, "Таблица");
    }

    #[test]
    fn русское_множественное_число_не_упоминание() {
        let line = line(&["Таблицы", "1", "и", "2"]);
        assert!(parse_line(&line).is_empty());
    }

    #[test]
    fn сокращение_с_точкой_читается() {
        let line = line(&["(рис.", "1)"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Figure);
        assert_eq!(found[0].number, "1");
    }

    #[test]
    fn слитное_написание_читается() {
        let line = line(&["Рис.1,", "2.", "Слабость", "мышц"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Figure);
        assert_eq!(found[0].number, "1");
    }

    #[test]
    fn слитная_подпись_считается_целью() {
        let heading = line(&["Рис.1,", "2.", "Слабость", "передних", "зубчатых", "мышц,"]);
        let found = heading_of(&heading).expect("цель");
        assert_eq!(found.kind, MentionKind::Figure);
        assert_eq!(found.number, "1");
    }

    #[test]
    fn два_рисунка_подряд_дают_цель() {
        let heading = line(&["Fig.", "1,", "2.", "Weakness", "of", "serratus"]);
        let found = heading_of(&heading).expect("цель");
        assert_eq!(found.kind, MentionKind::Figure);
        assert_eq!(found.number, "1");
    }

    #[test]
    fn номер_со_знаком_читается() {        let line = line(&["Приложение", "№", "1", "к", "приказу"]);
        let found = parse_line(&line);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, MentionKind::Appendix);
        assert_eq!(found[0].number, "1");
    }

    #[test]
    fn строка_из_одного_заголовка_считается_целью() {
        let heading = line(&["Приложение", "№", "1"]);
        let found = heading_of(&heading).expect("цель");
        assert_eq!(found.kind, MentionKind::Appendix);
        assert_eq!(found.number, "1");
    }

    #[test]
    fn блок_рисунка_короткий_а_блок_таблицы_длинный() {        // Десять строк под заголовком: для рисунка берём восемь, для таблицы —
        // все десять.
        let mut lines: Vec<TextLineBox> = Vec::new();
        for index in 0..11 {
            let mut item = line(&["Body", "text"]);
            item.top = index as f32 * 12.0;
            item.height = 10.0;
            lines.push(item);
        }
        let figure = block_bottom(&lines, 0, 0.0, 500.0, MentionKind::Figure);
        let table = block_bottom(&lines, 0, 0.0, 500.0, MentionKind::Table);
        assert!(figure < table, "подпись рисунка должна быть короче таблицы");
    }
}
