//! Страница PDF в Markdown.
//!
//! ## Зачем
//!
//! Markdown-экспорт отдаёт документ человеку или модели. По разметке видно,
//! где заголовок, где список, где таблица, а где ссылка; в плоском тексте всё
//! это теряется, и таблица читается как набор случайных строк.
//!
//! ## Откуда берутся сведения
//!
//! * **Заголовки** — по кеглю строки относительно основного текста документа.
//!   Опорой служит медиана, а не среднее: одна крупная титульная строка иначе
//!   «съела» бы распознавание заголовков по всему документу.
//! * **Списки** — по маркеру в начале строки. Настоящие маркеры («•», «·»)
//!   принимаются всегда, а тире и звёздочка — только когда рядом есть другая
//!   строка списка: иначе «— Вступление» превратилось бы в пункт списка.
//! * **Ссылки** — по рамкам аннотаций /Link и по адресам, набранным в тексте.
//!   Ссылка на страницу этого же документа становится якорем #page-N.
//! * **Таблицы** — разбором из модуля tables, тем же, что у инструмента
//!   «Извлечь таблицы», но на уже извлечённых строках: документ второй раз
//!   открывать не нужно.
//! * **Полужирный и курсив** — по шрифту знака: у PDFium это имя шрифта
//!   («-Bold», «-Oblique») и флаги его дескриптора. Начертание собирается
//!   только для этого экспорта: читать шрифт каждого знака дороже, чем читать
//!   сам текст.

use crate::ops::info::{TextLine, Word, STYLE_BOLD, STYLE_ITALIC};
use crate::ops::links::LinkTarget;
use crate::ops::tables::ExtractedTable;
use crate::pdfdoc::Rect;

/// Ссылка страницы в координатах страницы.
#[derive(Debug, Clone)]
pub struct PageLink {
    pub rect: Rect,
    pub target: LinkTarget,
}

/// Разобранная страница — всё, что нужно для её Markdown.
pub struct PageContent {
    /// Номер страницы — с единицы.
    pub number: u32,
    pub lines: Vec<TextLine>,
    pub links: Vec<PageLink>,
    pub tables: Vec<ExtractedTable>,
}

// ---------------------------------------------------------------------------
// Маркеры списков
// ---------------------------------------------------------------------------

/// Настоящие маркеры точки: их ставят в списках, и в обычном тексте они не
/// встречаются.
const BULLET_GLYPHS: &[char] = &['\u{2022}', '\u{00b7}', '\u{25e6}', '\u{25aa}', '\u{25a0}', '\u{2023}', '\u{2043}', '\u{2219}'];

/// Маркеры-тире и звёздочка: с ними нужна осторожность, см. split_list_marker.
const DASH_LIKE: &[char] = &['-', '\u{2013}', '\u{2014}', '*'];

/// Маркер пункта списка.
struct Marker {
    /// Маркер в виде Markdown: «-» для точки, «1.» для номера.
    text: String,
    /// Длина маркера в символах: столько надо снять с начала текста.
    len: usize,
    /// Левый край текста пункта — по нему узнаётся продолжение пункта.
    text_x: f32,
}

/// Разбирает маркер в начале строки.
///
/// Возвращает None, если это не маркер. Тире и звёздочка принимаются только
/// рядом с другой строкой списка: одиночное «— Вступление» — это обычный
/// текст, и превращать его в пункт списка нельзя.
fn split_list_marker(
    line: &TextLine,
    index: usize,
    lines: &[TextLine],
    item_open: bool,
) -> Option<Marker> {
    let plain = line.text();
    let head: String = plain.chars().take(24).collect();
    let (marker_len, marker, dash_like) = detect_marker(&head)?;

    if dash_like && !item_open && !next_is_dash_bullet(lines, index) {
        return None;
    }

    // За маркером должен идти текст: иначе это не пункт списка.
    let rest: String = plain.chars().skip(marker_len).collect();
    if rest.trim().is_empty() {
        return None;
    }

    Some(Marker {
        text: marker,
        len: marker_len,
        text_x: text_x_after(line, marker_len),
    })
}

