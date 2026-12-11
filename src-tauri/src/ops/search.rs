//! Поиск по тексту документа: совпадения, их рамки и страницы.
//!
//! ## Почему не `extract_text`
//!
//! Прежний поиск звал `info::extract_text` — тот самый разбор, которым
//! пользуется переводчик. А разбор этот собирает **геометрию каждого
//! символа**: рамку, кегль, позицию — всё, что нужно для вписывания перевода
//! в страницу. Для поиска это лишнее: геометрия нужна только найденному
//! тексту, а не всему листу.
//!
//! Цена вопроса измерима. На странице обычной статьи около трёх тысяч
//! знаков, и на каждый движок отдаёт рамку — то есть на страницу приходится
//! несколько тысяч вызовов в PDFium. Поиск по документу в сотню страниц
//! брал секунды, а на книге в четыре тысячи страниц — минуты; и всё это время
//! интерфейс ждал результата, ничего не показывая.
//!
//! ## Как теперь
//!
//! Текст страницы читается **без геометрии**: движок отдаёт его целиком, и
//! это один вызов на страницу. Совпадения ищутся по обычной строке, а рамка
//! считается только для найденного — по тем символам, что под запросом.
//!
//! ## Кэш
//!
//! Человек печатает запрос по буквам, и каждая новая буква — это новый проход
//! по всему документу. Текст страниц кэшируется: первый запрос читает
//! документ, следующие идут по памяти. На книге это разница между секундой и
//! мгновением.
//!
//! Кэш живёт по пути файла, его размеру и времени изменения: правка «на
//! месте» пишет новый файл, и он ключом не совпадёт — старый текст в кэше не
//! подменит новый.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use pdfium_render::prelude::*;
use serde::Serialize;

use crate::error::AppResult;
use crate::ops::info::PageDisplay;

/// Сколько совпадений отдаём за один раз.
///
/// Документ может содержать десятки тысяч совпадений («а» встречается
/// везде), и список рамок такой величины не нужен ни человеку, ни
/// интерфейсу. Обрезанный результат помечается флагом — молча обрезать нельзя,
/// человек должен знать, что показан не весь документ.
pub const HIT_LIMIT: usize = 5000;

/// Прямоугольник в пунктах от левого верхнего угла видимой страницы.
///
/// Та же система координат, что у слов текстового слоя: подсветка ложится
/// на напечатанный текст, а не рядом с ним.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Совпадение: рамка найденного текста.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    /// Страница, где нашли.
    pub page: u32,
    /// Рамки совпадения.
    ///
    /// Обычно рамка одна, но совпадение может перейти со строки на строку —
    /// запрос «ипотека в офис» в книге, где слова стоят в одну строку, а
    /// перевод строки оказался посреди запроса. Тогда рамок несколько, и
    /// подсветка идёт по обеим строкам, а не по пустому месту между ними.
    pub rects: Vec<SearchRect>,
}

/// Итог поиска по документу.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    /// Все совпадения — по страницам, сверху вниз.
    pub hits: Vec<SearchHit>,
    /// Страницы, где что-то нашлось, — по возрастанию.
    pub pages: Vec<u32>,
    /// Сколько совпадений всего.
    pub total: usize,
    /// Сколько миллисекунд занял поиск.
    pub elapsed_ms: u64,
    /// Совпадений больше, чем отдано: список обрезан.
    pub truncated: bool,
    /// Номер поиска: по нему интерфейс продолжает тот же поиск.
    ///
    /// `0` — разовый поиск, продолжать нечего.
    pub id: u64,
    /// Документ просмотрен целиком.
    ///
    /// `false` — поиск ещё идёт и совпадения прибудут: интерфейс запрашивает
    /// их дальше и показывает по мере нахождения.
    pub done: bool,
}

/// Ключ кэша: файл и его состояние.
///
/// Размер и время изменения — чтобы правка файла на месте (кто-то открыл и
/// переписал PDF, не marinPDF) не оставила в кэше текст прежней версии.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    size: u64,
    stamp: u128,
    password: Option<String>,
}

/// Текст страницы в двух видах.
struct PageText {
    /// Как отдал движок: символ за символом, в порядке документа.
    raw: String,
    /// Тот же текст снятым регистром и сжатыми пробелами.
    folded: String,
    /// Номер символа в документе (в единицах UTF-16) для каждого символа
    /// `raw`.
    ///
    /// `None` — символы идут подряд, и номер совпадает с порядком: обычный
    /// случай, и карту строить незачем. `Some` — текст собран перебором
    /// символов, и некоторые из них движок не отдал (см. [`read_text`]).
    origin: Option<Vec<u32>>,
}

/// Кэш текста страниц.
#[derive(Default)]
struct Cache {
    documents: HashMap<Key, Document>,
    /// Порядок появления — по нему вытесняем.
    order: VecDeque<Key>,
    /// Сколько байт занимает кэш: по этому вытесняем документы.
    bytes: usize,
}

/// Текст одного документа: по страницам.
struct Document {
    pages: Vec<Option<Arc<PageText>>>,
}

impl Document {
    /// Сколько памяти занимает текст документа.
    fn bytes(&self) -> usize {
        self.pages
            .iter()
            .flatten()
            .map(|text| page_bytes(text))
            .sum()
    }
}

