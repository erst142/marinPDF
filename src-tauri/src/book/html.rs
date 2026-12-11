//! Разбор HTML и XHTML в блоки книги.
//!
//! Книги приходят в HTML: главы EPUB — это XHTML, тело MOBI — HTML с
//! тегами KindleGen. Разбирать это полноценным парсером не нужно: движок
//! вёрстки всё равно рисует абзацы и картинки, а не страницы как в браузере.
//! Поэтому здесь — разборщик тегов, который вытаскивает структуру: абзацы,
//! заголовки, цитаты, картинки и начертание текста.
//!
//! Важно: разборщик ничего не исполняет и ничего не подгружает. Скрипты,
//! стили и iframe пропускаются целиком. Книга — это чужой файл, и его
//! содержимое не должно влиять на приложение (см. CVE-2026-82642: в ридере
//! на Tauri зловредный EPUB дошёл до `__TAURI_INTERNALS__` через `iframe`
//! с `srcdoc`).

use super::model::{Block, MediaKind};
use super::text::Text;

/// Откуда взялась картинка.
///
/// В EPUB картинка лежит в архиве и адсуется именем файла, в MOBI — отдельной
/// записью книги, и в разметке стоит её номер: `<img recindex="00012">`.
#[derive(Debug, Clone, Copy)]
pub enum ImageRef<'a> {
    /// Адрес внутри книги: `src="images/1.png"`.
    Src(&'a str),
    /// Номер записи-картинки в книге, с единицы: `recindex="00012"`.
    RecIndex(u32),
    /// Иллюстрация SVG целиком в разметке: `<svg>…</svg>`.
    ///
    /// PDF такой картинки не понимает — её надо нарисовать (см.
    /// [`super::svg`]).
    Svg(&'a str),
    /// Картинка по чужому адресу: `src="http://example.org/fig.png"`.
    ///
    /// Сеть не трогается: адрес либо уже лежит в кэше, либо книга идёт без
    /// этой картинки (см. [`super::external`]).
    External(&'a str),
}

/// Что собираем сейчас: абзац, заголовок или цитату.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Paragraph,
    Heading(u8),
    Quote,
}

/// Теги, которые начинают новый абзац.
const PARAGRAPH_TAGS: &[&str] = &[
    "p", "div", "li", "dd", "dt", "td", "th", "tr", "section", "article", "figcaption", "aside",
    "blockquote", "ul", "ol", "table", "body", "html", "center",
];

/// Теги, содержимое которых не является текстом книги.
///
/// `svg` здесь нет: иллюстрация SVG — это картинка, а не текст, и её надо
/// нарисовать (см. [`super::svg`]).
const SKIP_TAGS: &[&str] = &["head", "style", "script", "noscript"];

/// Блочные HTML-теги, на которых обрывается содержимое SVG.
///
/// По правилам HTML5 содержимое «чужого» пространства (SVG) заканчивается на
/// первом блочном HTML-теге: разбор выходит из SVG и продолжает главу как
/// обычный HTML. Список — те блоки, что меняют раскладку текста.
const SVG_BREAKOUT_TAGS: &[&str] = &[
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "table", "ul", "ol",
    "blockquote",
];

/// Замечание о незакрытой иллюстрации, у которой нашёлся следующий блок.
const UNCLOSED_SVG: &str =
    "Незакрытая иллюстрация SVG: разбор главы продолжен с ближайшего блока, \
     часть оформления могла потеряться.";

/// Замечание о незакрытой иллюстрации, до которой блоков не осталось.
const UNCLOSED_SVG_TAIL: &str =
    "Незакрытая иллюстрация SVG: глава закончилась внутри неё, хвост главы не разобран.";

/// Медиа, найденное в разметке: из него получится карточка в книге.
struct MediaDraft {
    kind: MediaKind,
    /// Внешний адрес: на него указывает QR-код карточки.
    url: Option<String>,
    /// Имя файла внутри книги.
    name: Option<String>,
    /// Подпись из разметки.
    title: Option<String>,
}

impl MediaDraft {
    /// Адрес медиа: внешний — в QR-код, внутренний — именем файла.
    ///
    /// Файл внутри книги ищем по имени: адрес в разметке относителен к главе
    /// (`../audio/track.mp3`), а в архиве путь один.
    fn set_source(&mut self, src: &str, media_file: &dyn Fn(&str) -> Option<String>) {
        let src = src.trim();
        if src.is_empty() {
            return;
        }
        if super::external::is_external(src) {
            self.url = Some(src.to_string());
            return;
        }
        self.name = media_file(src).or_else(|| Some(last_segment(src)));
    }

    /// Карточка, которая встанет на место медиа.
    fn into_block(self) -> Block {
        Block::Media {
            kind: self.kind,
            url: self.url,
            name: self.name,
            title: self.title,
        }
    }
}

/// Последний элемент пути: `audio/track.mp3` → `track.mp3`.
fn last_segment(path: &str) -> String {
    let path = path.split(['?', '#']).next().unwrap_or(path);
    path.rsplit('/').next().unwrap_or(path).trim().to_string()
}

/// Разбирает HTML или XHTML в блоки.
///
/// `resolve` отдаёт байты картинки по её ссылке в книге: `None` — картинки
/// нет (не нашлась в архиве или формат не поддержан), и она просто не
/// попадёт в книгу.
pub fn parse(source: &str, resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>) -> Vec<Block> {
    parse_with_notes(source, resolve).0
}

/// Разбирает HTML или XHTML и собирает замечания к разбору.
///
/// Замечание — это то, что разбор заметил, но поправить не смог: например,
/// незакрытую иллюстрацию SVG. Книга при этом собирается как обычно, а человек
/// знает, что часть оформления могла потеряться.
pub fn parse_with_notes(
    source: &str,
    resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>,
) -> (Vec<Block>, Vec<String>) {
    let mut notes = Vec::new();
    let blocks = parse_inner(source, resolve, &|_| None, &mut notes);
    (blocks, notes)
}

/// Разбирает HTML или XHTML, зная ещё и про файлы медиа.
///
/// `media_file` говорит, есть ли такой файл внутри книги, и как он зовётся:
/// медиа в PDF не воспроизводится, и на его месте рисуется карточка — с
/// QR-кодом, если адрес внешний, и с именем файла, если файл лежит рядом с
/// текстом.
pub fn parse_with_media(
    source: &str,
    resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>,
    media_file: &dyn Fn(&str) -> Option<String>,
) -> Vec<Block> {
    parse_with_media_and_notes(source, resolve, media_file).0
}

/// То же, что [`parse_with_media`], но с замечаниями к разбору.
pub fn parse_with_media_and_notes(
    source: &str,
    resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>,
    media_file: &dyn Fn(&str) -> Option<String>,
) -> (Vec<Block>, Vec<String>) {
    let mut notes = Vec::new();
    let blocks = parse_inner(source, resolve, media_file, &mut notes);
    (blocks, notes)
}

/// Сам разбор: блоки главы и замечания к разбору.
fn parse_inner(
    source: &str,
    resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>,
    media_file: &dyn Fn(&str) -> Option<String>,
    notes: &mut Vec<String>,
) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut text = Text::new();
    let mut kind = Kind::Paragraph;
    let mut bold = 0usize;
    let mut italic = 0usize;
    // Тег, содержимое которого пропускается целиком: `head`, `script`, `style`.
    let mut skipping: Option<String> = None;
    // Медиа, внутри которого мы сейчас: его карточка появится, когда тег
    // закроется.
    let mut media_draft: Option<MediaDraft> = None;

    let bytes = source.as_bytes();
    let mut index = 0usize;

    while index < bytes.len() {
        if bytes[index] != b'<' {
            let next = source[index..]
                .find('<')
                .map(|at| index + at)
                .unwrap_or(bytes.len());
            if skipping.is_none() {
                // Сущности раскрываем здесь: разборщик не знает про `&nbsp;`
                // и прочие, а набору текста важен уже готовый текст.
                let piece = decode_entities(&source[index..next]);
                text.push(&piece, bold > 0, italic > 0);
            }
            index = next;
            continue;
        }

        // Комментарий: внутри него `>` встречается, поэтому ищем закрывающий
        // маркер целиком, а не первый уголок.
        if source[index..].starts_with("<!--") {
            index = match source[index..].find("-->") {
                Some(at) => index + at + 3,
                None => bytes.len(),
            };
            continue;
        }

        let Some(offset) = source[index..].find('>') else {
            break;
        };
        // Смещение ищем в остатке строки, а режем по всей: иначе кусок
        // обрезается не с того места.
        let close = index + offset;
        let inner = &source[index + 1..close];
        index = close + 1;

        let closing = inner.starts_with('/');
        let inner = inner.trim_start_matches('/');
        let name = tag_name(inner);
        let self_closing = inner.trim_end().ends_with('/');

        // Внутри пропускаемого тега текста нет: он не относится к книге.
        if let Some(tag) = &skipping {
            if closing && name == *tag {
                skipping = None;
                // Медиа закончилось — карточка готова.
                if let Some(draft) = media_draft.take() {
                    blocks.push(draft.into_block());
                }
            } else if name == "source" && !closing {
                // `<source src="…">` внутри `<audio>` или `<video>`: адрес
                // медиа часто лежит не на самом теге.
                if let Some(draft) = media_draft.as_mut() {
                    if draft.url.is_none() && draft.name.is_none() {
                        if let Some(src) = attribute(inner, "src") {
                            draft.set_source(&src, media_file);
                        }
                    }
                }
            }
            continue;
        }

        // Иллюстрация SVG лежит в разметке целиком. PDF её не понимает, так
        // что отдаём рисователю весь элемент и пропускаем содержимое: внутри
        // SVG текста книги нет.
        //
        // Закрывающий тег сюда не попадает: закрытие мы ищем сами и переходим
        // за него целиком.
        if name == "svg" && !closing && !self_closing {
            match source[index..].find("</svg>") {
                Some(end) => {
                    let body = &source[index..index + end];
                    // `inner` — это всё, что между уголками: имя тега и его атрибуты.
                    let markup = format!("<{inner}>{body}</svg>");
                    flush(&mut blocks, &mut text, kind, resolve);
                    if let Some(data) = resolve(ImageRef::Svg(&markup)) {
                        blocks.push(Block::Image { data });
                    }
                    index += end + "</svg>".len();
                }
                None => {
                    // Закрывающего тега нет. Раньше разбор на этом вставал и
                    // молча терял остаток главы — а это целый кусок
                    // текста. По правилам HTML5 содержимое SVG обрывается на
                    // первом блочном HTML-теге: дальше идёт обычный HTML, и его
                    // надо разобрать.
                    let block = block_tag_at(source, index);
                    let body_end = block.unwrap_or(bytes.len() - index);
                    let body = &source[index..index + body_end];
                    let markup = format!("<{inner}>{body}</svg>");
                    flush(&mut blocks, &mut text, kind, resolve);
                    if let Some(data) = resolve(ImageRef::Svg(&markup)) {
                        blocks.push(Block::Image { data });
                    }
                    match block {
                        Some(at) => {
                            notes.push(UNCLOSED_SVG.to_string());
                            index += at;
                        }
                        None => {
                            // Блока не осталось: весь хвост главы — содержимое
                            // иллюстрации, и продолжать разбор нечего.
                            notes.push(UNCLOSED_SVG_TAIL.to_string());
                            index = bytes.len();
                        }
                    }
                }
            }
            continue;
        }

        // Медиа: звук, видео или встроенная страница. В PDF их не показать, и
        // на их месте будет карточка — с QR-кодом на внешний адрес или с
        // именем файла, если файл лежит внутри книги.
        //
        // Содержимое такого тега — не текст книги: пропускаем его целиком.
        // Для `<iframe>` это ещё и вопрос безопасности: его содержимое —
        // чужой документ (см. CVE-2026-82642 в шапке модуля).
        if !closing {
            if let Some(media_kind) = MediaKind::by_tag(&name) {
                flush(&mut blocks, &mut text, kind, resolve);
                let mut draft = MediaDraft {
                    kind: media_kind,
                    url: None,
                    name: None,
                    title: attribute(inner, "title")
                        .or_else(|| attribute(inner, "alt"))
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty()),
                };
                if let Some(src) = attribute(inner, "src") {
                    draft.set_source(&src, media_file);
                }
                let closing_tag = format!("</{name}>");
                if !self_closing && source[index..].contains(&closing_tag.as_str()) {
                    media_draft = Some(draft);
                    skipping = Some(name);
                } else {
                    blocks.push(draft.into_block());
                }
                continue;
            }
        }

        if closing {
            match name.as_str() {
                "b" | "strong" => bold = bold.saturating_sub(1),
                "i" | "em" | "cite" | "var" => italic = italic.saturating_sub(1),
                "br" => {}
                _ => {
                    if PARAGRAPH_TAGS.contains(&name.as_str())
                        || heading_level(&name).is_some()
                    {
                        flush(&mut blocks, &mut text, kind, resolve);
                    }
                }
            }
            continue;
        }

        if SKIP_TAGS.contains(&name.as_str()) && !self_closing {
            // Пропускаем содержимое, только если закрывающий тег есть: в
            // книгах из Internet Archive встречается `<head>` без `</head>`,
            // и тогда пропуском ушёл бы весь текст книги — а книга
            // выглядела бы пустой.
            let closing = format!("</{name}>");
            if source[index..].contains(&closing.as_str()) {
                skipping = Some(name);
            }
            continue;
        }

        match name.as_str() {
            "b" | "strong" => bold += 1,
            "i" | "em" | "cite" | "var" => italic += 1,
            "br" => flush(&mut blocks, &mut text, kind, resolve),
            "hr" => {
                flush(&mut blocks, &mut text, kind, resolve);
                blocks.push(Block::Separator);
            }
            "img" | "image" => {
                flush(&mut blocks, &mut text, kind, resolve);
                if let Some(data) = resolve_image(inner, resolve) {
                    blocks.push(Block::Image { data });
                }
            }
            "blockquote" => {
                flush(&mut blocks, &mut text, kind, resolve);
                kind = Kind::Quote;
            }
            _ => {
                if let Some(level) = heading_level(&name) {
                    flush(&mut blocks, &mut text, kind, resolve);
                    kind = Kind::Heading(level);
                } else if PARAGRAPH_TAGS.contains(&name.as_str()) {
                    flush(&mut blocks, &mut text, kind, resolve);
                    kind = Kind::Paragraph;
                }
            }
        }
    }

    flush(&mut blocks, &mut text, kind, resolve);
    blocks
}