/// Маркер в начале строки: длина в символах, сам маркер и признак «тире».
fn detect_marker(head: &str) -> Option<(usize, String, bool)> {
    let trimmed = head.trim_start();
    let offset = head.chars().count() - trimmed.chars().count();
    let mut chars = trimmed.chars();
    let first = chars.next()?;

    if BULLET_GLYPHS.contains(&first) {
        return Some((offset + 1, "-".to_string(), false));
    }

    if DASH_LIKE.contains(&first) {
        // После тире должен идти пробел: «— Текст» — маркер, «—Текст» — нет.
        let rest: String = trimmed.chars().skip(1).collect();
        if rest.is_empty() || !rest.starts_with(' ') {
            return None;
        }
        return Some((offset + 1, "-".to_string(), true));
    }

    // Нумерованный пункт: цифры и точка или скобка.
    let digits: String = trimmed.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > 3 {
        return None;
    }
    let after = trimmed.chars().nth(digits.len())?;
    if after != '.' && after != ')' {
        return None;
    }
    let rest: String = trimmed.chars().skip(digits.len() + 1).collect();
    // «3.5» — это число, а не пункт списка.
    if rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    if !rest.is_empty() && !rest.starts_with(' ') {
        return None;
    }
    let marker = format!("{digits}{after}");
    Some((offset + marker.chars().count(), marker, false))
}

/// Следующая строка — тоже пункт с тире? Тогда одиночное «— » в списке.
fn next_is_dash_bullet(lines: &[TextLine], index: usize) -> bool {
    let Some(next) = lines.get(index + 1) else {
        return false;
    };
    let head: String = next.text().chars().take(24).collect();
    matches!(detect_marker(&head), Some((_, _, true)))
}

/// Левый край текста после маркера — по нему узнаётся продолжение пункта.
///
/// Маркер может кончиться посреди слова («1.Пункт»), поэтому край считается
/// по доле слова, а не по границе.
fn text_x_after(line: &TextLine, marker_len: usize) -> f32 {
    let mut consumed = 0usize;
    for word in &line.words {
        let len = word.text.chars().count();
        if consumed >= marker_len {
            return word.rect.x0;
        }
        if consumed + len >= marker_len {
            let share = (marker_len - consumed) as f32 / len.max(1) as f32;
            return word.rect.x0 + word.rect.width() * share;
        }
        consumed += len;
    }
    line.rect.x1
}
// ---------------------------------------------------------------------------
// Текст строки
// ---------------------------------------------------------------------------

/// Часть строки: текст слова, адрес ссылки и признаки начертания.
struct Part {
    text: String,
    uri: Option<String>,
    style: u8,
}

/// Текст строки с разметкой ссылок и начертания.
///
/// Подряд идущие слова одной ссылки собираются в одну ссылку, а не в
/// ссылку на каждое слово: иначе адрес размножился бы по строке.
fn line_text(line: &TextLine, links: &[PageLink]) -> String {
    let parts: Vec<Part> = line
        .words
        .iter()
        .map(|word| Part {
            text: word.text.clone(),
            uri: link_uri(word, links),
            style: word.style,
        })
        .collect();
    join_parts(&parts)
}

/// Текст пункта списка: без маркера, но с разметкой ссылок.
///
/// Маркер вырезается посимвольно: он может кончиться посреди слова
/// («•Товар»), и тогда остаток слова надо сохранить.
fn item_text(line: &TextLine, links: &[PageLink], skip: usize) -> String {
    let mut left = skip;
    let mut parts: Vec<Part> = Vec::new();
    for word in &line.words {
        let len = word.text.chars().count();
        let text = if left == 0 {
            word.text.clone()
        } else if left >= len {
            left -= len;
            String::new()
        } else {
            let rest: String = word.text.chars().skip(left).collect();
            left = 0;
            rest
        };
        if text.is_empty() {
            continue;
        }
        parts.push(Part {
            text,
            uri: link_uri(word, links),
            style: word.style,
        });
    }
    join_parts(&parts)
}