/// Сколько памяти занимает текст страницы.
///
/// В кэше лежат три буфера: сам текст, свёрнутый текст для поиска и — когда
/// номера символов разошлись — карта номеров. Считать только исходный текст
/// нельзя: память от этого втрое больше счётчика, и кэш разросся бы
/// вчетверо.
fn page_bytes(text: &PageText) -> usize {
    text.raw.len() + text.folded.len() + text.origin.as_ref().map_or(0, |map| map.len() * 4)
}

/// Сколько документов держим в кэше.
const CACHE_DOCUMENTS: usize = 4;

/// Сколько памяти держим в кэше текста.
///
/// Тридцать шесть мегабайт памяти — это примерно книга в полторы тысячи
/// страниц, но самих знаков в кэше втрое меньше: на каждую страницу
/// приходится ещё свёрнутый текст для поиска, а иногда и карта номеров
/// символов. Больше держать незачем: человек открывает новый документ, и
/// прежний текст уже никому не нужен.
const CACHE_BYTES: usize = 36 * 1024 * 1024;

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

/// Ключ документа: путь, отпечаток файла и пароль.
fn key_for(path: &Path, password: Option<&str>) -> Key {
    let (size, stamp) = match std::fs::metadata(path) {
        Ok(meta) => {
            let stamp = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|span| span.as_nanos())
                .unwrap_or(0);
            (meta.len(), stamp)
        }
        Err(_) => (0, 0),
    };
    Key {
        path: path.to_path_buf(),
        size,
        stamp,
        password: password.map(|value| value.to_string()),
    }
}

/// Текст страницы — из кэша или из документа.
fn page_text(page: &PdfPage, number: u32, key: &Key) -> AppResult<Arc<PageText>> {
    if let Some(text) = cached(key, number) {
        return Ok(text);
    }
    let (raw, origin) = read_text(page)?;
    let text = Arc::new(PageText {
        folded: fold(&raw),
        raw,
        origin,
    });
    store(key, number, text.clone());
    Ok(text)
}

/// Текст страницы из движка — вместе с номерами символов.
///
/// Берём текст **целиком**, одним вызовом: на странице обычной статьи около
/// трёх тысяч знаков, и вызов на каждый знак — это три тысячи вызовов в
/// движок на страницу. Поиск по книге в четыре тысячи страниц превратился бы
/// в миллионы вызовов.
///
/// Но у текста, взятого целиком, есть тонкость: движок отдаёт только то, что
/// помещается в границы страницы, а считает символы по всем. Если символы за
/// пределами есть, номера в тексте и номера движка разойдутся — и рамка
/// совпадения уедет на несколько знаков в сторону. Поэтому число знаков
/// сверяем, а если не сходится — перебираем символы по одному: медленно, но
/// правильно.
fn read_text(page: &PdfPage) -> AppResult<(String, Option<Vec<u32>>)> {
    let text = page.text()?;
    let whole = text.all();
    if whole.encode_utf16().count() == text.len() as usize {
        // Символы идут подряд: номер символа в тексте совпадает с порядком.
        return Ok((whole, None));
    }
    // Символы за пределами страницы (или без знака Unicode) сбивают счёт.
    // Тогда текст собираем сами, попутно запоминая номер каждого символа.
    let chars = text.chars();
    let mut out = String::with_capacity(chars.len() as usize);
    let mut origin: Vec<u32> = Vec::with_capacity(chars.len() as usize);
    for (number, ch) in chars.iter().enumerate() {
        let Some(value) = ch.unicode_char() else {
            continue;
        };
        out.push(value);
        origin.push(number as u32);
    }
    Ok((out, Some(origin)))
}

/// Готовая страница из кэша.
fn cached(key: &Key, number: u32) -> Option<Arc<PageText>> {
    let guard = cache().lock().ok()?;
    let document = guard.documents.get(key)?;
    let index = number.checked_sub(1)? as usize;
    document.pages.get(index)?.clone()
}

/// Кладёт страницу в кэш.
fn store(key: &Key, number: u32, text: Arc<PageText>) {
    let Ok(mut guard) = cache().lock() else {
        return;
    };
    let bytes = page_bytes(&text);
    if !guard.documents.contains_key(key) {
        guard.order.push_back(key.clone());
        guard.documents.insert(key.clone(), Document { pages: Vec::new() });
    }
    // Прежняя страница на этом месте снимается из счётчика: иначе кэш
    // вытеснился бы раньше времени.
    let replaced = if let Some(document) = guard.documents.get_mut(key) {
        let index = (number as usize).saturating_sub(1);
        if document.pages.len() <= index {
            document.pages.resize(index + 1, None);
        }
        let previous = document.pages[index].take();
        document.pages[index] = Some(text);
        previous.map(|previous| page_bytes(&previous)).unwrap_or(0)
    } else {
        0
    };
    guard.bytes = guard.bytes.saturating_sub(replaced) + bytes;

    // Вытесняем: сперва самые старые документы.
    while guard.order.len() > CACHE_DOCUMENTS || guard.bytes > CACHE_BYTES {
        let Some(oldest) = guard.order.pop_front() else {
            break;
        };
        if let Some(document) = guard.documents.remove(&oldest) {
            guard.bytes = guard.bytes.saturating_sub(document.bytes());
        }
    }
}