/// Где в разметке начинается первый блочный тег.
///
/// Это граница, на которой содержимое SVG заканчивается: дальше идёт
/// обычный HTML, и его разбор продолжается. Смещение — от `from`.
///
/// Ищем именно имя тега: `<path` — это не `<p`, а `<pre` — тоже не `<p`.
fn block_tag_at(source: &str, from: usize) -> Option<usize> {
    let rest = &source[from..];
    let mut at = 0usize;
    while at < rest.len() {
        let Some(found) = rest[at..].find('<') else {
            return None;
        };
        let start = at + found;
        // Комментарий: теги внутри него не считаются.
        if rest[start..].starts_with("<!--") {
            at = match rest[start..].find("-->") {
                Some(end) => start + end + 3,
                None => return None,
            };
            continue;
        }
        let after = &rest[start + 1..];
        let name_end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(after.len());
        let name = after[..name_end].to_ascii_lowercase();
        if SVG_BREAKOUT_TAGS.contains(&name.as_str()) {
            return Some(start);
        }
        at = start + 1;
    }
    None
}

/// Картинка по её ссылке в разметке.
///
/// Сначала адрес (`src`), потом номер записи (`recindex`) — так пишут
/// старые конвертеры KindleGen, причём верхним регистром.
fn resolve_image(
    tag: &str,
    resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    if let Some(src) = attribute(tag, "src") {
        if !src.is_empty() {
            // Адрес по сети: это отдельный случай, в архиве такой картинки
            // нет, и сеть без согласия человека мы не трогаем.
            if super::external::is_external(&src) {
                return resolve(ImageRef::External(&src));
            }
            return resolve(ImageRef::Src(&src));
        }
    }
    if let Some(index) = attribute(tag, "recindex").and_then(|value| leading_number(&value)) {
        return resolve(ImageRef::RecIndex(index));
    }
    None
}