/// Склеивает слова в строку, а слова одной ссылки и одного начертания — в
/// одну ссылку и один кусок разметки.
fn join_parts(parts: &[Part]) -> String {
    let mut out = String::new();
    let mut index = 0;
    while index < parts.len() {
        let uri = parts[index].uri.clone();
        let style = parts[index].style;
        let mut text = String::new();
        let mut cursor = index;
        while cursor < parts.len() && parts[cursor].uri == uri && parts[cursor].style == style {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&parts[cursor].text);
            cursor += 1;
        }
        let marked = apply_style(&text, style);
        match uri {
            Some(ref address) => {
                out.push('[');
                out.push_str(&escape_label(&marked));
                out.push_str("](");
                out.push_str(&escape_address(address));
                out.push(')');
            }
            None => out.push_str(&marked),
        }
        if cursor < parts.len() {
            out.push(' ');
        }
        index = cursor;
    }
    out
}

/// Накрывает текст знаками начертания: `**жирный**`, `*курсив*`.
fn apply_style(text: &str, style: u8) -> String {
    match (style & STYLE_BOLD != 0, style & STYLE_ITALIC != 0) {
        (true, true) => format!("***{text}***"),
        (true, false) => format!("**{text}**"),
        (false, true) => format!("*{text}*"),
        (false, false) => text.to_string(),
    }
}

/// Адрес, в который попал текст слова.
fn link_uri(word: &Word, links: &[PageLink]) -> Option<String> {
    let cx = (word.rect.x0 + word.rect.x1) / 2.0;
    let cy = (word.rect.y0 + word.rect.y1) / 2.0;
    for link in links {
        let rect = link.rect;
        if rect.x0 <= cx && cx <= rect.x1 && rect.y0 <= cy && cy <= rect.y1 {
            return Some(match &link.target {
                LinkTarget::Uri { uri } => uri.clone(),
                LinkTarget::Page { page, .. } => format!("#page-{page}"),
            });
        }
    }
    None
}

/// Квадратные скобки в тексте ссылки мешают разметке — их надо скрыть.
fn escape_label(text: &str) -> String {
    text.replace('[', "\\[").replace(']', "\\]")
}

/// Адрес с пробелами или скобками ломает ссылку — его берут в угловые скобки.
fn escape_address(uri: &str) -> String {
    if uri.contains(' ') || uri.contains(')') || uri.contains('(') {
        format!("<{uri}>")
    } else {
        uri.to_string()
    }
}

// ---------------------------------------------------------------------------
// Таблицы
// ---------------------------------------------------------------------------

/// Насколько уверенно разобрана таблица, чтобы поверить ей.
///
/// Разбор страниц ищет таблицы и в обычном тексте: у абзаца с широкими
/// пробелами тоже есть «просветы». Такая находка уверенности не имеет и в
/// Markdown попадать не должна — иначе вместо абзаца человек получит пустую
/// таблицу. Нарисованная сетка уверенности всегда имеет: каркасный метод
/// начинает с 0,7.
const TABLE_CONFIDENCE: f32 = 0.5;