/// Складывает текст: регистр снят, «ё» приведено к «е», пробелы сжаты до
/// одного, переносы слов склеены.
///
/// Так ищут все: человек набирает «ипотека», а в документе «Ипотека», и разница
/// регистров не должна мешать. Пробелы — тоже: в файле строка может кончиться
/// переводом, а человек ищет «ипотека в офис».
///
/// «Ё» и «Е» — тоже одно и то же слово: в клинических рекомендациях пишут и
/// так, и так, а человек ищет «печень», а в документе «ПЕЧЁНЬ».
///
/// Перенос слова склеивается: в файле «гипер-» в конце строки и «тония» в
/// начале следующей — это одно слово, и человек ищет «гипертония».
pub fn fold(text: &str) -> String {
    fold_impl(text, None, false).text
}

/// Знаки, которыми переносят слово.
///
/// Дефис с переводом строки — видимый перенос, мягкий перенос — невидимый,
/// но по нему слово тоже склеивается.
fn is_hyphen(ch: char) -> bool {
    matches!(ch, '-' | '\u{00AD}' | '\u{2010}' | '\u{2011}')
}

/// Знак переноса слова, который ставит движок.
///
/// PDFium отдаёт перенесённое слово как две части со знаком U+0002 между ними
/// — дефис при этом исчезает: на бумаге он есть, а в тексте его нет. Знак
/// значит ровно одно: эти части — одно слово, и пробела между ними быть не
/// должно.
const HYPHEN_MARK: char = '\u{2}';

/// Пробелы по горизонтали — не перевод строки.
fn is_horizontal_space(ch: char) -> bool {
    ch.is_whitespace() && !matches!(ch, '\r' | '\n' | '\u{0B}' | '\u{0C}' | '\u{85}')
}

/// Смотрит вперёд после дефиса: пробелы, перевод строки, пробелы и буква.
///
/// Возвращает итератор, поставленный на букву, число пропущенных знаков и их
/// ширину в единицах UTF-16. `None` — переноса тут нет: после дефиса идёт
/// обычный текст.
fn line_break_after<'a>(
    chars: &mut std::iter::Peekable<std::str::Chars<'a>>,
) -> Option<(std::iter::Peekable<std::str::Chars<'a>>, usize, u32)> {
    let mut probe = chars.clone();
    let mut skipped = 0usize;
    let mut width = 0u32;

    // Горизонтальные пробелы после дефиса.
    while let Some(&ch) = probe.peek() {
        if !is_horizontal_space(ch) {
            break;
        }
        probe.next();
        skipped += 1;
        width += ch.len_utf16() as u32;
    }

    // Перевод строки: `\r\n`, `\n`, `\r` или знак переноса U+0002.
    let mut broken = false;
    if let Some(&ch) = probe.peek() {
        if ch == '\r' {
            probe.next();
            skipped += 1;
            width += 1;
            if probe.peek() == Some(&'\n') {
                probe.next();
                skipped += 1;
                width += 1;
            }
            broken = true;
        } else if ch == '\n' {
            probe.next();
            skipped += 1;
            width += 1;
            broken = true;
        } else if ch == HYPHEN_MARK {
            probe.next();
            skipped += 1;
            width += 1;
            broken = true;
        }
    }
    if !broken {
        return None;
    }

    // Ведущие пробелы следующей строки.
    while let Some(&ch) = probe.peek() {
        if !is_horizontal_space(ch) {
            break;
        }
        probe.next();
        skipped += 1;
        width += ch.len_utf16() as u32;
    }

    // Дальше должна идти буква: дефис перед цифрой или знаком препинания
    // переносом слова не считается.
    match probe.peek() {
        Some(&ch) if ch.is_alphabetic() => Some((probe, skipped, width)),
        _ => None,
    }
}