/// Число из начала строки: `00012` — это двенадцать, а `12/` — это
/// двенадцать с хвостом, который нам не нужен.
fn leading_number(value: &str) -> Option<u32> {
    let digits: String = value.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Имя тега: до пробела, до `>` и до `/`.
fn tag_name(inner: &str) -> String {
    let end = inner
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(inner.len());
    inner[..end].to_ascii_lowercase()
}

/// Уровень заголовка: `h1` — 1, `h6` — 6.
fn heading_level(name: &str) -> Option<u8> {
    let bytes = name.as_bytes();
    if bytes.len() == 2 && bytes[0] == b'h' && bytes[1].is_ascii_digit() {
        Some((bytes[1] - b'0') as u8)
    } else {
        None
    }
}

/// Значение атрибута: `name="value"` или `name=value`.
///
/// Ищем по нижнему регистру — регистр атрибутов не важен, а вот значение
/// берём из оригинала: путь «Images/Page1.PNG», приведённый к нижнему
/// регистру, перестал бы совпадать с тем, что лежит в архиве.
fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut search = 0usize;
    while let Some(at) = lower[search..].find(wanted) {
        let start = search + at;
        let end = start + wanted.len();
        // Перед именем атрибута должен быть пробел: иначе `src` нашлось бы
        // внутри `data-src`.
        let before_ok = start == 0 || lower.as_bytes()[start - 1].is_ascii_whitespace();
        let tail = &lower[end..];
        let after = tail.trim_start();
        if before_ok && after.starts_with('=') {
            // `to_ascii_lowercase` длину не меняет, поэтому смещение от
            // приведённого текста годен и для оригинала. Пропускаем
            // пробелы и сам знак равенства.
            let skipped = tail.len() - after.len();
            let value = tag[end + skipped + 1..].trim_start();
            let quote = value.chars().next()?;
            if quote == '"' || quote == '\'' {
                let rest = &value[quote.len_utf8()..];
                let close = rest.find(quote)?;
                return Some(rest[..close].to_string());
            }
            let stop = value
                .find(|c: char| c.is_whitespace())
                .unwrap_or(value.len());
            return Some(value[..stop].to_string());
        }
        search = end;
    }
    None
}