/// Таблица в разметке Markdown: колонки и строки через вертикальную черту.
fn render_table(table: &ExtractedTable) -> String {
    let mut out = String::new();
    out.push('|');
    for header in &table.headers {
        out.push(' ');
        out.push_str(&escape_cell(header));
        out.push_str(" |");
    }
    out.push('\n');
    out.push('|');
    for _ in &table.headers {
        out.push_str(" --- |");
    }
    out.push('\n');
    for row in &table.rows {
        out.push('|');
        for cell in row {
            out.push(' ');
            out.push_str(&escape_cell(cell));
            out.push_str(" |");
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

/// Вертикальная черта в ячейке разорвала бы таблицу.
fn escape_cell(text: &str) -> String {
    text.replace('|', "\\|")
        .replace('\n', " ")
        .replace('\r', " ")
        .trim()
        .to_string()
}

/// Какие строки страницы принадлежат таблицам.
///
/// Возвращает по строке — номер таблицы, которой она принадлежит, и по
/// таблице — номер первой её строки: таблица встаёт на место, где стояла её
/// первая строка.
fn table_membership(page: &PageContent) -> (Vec<Option<usize>>, Vec<Option<usize>>) {
    let mut owner: Vec<Option<usize>> = vec![None; page.lines.len()];
    let mut first: Vec<Option<usize>> = vec![None; page.tables.len()];
    for (index, table) in page.tables.iter().enumerate() {
        if table.confidence < TABLE_CONFIDENCE {
            continue;
        }
        let area = table.rect.to_rect();
        for (line_index, line) in page.lines.iter().enumerate() {
            if owner[line_index].is_some() {
                continue;
            }
            if !overlaps(line.rect, area) {
                continue;
            }
            owner[line_index] = Some(index);
            if first[index].is_none() {
                first[index] = Some(line_index);
            }
        }
    }
    (owner, first)
}

/// Пересекаются ли прямоугольники.
fn overlaps(a: Rect, b: Rect) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

// ---------------------------------------------------------------------------
// Кегль и заголовки
// ---------------------------------------------------------------------------

/// Основной кегль документа: медиана по всем строкам.
///
/// Медиана, а не среднее, потому что одна страница с крупным титулом сдвинула
/// бы среднее и «съела» распознавание заголовков во всём остальном тексте.
fn body_font_size(pages: &[PageContent]) -> f32 {
    let sizes: Vec<f32> = pages
        .iter()
        .flat_map(|page| page.lines.iter())
        .flat_map(|line| line.words.iter().map(|w| w.font_size))
        .collect();
    body_font_size_of(&sizes)
}

/// Основной кегль по списку размеров: медиана.
///
/// Формула общая для всех, кто ищет заголовки по кеглю, — и для Markdown, и
/// для экспорта в Word: пороги должны быть одни и те же, иначе один и тот же
/// документ получал бы разные заголовки в разных форматах.
pub fn body_font_size_of(sizes: &[f32]) -> f32 {
    if sizes.is_empty() {
        return 11.0;
    }
    let mut sorted = sizes.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    sorted[sorted.len() / 2]
}

/// Кегль строки: наибольший из её слов — заголовок набран одним кеглем.
pub fn line_font_size(line: &TextLine) -> f32 {
    line.words
        .iter()
        .map(|w| w.font_size)
        .fold(0.0f32, f32::max)
}

/// Уровень заголовка по отношению кегля строки к основному тексту.
pub fn heading_level(size: f32, body: f32) -> Option<u8> {
    let ratio = size / body.max(1.0);
    if ratio >= 1.8 {
        Some(1)
    } else if ratio >= 1.45 {
        Some(2)
    } else if ratio >= 1.2 {
        Some(3)
    } else {
        None
    }
}
// ---------------------------------------------------------------------------
// Блоки страницы
// ---------------------------------------------------------------------------

/// Блок разобранной страницы.
enum Block {
    Heading(u8, String),
    ListItem(String, String),
    Paragraph(String),
    Table(String),
}

impl Block {
    fn render(&self) -> String {
        match self {
            Block::Heading(level, text) => format!("{} {}", "#".repeat(*level as usize), text),
            Block::ListItem(marker, text) => format!("{marker} {text}"),
            Block::Paragraph(text) => text.clone(),
            Block::Table(text) => text.clone(),
        }
    }
}

/// Разбирает страницу на блоки.
fn page_blocks(page: &PageContent, body: f32) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut paragraph = String::new();
    // Текущий пункт списка: маркер, текст и левый край текста.
    let mut item: Option<(String, String, f32)> = None;

    let (owner, table_first) = table_membership(page);

    for (index, line) in page.lines.iter().enumerate() {
        // Строка таблицы в обычный текст не идёт: её место занимает сама
        // таблица, поставленная на место первой её строки.
        if let Some(table_index) = owner[index] {
            if table_first[table_index] == Some(index) {
                flush_paragraph(&mut paragraph, &mut blocks);
                flush_item(&mut item, &mut blocks);
                blocks.push(Block::Table(render_table(&page.tables[table_index])));
            }
            continue;
        }

        let plain = line.text();
        let trimmed = plain.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Текст с разметкой ссылок: она нужна и в заголовке, и в пункте
        // списка, и в абзаце.
        let markup = line_text(line, &page.links);
        let markup_trimmed = markup.trim();

        if let Some(level) = heading_level(line_font_size(line), body) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_item(&mut item, &mut blocks);
            blocks.push(Block::Heading(level, markup_trimmed.to_string()));
            continue;
        }

        if let Some(marker) = split_list_marker(line, index, &page.lines, item.is_some()) {
            flush_paragraph(&mut paragraph, &mut blocks);
            flush_item(&mut item, &mut blocks);
            let text = item_text(line, &page.links, marker.len);
            item = Some((marker.text, text.trim().to_string(), marker.text_x));
            continue;
        }

        // Продолжение пункта списка: строка начинается с текста пункта, а не с
        // левого края полосы.
        if let Some((_, _, text_x)) = item.as_ref() {
            if line.rect.x0 >= *text_x - 3.0 {
                if let Some((_, text, _)) = item.as_mut() {
                    text.push(' ');
                    text.push_str(markup_trimmed);
                }
                continue;
            }
        }

        flush_item(&mut item, &mut blocks);

        // Строка, оканчивающаяся дефисом, — перенос слова.
        if let Some(stripped) = paragraph.strip_suffix('-') {
            paragraph = stripped.to_string();
            paragraph.push_str(markup_trimmed);
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(markup_trimmed);
        }
        // Точка в конце строки почти всегда означает конец абзаца.
        if trimmed.ends_with(['.', '!', '?', ':']) && trimmed.len() > 40 {
            flush_paragraph(&mut paragraph, &mut blocks);
        }
    }

    flush_paragraph(&mut paragraph, &mut blocks);
    flush_item(&mut item, &mut blocks);
    blocks
}
/// Закрывает абзац, если он непуст.
fn flush_paragraph(paragraph: &mut String, blocks: &mut Vec<Block>) {
    let trimmed = paragraph.trim();
    if !trimmed.is_empty() {
        blocks.push(Block::Paragraph(trimmed.to_string()));
    }
    paragraph.clear();
}

/// Закрывает пункт списка, если он непуст.
fn flush_item(item: &mut Option<(String, String, f32)>, blocks: &mut Vec<Block>) {
    if let Some((marker, text, _)) = item.take() {
        let text = text.trim().to_string();
        if !text.is_empty() {
            blocks.push(Block::ListItem(marker, text));
        }
    }
}

// ---------------------------------------------------------------------------
// Документ
// ---------------------------------------------------------------------------

/// Собирает Markdown всего документа.
///
/// Страницы приходят уже разобранными: PageContent несёт строки, рамки
/// ссылок и найденные таблицы.
pub fn render_document(pages: &[PageContent]) -> String {
    let body = body_font_size(pages);
    // Якоря нужны, только если в документе есть ссылки на его же страницы:
    // иначе это лишние строки в каждом разрыве.
    let internal = pages
        .iter()
        .flat_map(|page| page.links.iter())
        .any(|link| matches!(link.target, LinkTarget::Page { .. }));

    let mut out = String::new();
    for (index, page) in pages.iter().enumerate() {
        if index > 0 {
            out.push_str("\n---\n\n");
        }
        if internal {
            let anchor = format!("<a id=\"page-{}\"></a>", page.number);
            out.push_str(&anchor);
            out.push_str("\n\n");
        }
        for block in page_blocks(page, body) {
            out.push_str(&block.render());
            out.push_str("\n\n");
        }
    }
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::info::Word;
    use crate::ops::tables::{ColumnKind, ColumnMeta};
    use crate::ops::BoxRect;

    /// Строка из одного слова: рамка по ширине текста.
    fn line(x: f32, y: f32, size: f32, text: &str) -> TextLine {
        styled_line(x, y, size, text, 0)
    }

    /// Строка из одного слова с начертанием.
    fn styled_line(x: f32, y: f32, size: f32, text: &str, style: u8) -> TextLine {
        let width = text.chars().count() as f32 * size * 0.5;
        let rect = Rect::new(x, y, x + width, y + size);
        TextLine {
            words: vec![Word {
                text: text.to_string(),
                rect,
                ink_rect: None,
                font_size: size,
                style,
                first_index: 0,
                last_index: 0,
            }],
            rect,
        }
    }

    /// Строка из нескольких слов с начертаниями.
    fn words_line(y: f32, size: f32, words: &[(&str, u8)]) -> TextLine {
        let mut x = 50.0;
        let mut built: Vec<Word> = Vec::new();
        for (text, style) in words {
            let width = text.chars().count() as f32 * size * 0.5;
            let rect = Rect::new(x, y, x + width, y + size);
            built.push(Word {
                text: (*text).to_string(),
                rect,
                ink_rect: None,
                font_size: size,
                style: *style,
                first_index: 0,
                last_index: 0,
            });
            x += width + 5.0;
        }
        let rect = built
            .first()
            .map(|word| word.rect)
            .unwrap_or(Rect::new(50.0, y, 50.0, y));
        TextLine { words: built, rect }
    }

    /// Страница из готовых строк.
    fn page(lines: Vec<TextLine>) -> PageContent {
        PageContent {
            number: 1,
            lines,
            links: Vec::new(),
            tables: Vec::new(),
        }
    }

    /// Таблица из двух столбцов — как её вернул бы разбор страницы.
    fn table(rows: Vec<Vec<&str>>, headers: Vec<&str>) -> ExtractedTable {
        ExtractedTable {
            page: 1,
            rect: BoxRect {
                x: 50.0,
                y: 100.0,
                width: 300.0,
                height: 80.0,
            },
            method: "stream".to_string(),
            columns: headers
                .iter()
                .enumerate()
                .map(|(index, header)| ColumnMeta {
                    index,
                    header: header.to_string(),
                    kind: ColumnKind::Text,
                    fill_ratio: 1.0,
                })
                .collect(),
            headers: headers.iter().map(|h| h.to_string()).collect(),
            rows: rows
                .iter()
                .map(|row| row.iter().map(|cell| cell.to_string()).collect())
                .collect(),
            numeric: Vec::new(),
            confidence: 0.9,
            min_columns: 2,
            min_rows: 2,
        }
    }

    /// Три строки основного текста: медиана кегля должна ими и быть.
    fn body_lines() -> Vec<TextLine> {
        vec![
            line(50.0, 700.0, 11.0, "Первый абзац текста."),
            line(50.0, 680.0, 11.0, "Второй абзац текста."),
            line(50.0, 660.0, 11.0, "Третий абзац текста."),
        ]
    }

    #[test]
    fn a_bigger_line_becomes_a_heading() {
        let mut lines = body_lines();
        lines.push(line(50.0, 720.0, 22.0, "Раздел"));
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("# Раздел"), "{}", markdown);
    }

    #[test]
    fn bullets_become_a_list() {
        let lines = vec![
            line(50.0, 700.0, 11.0, "• Первый пункт"),
            line(50.0, 680.0, 11.0, "• Второй пункт"),
        ];
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("- Первый пункт"), "{}", markdown);
        assert!(markdown.contains("- Второй пункт"), "{}", markdown);
    }

    #[test]
    fn a_lone_dash_stays_a_paragraph() {
        let lines = vec![line(50.0, 700.0, 11.0, "— Вступление к договору")];
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("— Вступление к договору"), "{}", markdown);
        assert!(!markdown.contains("- Вступление"), "{}", markdown);
    }

    #[test]
    fn two_dashes_make_a_list() {
        let lines = vec![
            line(50.0, 700.0, 11.0, "— Первый пункт"),
            line(50.0, 680.0, 11.0, "— Второй пункт"),
        ];
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("- Первый пункт"), "{}", markdown);
        assert!(markdown.contains("- Второй пункт"), "{}", markdown);
    }

    #[test]
    fn numbered_items_keep_their_numbers() {
        let lines = vec![
            line(50.0, 700.0, 11.0, "1. Первый пункт"),
            line(50.0, 680.0, 11.0, "2. Второй пункт"),
        ];
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("1. Первый пункт"), "{}", markdown);
        assert!(markdown.contains("2. Второй пункт"), "{}", markdown);
    }

    #[test]
    fn a_number_is_not_a_list_item() {
        let lines = vec![line(50.0, 700.0, 11.0, "3.5 градуса по шкале")];
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("3.5 градуса по шкале"), "{}", markdown);
        assert!(!markdown.contains("3. градуса"), "{}", markdown);
    }

    #[test]
    fn bold_and_italic_get_their_marks() {
        let lines = vec![words_line(
            700.0,
            11.0,
            &[
                ("Обычный", 0),
                ("жирный", STYLE_BOLD),
                ("курсив", STYLE_ITALIC),
                ("и то и другое", STYLE_BOLD | STYLE_ITALIC),
            ],
        )];
        let markdown = render_document(&[page(lines)]);
        assert!(
            markdown.contains("Обычный **жирный** *курсив* ***и то и другое***"),
            "{}",
            markdown
        );
    }

    #[test]
    fn a_link_becomes_markdown() {
        let mut content = page(vec![line(50.0, 700.0, 11.0, "сайт")]);
        content.links.push(PageLink {
            rect: Rect::new(40.0, 690.0, 120.0, 715.0),
            target: LinkTarget::Uri {
                uri: "https://example.com".to_string(),
            },
        });
        let markdown = render_document(&[content]);
        assert!(
            markdown.contains("[сайт](https://example.com)"),
            "{}",
            markdown
        );
    }

    #[test]
    fn a_table_becomes_pipes_and_leaves_the_text() {
        let mut content = page(vec![
            line(60.0, 150.0, 11.0, "Гвозди 200"),
            line(60.0, 130.0, 11.0, "Доска 75"),
            line(50.0, 600.0, 11.0, "Вне таблицы"),
        ]);
        content.tables.push(table(
            vec![vec!["Гвозди", "200"], vec!["Доска", "75"]],
            vec!["Товар", "Кол-во"],
        ));
        let markdown = render_document(&[content]);
        assert!(markdown.contains("| Товар | Кол-во |"), "{}", markdown);
        assert!(markdown.contains("| --- | --- |"), "{}", markdown);
        assert!(markdown.contains("| Гвозди | 200 |"), "{}", markdown);
        // Строки таблицы не дублируются обычным текстом.
        assert!(!markdown.contains("Гвозди 200"), "{}", markdown);
        assert!(markdown.contains("Вне таблицы"), "{}", markdown);
    }

    #[test]
    fn an_internal_link_points_to_an_anchor() {
        let mut first = page(vec![line(50.0, 700.0, 11.0, "Первая страница")]);
        first.number = 1;
        let mut second = page(vec![line(50.0, 700.0, 11.0, "в начало")]);
        second.number = 2;
        second.links.push(PageLink {
            rect: Rect::new(40.0, 690.0, 120.0, 715.0),
            target: LinkTarget::Page { page: 1, top: None },
        });
        let markdown = render_document(&[first, second]);
        assert!(markdown.contains("[в начало](#page-1)"), "{}", markdown);
        assert!(markdown.contains("<a id=\"page-1\"></a>"), "{}", markdown);
    }

    #[test]
    fn a_hyphenated_word_is_joined() {
        let lines = vec![
            line(50.0, 700.0, 11.0, "сло-"),
            line(50.0, 680.0, 11.0, "во"),
        ];
        let markdown = render_document(&[page(lines)]);
        assert!(markdown.contains("слово"), "{}", markdown);
    }

    #[test]
    fn pages_are_separated_by_a_rule() {
        let mut first = page(vec![line(50.0, 700.0, 11.0, "Первая")]);
        first.number = 1;
        let mut second = page(vec![line(50.0, 700.0, 11.0, "Вторая")]);
        second.number = 2;
        let markdown = render_document(&[first, second]);
        assert!(markdown.contains("\n---\n"), "{}", markdown);
    }
}