/// Складывает текст и запоминает, откуда каждый символ пришёл.
///
/// `origin` — номер символа в документе для каждого символа текста; `None` —
/// символы идут подряд, и номер считается по самому тексту.
///
/// `want_map` — запоминать ли номера: без них нужен только сам текст, а два
/// вектора на страницу — лишняя работа.
fn fold_impl(text: &str, origin: Option<&[u32]>, want_map: bool) -> Folded {
    let mut out = String::with_capacity(text.len());
    let mut origin_start: Vec<u32> = Vec::with_capacity(if want_map { text.len() } else { 0 });
    let mut origin_end: Vec<u32> = Vec::with_capacity(if want_map { text.len() } else { 0 });
    // Пробел, который встанет перед следующим знаком: отложен, потому что
    // знака ещё нет, а место у него уже есть.
    let mut space: Option<u32> = None;
    // Предыдущий знак — буква: дефис после буквы может быть переносом.
    let mut alpha = false;
    let mut index = 0u32;
    let mut number = 0usize;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        let width = ch.len_utf16() as u32;
        let start = match origin {
            Some(map) => map.get(number).copied().unwrap_or(index),
            None => index,
        };

        if is_hyphen(ch) {
            // Перенос: дефис, перевод строки и пробелы выбрасываем, а части
            // слова склеиваем: «гипер-» в конце строки и «тония» в начале
            // следующей дают «гипертония».
            if alpha {
                if let Some((probe, skipped, skipped_width)) = line_break_after(&mut chars) {
                    chars = probe;
                    number += skipped + 1;
                    index += skipped_width + width;
                    // Пробела перед склейкой не будет: перенос его и заменил.
                    space = None;
                    alpha = false;
                    continue;
                }
            }
            if ch == '\u{00AD}' {
                // Мягкий перенос невидим: убираем его совсем, но пробел перед
                // ним (если был) остаётся — это разные слова.
                index += width;
                number += 1;
                alpha = false;
                continue;
            }
            // Обычный дефис: он виден, значит остаётся в тексте. Дефис внутри
            // строки — часть слова: «бета-блокатор», «ангиотензин-II».
            if let Some(at) = space.take() {
                out.push(' ');
                if want_map {
                    origin_start.push(at);
                    origin_end.push(at + 1);
                }
            }
            out.push(ch);
            if want_map {
                origin_start.push(start);
                origin_end.push(start + width);
            }
            index += width;
            number += 1;
            alpha = false;
            continue;
        }

        if ch == HYPHEN_MARK {
            // Перенос слова: движок поставил на место дефиса знак U+0002.
            // Части слова склеиваются, и перевод строки после знака — тоже
            // часть переноса: оставь его, и слова разъедутся пробелом.
            index += width;
            number += 1;
            while let Some(&next) = chars.peek() {
                if !next.is_whitespace() {
                    break;
                }
                chars.next();
                index += next.len_utf16() as u32;
                number += 1;
            }
            alpha = false;
            space = None;
            continue;
        }

        if ch.is_whitespace() {
            if !out.is_empty() {
                space = Some(start);
            }
            index += width;
            number += 1;
            alpha = false;
            continue;
        }

        // Обычный знак: перед ним может стоять отложенный пробел.
        if let Some(at) = space.take() {
            out.push(' ');
            if want_map {
                origin_start.push(at);
                origin_end.push(at + 1);
            }
        }
        for mut lower in ch.to_lowercase() {
            // «Ё» — это «Е»: в документе и в запросе одно и то же слово.
            if lower == 'ё' {
                lower = 'е';
            }
            out.push(lower);
            if want_map {
                origin_start.push(start);
                origin_end.push(start + width);
            }
        }
        index += width;
        number += 1;
        alpha = ch.is_alphabetic();
    }
    Folded {
        text: out,
        origin: origin_start,
        origin_end,
    }
}

/// Сложенный текст вместе с картой: для каждого его символа — номер символа
/// в исходном тексте.
///
/// Номер — в единицах UTF-16, как их считает движок: там символ вне
/// основной плоскости занимает две единицы, и рамка по одному символу уехала
/// бы на половину знака.
struct Folded {
    text: String,
    /// Начало символа в исходном тексте (в единицах UTF-16).
    origin: Vec<u32>,
    /// Конец символа в исходном тексте — следующий за ним.
    origin_end: Vec<u32>,
}

/// Складывает текст и запоминает, откуда каждый символ пришёл.
///
/// `origin` — номер символа в документе для каждого символа текста; `None` —
/// символы идут подряд, и номер считается по самому тексту.
fn fold_with_map(text: &str, origin: Option<&[u32]>) -> Folded {
    fold_impl(text, origin, true)
}

/// Все вхождения запроса в сложенный текст.
///
/// Возвращает пары **байтовых** смещений: их потом превращают в номера
/// символов, но для поиска по строке байты удобнее — по ним работает
/// `str::find`.
pub fn find_matches(folded: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() || folded.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(at) = folded[from..].find(needle) {
        let start = from + at;
        let end = start + needle.len();
        out.push((start, end));
        // Без перекрытий: «аа» в «ааа» — одно совпадение, а не два.
        from = end;
        if from >= folded.len() {
            break;
        }
    }
    out
}

/// Номер символа по байтовому смещению.
///
/// Смещение округляется к границе символа: кириллица занимает два байта, и
/// срез на середине знака — паника.
fn char_index(text: &str, byte: usize) -> usize {
    let mut at = byte.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    text[..at].chars().count()
}

/// Смещения совпадения → номера символов в сложенном тексте: первый и
/// последний.
///
/// `end` — это смещение сразу за совпадением, а «последний байт» совпадения
/// может попасть внутрь многобайтового знака. Поэтому последний символ
/// считается не от `end - 1`, а назад от `end`: так граница знака не важна.
fn match_chars(text: &str, start: usize, end: usize) -> (usize, usize) {
    let first = char_index(text, start);
    let last = char_index(text, end).saturating_sub(1);
    (first, last)
}