/// Закрывает текущий абзац и добавляет его в книгу.
fn flush(
    blocks: &mut Vec<Block>,
    text: &mut Text,
    kind: Kind,
    resolve: &dyn Fn(ImageRef<'_>) -> Option<Vec<u8>>,
) {
    // Пробелы по краям абзаца — шум от вёрстки исходника.
    text.trim();
    if text.is_empty() {
        text.take();
        return;
    }
    // Абзац из одних адресов — это не текст, а ссылки. На их месте должна
    // стоять либо сама картинка (если её удалось скачать), либо карточка с
    // QR-кодом и гиперссылкой.
    if let Some(urls) = reference_urls(&text.plain()) {
        text.take();
        for url in urls {
            // Тянуть из сети имеет смысл только файл-картинку. Адрес без
            // расширения — это страница сайта: в PDF она всё равно не ляжет,
            // а скачивание полусотни таких адресов — это минуты ожидания
            // впустую. Такая ссылка остаётся карточкой с QR-кодом.
            if !super::external::looks_like_image(&url) {
                blocks.push(Block::Media {
                    kind: MediaKind::Link,
                    url: Some(url),
                    name: None,
                    title: None,
                });
                continue;
            }
            match resolve(ImageRef::External(&url)) {
                Some(data) => blocks.push(Block::Image { data }),
                None => blocks.push(Block::Media {
                    kind: MediaKind::Link,
                    url: Some(url),
                    name: None,
                    title: None,
                }),
            }
        }
        return;
    }
    let runs = text.take();
    blocks.push(match kind {
        Kind::Heading(level) => Block::Heading { level, runs },
        Kind::Quote => Block::Quote { runs },
        Kind::Paragraph => Block::Paragraph { runs },
    });
}

/// Адреса, которыми состоит целый абзац.
///
/// В книгах встречаются примечания вида «смотри фотографию», где адрес
/// картинки стоит отдельной строкой. Такой абзац — не текст, а ссылка.
///
/// Условие строгое: адресами должен быть весь абзац. Ссылка внутри
/// предложения остаётся текстом: вставить картинку посреди фразы нельзя,
/// а молча выкинуть адрес из текста — тоже.
///
/// Правило одно на оба разборщика: FB2 и HTML отличаются только тем, как
/// приходит текст (см. [`super::text`]).
pub(crate) fn reference_urls(paragraph: &str) -> Option<Vec<String>> {
    let mut urls = Vec::new();
    for word in paragraph.split_whitespace() {
        // Точка в конце адреса — это точка предложения, а не часть адреса.
        let cleaned = word.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'']);
        if !super::external::is_external(cleaned) {
            return None;
        }
        urls.push(cleaned.to_string());
    }
    if urls.is_empty() {
        None
    } else {
        Some(urls)
    }
}