/// Рамки найденного текста — пункты от левого верхнего угла страницы.
///
/// Считаются по символам совпадения: рамка каждого из них известна движку, а
/// вместе они дают прямоугольник, под которым текст и напечатан.
///
/// Символы одной строки собираются в одну рамку, а переход на следующую строку
/// начинает новую: иначе рамка накрыла бы пустое место между строками.
///
/// `last` — номер символа сразу за совпадением: рамка лежит на совпавших
/// знаках, а не на следующем за ними.
fn hit_rects(
    text: &PdfPageText<'_>,
    display: &PageDisplay,
    first: u32,
    last: u32,
) -> Vec<SearchRect> {
    let chars = text.chars();
    let mut out: Vec<SearchRect> = Vec::new();
    // Прямоугольник текущей строки: левый край, низ, правый край, верх.
    let mut line: Option<(f32, f32, f32, f32)> = None;
    // Базовая линия текущей строки: по ней строки и различаются.
    let mut baseline = f32::NAN;
    for index in first..last {
        let Ok(ch) = chars.get(index as usize) else {
            // Знака нет — пропускаем: так поступаем и со знаком вне основной
            // плоскости, у которого половина в младшей суррогатной паре.
            continue;
        };
        let Ok(rect) = ch.loose_bounds().or_else(|_| ch.tight_bounds()) else {
            continue;
        };
        let (left, bottom, right, top) = (
            rect.left().value,
            rect.bottom().value,
            rect.right().value,
            rect.top().value,
        );
        // У пробела рамки нет: пустой прямоугольник в объединение не идёт.
        if right <= left || top <= bottom {
            continue;
        }
        let origin = ch.origin().map(|(_, y)| y.value).unwrap_or(bottom);
        match line {
            Some(current) if (origin - baseline).abs() <= 2.0 => {
                line = Some((
                    current.0.min(left),
                    current.1.min(bottom),
                    current.2.max(right),
                    current.3.max(top),
                ));
            }
            _ => {
                if let Some(current) = line {
                    out.push(to_display(current, display));
                }
                line = Some((left, bottom, right, top));
                baseline = origin;
            }
        }
    }
    if let Some(current) = line {
        out.push(to_display(current, display));
    }
    out
}

/// Прямоугольник в собственных координатах страницы → в экранные.
fn to_display(rect: (f32, f32, f32, f32), display: &PageDisplay) -> SearchRect {
    let (ax, ay) = display.to_display(rect.0, rect.3);
    let (bx, by) = display.to_display(rect.2, rect.1);
    SearchRect {
        left: ax.min(bx),
        top: ay.min(by),
        width: (bx - ax).abs(),
        height: (by - ay).abs(),
    }
}

/// Сканирует страницы документа и собирает совпадения.
///
/// `from` и `to` — номера страниц, `to` не включается. Возвращает страницу,
/// на которой остановились: следующий кусок начинается с неё.
///
/// `budget_ms` — на сколько миллисекунд порция может длиться. Поиск идёт
/// порциями, и между ними просмотрщик должен успеть нарисовать видимые
/// страницы: иначе человек смотрел бы на замерший лист, пока идёт поиск.
pub fn scan(
    doc: &PdfDocument<'_>,
    path: &Path,
    password: Option<&str>,
    query: &str,
    from: u32,
    to: u32,
    limit: usize,
    budget_ms: u64,
    hits: &mut Vec<SearchHit>,
) -> AppResult<u32> {
    let needle = fold(query);
    if needle.is_empty() {
        return Ok(to);
    }
    let key = key_for(path, password);
    let started = std::time::Instant::now();
    let mut page = from;
    while page < to {
        if hits.len() >= limit {
            break;
        }
        // Страница, которую не читается, — не повод срывать весь поиск:
        // человек ищет по документу, а не по одной этой странице.
        let Ok(sheet) = doc.pages().get((page - 1) as i32) else {
            page += 1;
            continue;
        };
        let Ok(text) = page_text(&sheet, page, &key) else {
            page += 1;
            continue;
        };
        let matches = find_matches(&text.folded, &needle);
        if !matches.is_empty() {
            // Карта строится только для страниц с совпадениями: она нужна,
            // чтобы перевести номер символа в номер символа в исходном тексте.
            let map = fold_with_map(&text.raw, text.origin.as_deref());
            debug_assert_eq!(map.text, text.folded, "свёрнутый текст должен совпадать");
            // Текстовая страница и размеры листа — одни на все совпадения
            // этой страницы: грузить их на каждое совпадение незачем.
            let handle = sheet.text().ok();
            let display = PageDisplay::of(&sheet);
            for (start, end) in matches {
                if hits.len() >= limit {
                    break;
                }
                // Смещения — байтовые; в номера символов их переводит
                // `match_chars`: «последний байт» кириллицы попал бы внутрь
                // знака, и срез строки упал бы с паникой.
                let (first_char, last_char) = match_chars(&map.text, start, end);
                let Some(first) = map.origin.get(first_char).copied() else {
                    continue;
                };
                // Граница рамки — символ сразу за совпадением. Раньше тут стоял
                // конец последнего символа, а он указывал на следующий знак:
                // рамка накрывала лишний символ после совпадения.
                let Some(end) = map.origin_end.get(last_char).copied() else {
                    continue;
                };
                let Some(handle) = handle.as_ref() else {
                    continue;
                };
                let rects = hit_rects(handle, &display, first, end);
                if rects.is_empty() {
                    continue;
                }
                hits.push(SearchHit { page, rects });
            }
        }
        page += 1;
        // Порция кончилась — отдаём очередь просмотрщику.
        if started.elapsed().as_millis() as u64 >= budget_ms {
            break;
        }
    }
    Ok(page)
}

/// Поиск по всему документу — целиком, без порций.
///
/// Удобно там, где документ уже открыт: в тестах и в пакетных операциях.
pub fn search_document(
    doc: &PdfDocument<'_>,
    path: &Path,
    password: Option<&str>,
    query: &str,
    limit: usize,
) -> AppResult<SearchResult> {
    let started = std::time::Instant::now();
    let total = doc.pages().len() as u32;
    let mut hits = Vec::new();
    scan(
        doc,
        path,
        password,
        query,
        1,
        total + 1,
        limit,
        // Без порций: здесь документ уже открыт и ждать некуда.
        u64::MAX,
        &mut hits,
    )?;
    Ok(finish(hits, started.elapsed().as_millis() as u64, limit, 0, true))
}

/// Итог поиска: страницы, счётчик и признак обрезания.
///
/// `id` и `done` — для поиска, который идёт порциями: по номеру интерфейс
/// понимает, что это тот же поиск, а по `done` — что документ уже просмотрен.
pub fn finish(
    hits: Vec<SearchHit>,
    elapsed_ms: u64,
    limit: usize,
    id: u64,
    done: bool,
) -> SearchResult {
    // Совпадения идут по страницам, поэтому одинаковые страницы стоят рядом и
    // `dedup` убирает их.
    let mut pages: Vec<u32> = hits.iter().map(|hit| hit.page).collect();
    pages.dedup();
    let total = hits.len();
    SearchResult {
        total,
        hits,
        pages,
        elapsed_ms,
        truncated: total >= limit,
        id,
        done,
    }
}

/// Поиск по файлу: документ открывается на время поиска.
///
/// [`crate::pdfium_engine::open`] держит **замок движка** на весь срок жизни
/// документа, поэтому открывать его отсюда нельзя: поток отрисовки держит
/// тот же документ открытым, и второй будет ждать его вечно. Поиск живёт в
/// потоке отрисовки (`pageproto`); эта функция — для мест, где документ ещё
/// никто не открыл.
pub fn search_path(path: &Path, password: Option<&str>, query: &str) -> AppResult<SearchResult> {
    let doc = crate::pdfium_engine::open(path, password)?;
    search_document(&doc, path, password, query, HIT_LIMIT)
}

#[cfg(test)]
mod tests {
    use lopdf::{dictionary, Dictionary, Document, Object, Stream};

    use super::*;