/// Раскрывает HTML-сущности: `&amp;`, `&#8212;` и прочие.
///
/// Модулем FB2 тоже используется: там ссылки на сущности приходят
/// отдельными событиями разборщика.
pub(crate) fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        if end > 12 {
            out.push('&');
            rest = &rest[1..];
            continue;
        }
        let entity = &rest[1..end];
        let replacement = match entity {
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" => Some("'".to_string()),
            "nbsp" => Some("\u{a0}".to_string()),
            "mdash" => Some("—".to_string()),
            "ndash" => Some("–".to_string()),
            "hellip" => Some("…".to_string()),
            "laquo" => Some("«".to_string()),
            "raquo" => Some("»".to_string()),
            "rsquo" => Some("’".to_string()),
            "lsquo" => Some("‘".to_string()),
            "ldquo" => Some("“".to_string()),
            "rdquo" => Some("”".to_string()),
            other => {
                let code = if let Some(hex) = other
                    .strip_prefix("#x")
                    .or_else(|| other.strip_prefix("#X"))
                {
                    u32::from_str_radix(hex, 16).ok()
                } else if let Some(dec) = other.strip_prefix('#') {
                    dec.parse::<u32>().ok()
                } else {
                    None
                };
                code.and_then(char::from_u32).map(|ch| ch.to_string())
            }
        };
        match replacement {
            Some(text) => {
                out.push_str(&text);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Абзац из одного адреса — это ссылка, а не текст: на его месте должна
    /// стоять карточка с QR-кодом.
    #[test]
    fn абзац_из_адреса_даёт_карточку() {
        let html = "<p>Примечание.</p><p>https://example.org/photo-1.jpg</p>";
        let blocks = parse(html, &|_| None);
        assert_eq!(blocks.len(), 2, "примечание и карточка");
        match &blocks[1] {
            Block::Media {
                kind: MediaKind::Link,
                url,
                ..
            } => assert_eq!(url.as_deref(), Some("https://example.org/photo-1.jpg")),
            other => panic!("ожидалась карточка ссылки, а получилось {other:?}"),
        }
    }

    /// Скачанная картинка встаёт в текст: ссылка на картинку — это и есть
    /// просьба показать её, а не показать адрес.
    #[test]
    fn скачанная_картинка_встаёт_в_текст() {
        let html = "<p>https://example.org/photo-1.jpg</p>";
        let blocks = parse(html, &|reference| match reference {
            ImageRef::External(url) if url == "https://example.org/photo-1.jpg" => {
                Some(vec![1, 2, 3])
            }
            _ => None,
        });
        assert_eq!(blocks.len(), 1);
        assert!(matches!(blocks[0], Block::Image { .. }));
    }

    /// Ссылка внутри предложения остаётся текстом: вставить картинку посреди
    /// фразы нельзя, а выкинуть адрес из текста — тоже.
    #[test]
    fn ссылка_внутри_фразы_остаётся_текстом() {
        let html = "<p>Смотри фото: https://example.org/photo-1.jpg</p>";
        let blocks = parse(html, &|_| None);
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            Block::Paragraph { runs } => {
                let text: String = runs.iter().map(|run| run.text.as_str()).collect();
                assert!(text.contains("example.org"), "{text}");
            }
            other => panic!("ожидался абзац, а получилось {other:?}"),
        }
    }

    /// Точка в конце адреса — это точка предложения, а не часть адреса.
    #[test]
    fn точка_в_конце_адреса_не_портит_его() {
        let html = "<p>https://example.org/photo-1.jpg.</p>";
        let blocks = parse(html, &|_| None);
        match &blocks[0] {
            Block::Media { url, .. } => {
                assert_eq!(url.as_deref(), Some("https://example.org/photo-1.jpg"))
            }
            other => panic!("ожидалась карточка ссылки, а получилось {other:?}"),
        }
    }

    /// Страница сайта — не файл: её не качаем, а оставляем карточкой.
    ///
    /// Иначе книга с полусотней ссылок на страницы спрашивала бы о каждой
    /// и ждала ответа сети по каждой.
    #[test]
    fn страница_сайта_даёт_карточку_и_не_просит_скачивать() {
        let asked = std::cell::Cell::new(false);
        let html = "<p>https://example.org/photo-1</p>";
        let blocks = parse(html, &|_| {
            asked.set(true);
            None
        });
        assert!(!asked.get(), "страницу сайта тянуть из сети нельзя");
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            Block::Media { kind, url, .. } => {
                assert_eq!(*kind, MediaKind::Link);
                assert_eq!(url.as_deref(), Some("https://example.org/photo-1"));
            }
            other => panic!("ожидалась карточка ссылки, а получилось {other:?}"),
        }
    }

    #[test]
    fn абзацы_и_заголовки_разбираются_в_блоки() {
        let html = "<h1>Глава</h1><p>Первый <strong>жирный</strong> текст.</p><p>Второй.</p>";
        let blocks = parse(html, &|_| None);
        assert_eq!(blocks.len(), 3);
        match &blocks[0] {
            Block::Heading { level, runs } => {
                assert_eq!(*level, 1);
                assert_eq!(runs[0].text, "Глава");
            }
            other => panic!("ожидался заголовок, получено {other:?}"),
        }
        match &blocks[1] {
            Block::Paragraph { runs } => {
                // Начертание меняется посреди абзаца, поэтому прогонов три:
                // обычный текст, жирный кусок и снова обычный.
                assert_eq!(runs.len(), 3);
                assert_eq!(runs[0].text, "Первый ");
                assert!(runs[1].bold);
                assert_eq!(runs[1].text, "жирный");
                assert!(!runs[2].bold);
                assert_eq!(runs[2].text, " текст.");
            }
            other => panic!("ожидался абзац, получено {other:?}"),
        }
    }

    #[test]
    fn пробел_вокруг_встроенного_тега_не_теряется() {
        // Пробел перед `<strong>` и после `</strong>` — часть предложения:
        // без него слова слиплись бы в «Первыйжирныйтекст».
        let html = "<p>Первый <strong>жирный</strong> текст.</p>";
        let blocks = parse(html, &|_| None);
        match &blocks[0] {
            Block::Paragraph { runs } => {
                let text: String = runs.iter().map(|run| run.text.as_str()).collect();
                assert_eq!(text, "Первый жирный текст.");
            }
            other => panic!("ожидался абзац, получено {other:?}"),
        }
    }

    #[test]
    fn сущности_раскрываются() {
        let html = "<p>Слово &amp; &#8212; тире &laquo;цитата&raquo;</p>";
        let blocks = parse(html, &|_| None);
        match &blocks[0] {
            Block::Paragraph { runs } => {
                assert_eq!(runs[0].text, "Слово & — тире «цитата»");
            }
            other => panic!("ожидался абзац, получено {other:?}"),
        }
    }

    #[test]
    fn скрипты_и_стили_пропускаются() {
        let html = "<head><style>p{color:red}</style></head><body><p>Текст</p></body>";
        let blocks = parse(html, &|_| None);
        assert_eq!(blocks.len(), 1);
        match &blocks[0] {
            Block::Paragraph { runs } => assert_eq!(runs[0].text, "Текст"),
            other => panic!("ожидался абзац, получено {other:?}"),
        }
    }

    /// Книга с `<head>` без закрывающего `</head>`: текст не должен пропасть.
    ///
    /// Такие книги встречаются в Internet Archive — и раньше пропуск
    /// уводил в «пустую» книгу весь текст.
    #[test]
    fn незакрытый_head_не_съедает_текст() {
        let html = "<html><head><guide><reference title=\"Оглавление\" /></guide><body><p>Текст</p></body></html>";
        let blocks = parse(html, &|_| None);
        let text: String = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph { runs } => Some(runs.iter().map(|run| run.text.as_str()).collect::<String>()),
                _ => None,
            })
            .collect();
        assert!(
            text.contains("Текст"),
            "текст книги должен остаться в разборе, а не пропасть: {text:?}"
        );
    }

    #[test]
    fn картинка_берётся_из_резолвера() {
        let html = "<p>До</p><img src=\"pic.jpg\"/><p>После</p>";
        let blocks = parse(html, &|reference| match reference {
            ImageRef::Src(src) if src == "pic.jpg" => Some(vec![1, 2, 3]),
            _ => None,
        });
        assert_eq!(blocks.len(), 3);
        assert!(matches!(blocks[1], Block::Image { .. }));
    }

    /// В MOBI картинка адресуется номером записи: `recindex`.
    #[test]
    fn картинка_берётся_по_номеру_записи() {
        let html = "<p>До</p><img recindex=\"00002\"/><p>После</p>";
        let blocks = parse(html, &|reference| match reference {
            ImageRef::RecIndex(index) if index == 2 => Some(vec![1, 2, 3]),
            _ => None,
        });
        assert_eq!(blocks.len(), 3);
        assert!(matches!(blocks[1], Block::Image { .. }));
    }

    /// Старые конвертеры пишут атрибуты верхним регистром.
    #[test]
    fn регистр_атрибутов_не_важен() {
        let html = "<p>До</p><IMG RECINDEX=\"00002\"/><p>После</p>";
        let blocks = parse(html, &|reference| match reference {
            ImageRef::RecIndex(index) if index == 2 => Some(vec![1, 2, 3]),
            _ => None,
        });
        assert_eq!(blocks.len(), 3);
        assert!(matches!(blocks[1], Block::Image { .. }));
    }

    /// Значение атрибута берётся как есть: путь с заглавными буквами после
    /// приведения к нижнему регистру перестал бы совпадать с архивом.
    #[test]
    fn значение_атрибута_не_меняется_регистром() {
        assert_eq!(
            attribute("img src=\"Images/Page1.PNG\"", "src"),
            Some("Images/Page1.PNG".to_string())
        );
    }

    /// Иллюстрация SVG отдаётся рисователю целиком: с тегом, атрибутами и
    /// содержимым. Текст книги при этом не теряется.
    #[test]
    fn svg_уходит_рисователю_целиком() {
        let html = "<p>До</p><svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"><rect width=\"10\" height=\"10\"/></svg><p>После</p>";
        let seen = std::cell::RefCell::new(String::new());
        let blocks = parse(html, &|reference| match reference {
            ImageRef::Svg(markup) => {
                *seen.borrow_mut() = markup.to_string();
                Some(vec![1, 2, 3])
            }
            _ => None,
        });
        let seen = seen.into_inner();
        assert_eq!(blocks.len(), 3, "абзац, картинка, абзац: {blocks:?}");
        assert!(matches!(blocks[1], Block::Image { .. }));
        assert!(seen.starts_with("<svg "), "разметка должна начаться с тега: {seen:?}");
        assert!(seen.contains("viewBox=\"0 0 10 10\""), "потеряны атрибуты: {seen:?}");
        assert!(seen.contains("<rect"), "потеряно содержимое: {seen:?}");
        assert!(seen.ends_with("</svg>"), "потерян закрывающий тег: {seen:?}");
    }

    /// Закрывающий тег `</svg>` не должен читаться как начало новой
    /// иллюстрации: иначе после первой картинки разбор впадает в бесконечный
    /// поиск следующего `</svg>`.
    #[test]
    fn закрывающий_svg_не_открывает_новой_иллюстрации() {
        let html = "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect/></svg><p>Текст</p>";
        let blocks = parse(html, &|reference| match reference {
            ImageRef::Svg(_) => Some(vec![1, 2, 3]),
            _ => None,
        });
        assert_eq!(blocks.len(), 2, "иллюстрация и абзац: {blocks:?}");
        assert!(matches!(blocks[0], Block::Image { .. }));
        assert!(matches!(blocks[1], Block::Paragraph { .. }));
    }

    #[test]
    fn пустые_абзацы_не_попадают_в_книгу() {
        let html = "<p>   </p><p>\n\n</p><p>Слова</p>";
        let blocks = parse(html, &|_| None);
        assert_eq!(blocks.len(), 1);
    }

    /// Незакрытая иллюстрация не должна ронять остаток главы.
    ///
    /// Раньше на незакрытом `<svg>` разбор вставал и молча терял всё, что
    /// было после него: в книге пропадал целый кусок текста.
    #[test]
    fn незакрытый_svg_не_съедает_остаток_главы() {
        let html = "<p>До</p><svg xmlns=\"http://www.w3.org/2000/svg\"><circle cx=\"5\" cy=\"5\" r=\"4\"/><p>Текст после</p>";
        let (blocks, notes) = parse_with_notes(html, &|_| None);
        let text: String = blocks
            .iter()
            .filter_map(|block| match block {
                Block::Paragraph { runs } => {
                    Some(runs.iter().map(|run| run.text.as_str()).collect::<String>())
                }
                _ => None,
            })
            .collect();
        assert!(
            text.contains("Текст после"),
            "текст после иллюстрации должен остаться в разборе, а не пропасть: {text:?}"
        );
        assert!(
            !notes.is_empty(),
            "о незакрытой иллюстрации должно быть замечание"
        );
    }

    /// Замечание говорит, что именно случилось: иначе в книге с полусотней
    /// глав непонятно, где искать пропавший кусок.
    #[test]
    fn замечание_про_незакрытую_иллюстрацию_понятно() {
        let html = "<svg><circle r=\"1\"/><p>Текст</p>";
        let (_, notes) = parse_with_notes(html, &|_| None);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("SVG"), "{:?}", notes[0]);
    }

    /// У целой главы замечаний нет: иначе список замечаний пустел бы зря.
    #[test]
    fn у_целой_главы_замечаний_нет() {
        let (_, notes) = parse_with_notes("<p>Текст</p><svg><rect/></svg><p>Ещё</p>", &|_| None);
        assert!(notes.is_empty(), "{notes:?}");
    }
}