    /// Документ с одной страницей: содержимое и ресурсы задаются напрямую.
    fn one_page(content: &str) -> Document {
        let resources: Dictionary = dictionary! {
            "Font" => dictionary! {
                "F1" => dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" }
            }
        };
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => resources,
            "Contents" => content_id,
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

    /// Готовый файл с одной строкой текста.
    fn sample_file(name: &str, content: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("marinpdf-search");
        std::fs::create_dir_all(&dir).expect("временный каталог");
        let file = dir.join(name);
        one_page(content).save(&file).expect("сохранить документ");
        file
    }

    #[test]
    fn регистр_не_мешает_поиску() {
        assert_eq!(fold("Ипотека"), "ипотека");
        // «Ё» — это «Е»: в клинических рекомендациях пишут и так, и так.
        assert_eq!(fold("Ёлка"), "елка");
    }

    #[test]
    fn ё_и_е_не_различаются() {
        assert_eq!(fold("ПЕЧЁНЬ"), "печень");
        assert_eq!(fold("Печень"), "печень");
        // Запрос с «е» находит слово с «ё» и наоборот.
        assert_eq!(find_matches(&fold("отёк"), &fold("отек")).len(), 1);
        assert_eq!(find_matches(&fold("ОТЁК"), &fold("отек")).len(), 1);
        assert_eq!(find_matches(&fold("отек"), &fold("отёк")).len(), 1);
        assert_eq!(find_matches(&fold("печёночный"), &fold("печеночный")).len(), 1);
        assert_eq!(find_matches(&fold("печеночный"), &fold("печёночный")).len(), 1);
    }

    #[test]
    fn переносы_слов_склеиваются() {
        // Слово, разорванное переносом, — одно слово: человек ищет «гипертония».
        for raw in [
            "гипер-\nтония",
            "гипер-\r\nтония",
            "гипер-\rтония",
            "гипер\u{00AD}\nтония",
            "гипер\u{2010}\nтония",
            "гипер\u{2011}\nтония",
            // Знак переноса, который ставит движок: дефиса в тексте нет.
            "гипер\u{2}тония",
        ] {
            assert_eq!(fold(raw), "гипертония", "перенос не склеился: {raw:?}");
        }
        // Пробелы вокруг переноса не мешают.
        assert_eq!(fold("гипер- \n тония"), "гипертония");
    }

    #[test]
    fn границы_переноса_точны() {
        // Карта обязана вести по исходному тексту: совпадение, попавшее на
        // перенос, начинается с первой буквы верхней строки и кончается
        // последней буквой нижней — без захвата лишнего знака.
        for raw in [
            "гипер-\nтония",
            "гипер-\r\nтония",
            "гипер\u{00AD}\nтония",
            "гипер\u{2}тония",
        ] {
            let map = fold_with_map(raw, None);
            assert_eq!(map.text, "гипертония");
            let matches = find_matches(&map.text, &fold("гипертония"));
            assert_eq!(matches.len(), 1);
            let (first_char, last_char) = match_chars(&map.text, matches[0].0, matches[0].1);
            // Первая буква — «г» в исходном тексте.
            assert_eq!(map.origin[first_char], 0, "граница уехала с первой буквы");
            // Последняя — «я»: конец равен её номеру плюс один.
            assert_eq!(
                map.origin_end[last_char],
                raw.chars().count() as u32,
                "граница захватила лишний знак"
            );
        }
    }

    #[test]
    fn внутристрочный_дефис_остаётся() {
        // Дефис внутри строки — часть слова, и убирать его нельзя.
        assert_eq!(fold("бета-блокатор"), "бета-блокатор");
        assert_eq!(fold("ангиотензин-II"), "ангиотензин-ii");
        assert_eq!(fold("ТЭЛА-ассоциированный"), "тэла-ассоциированный");
        // Дефис перед цифрой переносом не считается.
        assert_eq!(fold("витамин-B12"), "витамин-b12");
        // Дефис, после которого не буква, — тоже не перенос.
        assert_eq!(fold("12-\n34"), "12- 34");
    }

    #[test]
    fn мягкий_перенос_невидим() {
        // Мягкий перенос внутри слова: в файле он есть, а на бумаге — нет.
        assert_eq!(fold("гипер\u{00AD}тония"), "гипертония");
        // Мягкий перенос в конце строки — обычный перенос.
        assert_eq!(fold("гипер\u{00AD}\nтония"), "гипертония");
    }

    #[test]
    fn многобайтовый_дефис_не_ломает_границы() {
        // Дефис U+2010 и U+2011 занимают по три байта: смещение в конце
        // совпадения попадает внутрь знака, и срез строки падал бы.
        for raw in ["гипер\u{2010}\nтония", "гипер\u{2011}\nтония"] {
            let map = fold_with_map(raw, None);
            assert_eq!(map.text, "гипертония");
            let matches = find_matches(&map.text, &fold("гипертония"));
            assert_eq!(matches.len(), 1);
            let (first_char, last_char) = match_chars(&map.text, matches[0].0, matches[0].1);
            assert_eq!(map.origin[first_char], 0);
            assert_eq!(map.origin_end[last_char], raw.chars().count() as u32);
        }
    }

    #[test]
    fn пробелы_сжимаются() {
        assert_eq!(fold("  ипотека \n в офис  "), "ипотека в офис");
        assert_eq!(fold("ипотека\tв\tофис"), "ипотека в офис");
    }

    #[test]
    fn совпадение_находится_через_перевод_строки() {
        let text = fold("ипотека\nв офис");
        let needle = fold("ипотека в офис");
        // Смещения — в байтах: кириллица занимает по два байта на букву, а
        // пробел — один. Двенадцать букв и два пробела — двадцать шесть байт.
        assert_eq!(find_matches(&text, &needle), vec![(0, 26)]);
    }

    #[test]
    fn совпадения_не_перекрываются() {
        let text = fold("ааа");
        // «аа» — четыре байта, и в «ааа» оно одно: два наложенных совпадения
        // человеку не нужны.
        assert_eq!(find_matches(&text, &fold("аа")), vec![(0, 4)]);
    }

    #[test]
    fn пустой_запрос_не_даёт_совпадений() {
        assert!(find_matches(&fold("текст"), &fold("  ")).is_empty());
    }

    #[test]
    fn карта_ведёт_к_исходному_тексту() {
        let raw = "Ипотека\nв офис";
        let map = fold_with_map(raw, None);
        assert_eq!(map.text, "ипотека в офис");
        // Первая буква — «И» в исходном тексте.
        assert_eq!(map.origin[0], 0);
        // Пробел сжат: он отвечает за исходный перевод строки, а тот стоит
        // седьмым знаком.
        assert_eq!(map.origin[7], 7);
        // Последний символ — «с» в исходном тексте: он идёт с тринадцатого.
        assert_eq!(map.origin[13], 13);
        assert_eq!(map.origin_end[13], 14);
    }

    #[test]
    fn карта_учитывает_номера_из_документа() {
        // Текст собран перебором символов, и номера у него свои: символы
        // стоят не подряд, и карта обязана вести по ним, а не по порядку.
        let raw = "ab";
        let map = fold_with_map(raw, Some(&[10, 20]));
        assert_eq!(map.text, "ab");
        assert_eq!(map.origin[0], 10);
        assert_eq!(map.origin_end[0], 11);
        assert_eq!(map.origin[1], 20);
        assert_eq!(map.origin_end[1], 21);
    }

    #[test]
    fn граница_совпадения_считается_по_знакам() {
        // Кириллица — по два байта на букву: «последний байт» совпадения
        // попадает внутрь знака, и резать строку по нему нельзя.
        let text = fold("ипотека в офис");
        let matches = find_matches(&text, &fold("ипотека"));
        assert_eq!(matches.len(), 1);
        let (first, last) = match_chars(&text, matches[0].0, matches[0].1);
        assert_eq!(first, 0);
        assert_eq!(last, 6, "в «ипотека» семь букв");
        let word: String = text.chars().skip(first).take(last - first + 1).collect();
        assert_eq!(word, "ипотека");
    }

    #[test]
    fn рамка_не_захватывает_знак_после_совпадения() {
        let file = sample_file(
            "лишний знак.pdf",
            "BT /F1 12 Tf 72 720 Td (MortgageX) Tj ET",
        );

        let found = search_path(&file, None, "mortgage").expect("поиск");
        assert_eq!(found.total, 1);
        let narrow = found.hits[0].rects[0].width;
        let whole = search_path(&file, None, "mortgagex").expect("поиск");
        let wide = whole.hits[0].rects[0].width;
        assert!(
            narrow < wide,
            "рамка на {narrow} должна быть уже слова на {wide}: знак после совпадения лишний"
        );

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn совпадение_находится_в_документе() {
        let file = sample_file(
            "поиск.pdf",
            "BT /F1 12 Tf 72 720 Td (Mortgage in office) Tj ET",
        );

        let found = search_path(&file, None, "mortgage").expect("поиск");
        assert_eq!(found.total, 1, "слово должно найтись один раз");
        assert_eq!(found.pages, vec![1]);
        let hit = &found.hits[0];
        assert_eq!(hit.page, 1);
        assert_eq!(hit.rects.len(), 1, "строка одна — рамка одна");
        let rect = &hit.rects[0];
        assert!(rect.width > 0.0 && rect.height > 0.0, "рамка должна быть непустой");
        // Текст стоит в верхней половине листа: рамка должна быть вверху.
        assert!(rect.top < 200.0, "рамка должна быть вверху листа, а не внизу");

        // Регистр значения не мешает.
        assert_eq!(search_path(&file, None, "MORTGAGE").unwrap().total, 1);
        // А чужого слова нет.
        assert_eq!(search_path(&file, None, "car").unwrap().total, 0);

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn совпадение_через_две_строки_даёт_две_рамки() {
        // Запрос переходит со строки на строку: подсветка должна лежать на
        // обеих строках, а не накрывать пустое место между ними.
        let file = sample_file(
            "две строки.pdf",
            "BT /F1 12 Tf 72 720 Td (Mortgage) Tj ET\nBT /F1 12 Tf 72 700 Td (in office) Tj ET",
        );

        let found = search_path(&file, None, "mortgage in").expect("поиск");
        assert_eq!(found.total, 1, "совпадение одно");
        let hit = &found.hits[0];
        assert_eq!(hit.rects.len(), 2, "рамок должно быть две — по одной на строку");
        // Рамки стоят одна под другой и не наезжают друг на друга.
        assert!(hit.rects[0].top < hit.rects[1].top);
        let gap = hit.rects[1].top - (hit.rects[0].top + hit.rects[0].height);
        assert!(gap > 0.0, "между строками должно быть пустое место");

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn перенос_в_документе_склеивается() {
        // Слово, разорванное переносом: в документе «Hyper-» в конце строки и
        // «tension» в начале следующей, а человек ищет «hypertension».
        //
        // Латиница здесь по одной причине: стандартный шрифт PDF без кириллицы,
        // а правило переноса от языка не зависит.
        let file = sample_file(
            "перенос.pdf",
            "BT /F1 12 Tf 72 720 Td (Hyper-) Tj ET\nBT /F1 12 Tf 72 700 Td (tension) Tj ET",
        );

        let found = search_path(&file, None, "hypertension").expect("поиск");
        assert_eq!(found.total, 1, "перенос должен склеиться");
        let hit = &found.hits[0];
        assert_eq!(hit.rects.len(), 2, "рамок должно быть две — по одной на строку");
        // Рамки стоят одна под другой: подсветка идёт по обеим строкам, а не
        // накрывает пустое место между ними.
        assert!(hit.rects[0].top < hit.rects[1].top);
        let gap = hit.rects[1].top - (hit.rects[0].top + hit.rects[0].height);
        assert!(gap > 0.0, "между строками должно быть пустое место");

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn дефис_внутри_слова_остаётся_в_документе() {
        // Дефис внутри строки — часть слова: «бета-блокатор» ищется как есть.
        let file = sample_file(
            "дефис.pdf",
            "BT /F1 12 Tf 72 720 Td (Beta-blocker) Tj ET",
        );

        let found = search_path(&file, None, "beta-blocker").expect("поиск");
        assert_eq!(found.total, 1, "слово с дефисом должно найтись");
        assert_eq!(found.hits[0].rects.len(), 1, "строка одна — рамка одна");

        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn второй_проход_идёт_по_кэшу() {
        let file = sample_file("кэш.pdf", "BT /F1 12 Tf 72 720 Td (Mortgage) Tj ET");
        let first = search_path(&file, None, "mortgage").expect("первый поиск");
        let second = search_path(&file, None, "mortgage").expect("второй поиск");
        assert_eq!(first.total, second.total);
        // Второй раз текст уже в кэше — и он куплен: рамки те же.
        assert_eq!(first.hits[0].rects[0].left, second.hits[0].rects[0].left);
        assert_eq!(first.hits[0].rects[0].top, second.hits[0].rects[0].top);
        let _ = std::fs::remove_file(&file);
    }
}
