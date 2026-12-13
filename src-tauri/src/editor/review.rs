//! Рецензирование: пометки «здесь поправить» с комментариями, ответами и
//! отметкой «выполнено» — как примечания в Word.
//!
//! ## Аннотации, а не своё хранилище
//!
//! Всё это в PDF уже есть, и понимают это все читалки:
//!
//! * пометка — `/Highlight` по строкам текста (`/QuadPoints`) или `/Square`
//!   вокруг области — на скане, где текста нет;
//! * комментарий — её `/Contents`, автор — `/T`, время — `/M`;
//! * ответ — `/Text` с `/IRT` на пометку и `/RT /R` (12.5.6.2);
//! * «выполнено» — `/Text` с `/IRT`, `/StateModel /Review` и `/State
//!   /Completed`, «не выполнено» — `/State /None` (12.5.6.3). Так отмечает
//!   и Acrobat; действует последнее по времени состояние.
//!
//! Поэтому список правок путешествует вместе с файлом: открытый в Acrobat
//! или Foxit документ покажет те же пометки, ответы и отметки, а их
//! комментарии — наши.
//!
//! ## Что считается веткой
//!
//! Любая аннотация разметки, которая не ответ и не состояние: свои пометки и
//! чужие комментарии из другой программы. Ссылки, поля форм и всплывающие
//! окна — не ветки. Пустая чужая аннотация без единого слова и без ответов
//! (рамка, нарисованная инструментом «Аннотации») в список не попадает:
//! обсуждать в ней нечего.
//!
//! ## Ответы и состояния на странице не рисуются
//!
//! Без `/AP` PDFium строит заметке значок сам, и на каждый ответ поверх
//! пометки вырос бы ещё один. Поэтому у ответа и состояния пустой внешний
//! вид: в списках комментариев читалок они есть, на странице их нет. Пометке
//! вид пишется свой — чтобы её цвет и прозрачность не зависели от того, как
//! вид достроит чужая программа.
//!
//! ## Как найти аннотацию снова
//!
//! По `/NM` — уникальному имени аннотации. У чужих его бывает нет; тогда
//! имя — номер объекта (`@12-0`). Оно живёт до следующей записи файла:
//! интерфейс после каждой правки перечитывает список.

use std::collections::HashMap;
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use super::{transform, PageSpace, ViewRect};
use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::pdfium_engine;

/// Флаг `Print`: пометка печатается, как и всё, что видно на странице.
const PRINT: i64 = 1 << 2;
/// Ответ: печатается, не масштабируется, не поворачивается — как у Acrobat.
const REPLY_FLAGS: i64 = 4 | 8 | 16;
/// Состояние: то же плюс `Hidden` — так его пишет Acrobat.
const STATE_FLAGS: i64 = 2 | 4 | 8 | 16;

/// Цвет примечаний: жёлтый, один на все виды — и на тексте, и на рамке.
/// По жёлтому на листе видно, где комментарий, а где правка: правки
/// рисуются палитрой, в которой жёлтого нет (см. `HIGHLIGHT_COLORS`).
const COMMENT_COLOUR: &str = "#ffd400";
/// Толщина рамки пометки-области, пункты.
const AREA_LINE: f32 = 1.5;
/// Цитата под пометкой — не длиннее, чтобы список не превращался в текст.
const QUOTE_LIMIT: usize = 240;

/// Виды аннотаций, которые бывают комментариями (12.5.6, «markup
/// annotations»), кроме `Popup`: окно — часть своей аннотации.
const MARKUP: &[&[u8]] = &[
    b"Text", b"FreeText", b"Line", b"Square", b"Circle", b"Polygon", b"PolyLine", b"Highlight", b"Stamp", b"Caret",
    b"Ink", b"FileAttachment", b"Redact",
];

/// Правки чужих программ: зачёркивание, подчёркивание, волнистое подчёркивание.
/// Это разметка правки, а не комментарий, и в списке примечаний ей не
/// место: такую правку человек видит на листе, а список показывает то, на
/// что надо ответить.
const EDITS: &[&[u8]] = &[b"Underline", b"Squiggly", b"StrikeOut"];

/// Пометки, под которыми лежит текст, — у них есть цитата.
const OVER_TEXT: &[&[u8]] = &[b"Highlight", b"Square", b"Circle"];

// ---------------------------------------------------------------------------
// Для интерфейса
// ---------------------------------------------------------------------------

/// Что помечают: строки текста или область листа.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MarkKind {
    /// Маркер по выделенному тексту — `/Highlight`.
    Text,
    /// Рамка вокруг области — `/Square`: на скане выделять нечего.
    Area,
}

/// Новая пометка с комментарием.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewMark {
    pub page: u32,
    pub kind: MarkKind,
    /// Рамки в координатах интерфейса: у текста — по строке выделения, у
    /// области — одна.
    pub rects: Vec<ViewRect>,
    pub text: String,
    pub author: String,
    /// `#rrggbb`. Пусто — жёлтый у текста, красный у области.
    #[serde(default)]
    pub color: Option<String>,
}

/// Ответ в ветке.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReply {
    pub page: u32,
    /// [`ReviewThread::id`] ветки.
    pub thread: String,
    pub text: String,
    pub author: String,
}

/// Отметка «выполнено» или её снятие.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStateChange {
    pub page: u32,
    pub thread: String,
    pub done: bool,
    pub author: String,
}

/// Новый текст комментария или ответа.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEdit {
    pub page: u32,
    /// Ветка или ответ — [`ReviewThread::id`] или [`ReviewComment::id`].
    pub id: String,
    pub text: String,
}

/// Удаление ветки целиком или одного ответа.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRemoval {
    pub page: u32,
    pub id: String,
}

/// Убрать разом: выполненные правки или все.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewClear {
    /// Только выполненные — «уборка» после рецензии.
    pub done_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewClearReport {
    pub outcome: OpOutcome,
    /// Сколько веток снято.
    pub removed: u32,
}

/// Ответ в ветке — для списка.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewComment {
    pub id: String,
    pub author: Option<String>,
    pub text: String,
    /// Время правки — `ГГГГ-ММ-ДДТчч:мм:сс` по часам автора.
    pub modified: Option<String>,
}

/// Ветка: пометка на странице, её комментарий, ответы и отметка.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThread {
    pub id: String,
    pub page: u32,
    /// `highlight`, `area` — свои виды; у чужих — подтип строчными буквами
    /// (`text`, `underline`, `ink`…).
    pub kind: String,
    /// Где пометка на странице — в координатах интерфейса.
    pub rects: Vec<ViewRect>,
    /// Текст под пометкой, если он там есть.
    pub quote: Option<String>,
    pub author: Option<String>,
    pub text: String,
    pub modified: Option<String>,
    pub color: Option<String>,
    pub done: bool,
    /// Кто поставил отметку, которая действует сейчас.
    pub state_author: Option<String>,
    pub replies: Vec<ReviewComment>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReport {
    pub outcome: OpOutcome,
    /// Аннотация, которую правка создала или изменила.
    pub id: String,
}

// ---------------------------------------------------------------------------
// Чтение
// ---------------------------------------------------------------------------

/// Аннотация страницы — то, что нужно для решения о ней.
struct Entry {
    id: ObjectId,
    dict: Dictionary,
    handle: String,
}

impl Entry {
    fn subtype(&self) -> &[u8] {
        self.dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"")
    }

    fn reply_to(&self) -> Option<ObjectId> {
        self.dict.get(b"IRT").ok().and_then(|o| o.as_reference().ok())
    }

    /// Состояние, а не ответ: у него есть модель состояний или само состояние.
    fn is_state(&self) -> bool {
        self.dict.has(b"StateModel") || self.dict.has(b"State")
    }

    fn text(&self, key: &[u8]) -> Option<String> {
        self.dict.get(key).ok().and_then(|o| lopdf::decode_text_string(o).ok())
    }

    fn name(&self, key: &[u8]) -> Option<String> {
        self.dict.get(key).ok().and_then(|o| o.as_name().ok()).map(|n| String::from_utf8_lossy(n).into_owned())
    }

    fn modified(&self) -> Option<String> {
        self.text(b"M").or_else(|| self.text(b"CreationDate"))
    }
}

/// Имя аннотации для интерфейса: `/NM` или номер объекта.
fn handle(dict: &Dictionary, id: ObjectId) -> String {
    dict.get(b"NM")
        .ok()
        .and_then(|o| lopdf::decode_text_string(o).ok())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| format!("@{}-{}", id.0, id.1))
}

/// Элементы `/Annots` страницы — ссылками; словарь прямо в массиве не
/// сохранить и не найти снова, и он пропускается.
fn annots(doc: &Document, page_id: ObjectId) -> Vec<Object> {
    match doc.get_dictionary(page_id).ok().and_then(|d| d.get(b"Annots").ok()) {
        Some(Object::Reference(id)) => doc.get_object(*id).and_then(Object::as_array).cloned().unwrap_or_default(),
        Some(Object::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

fn entries(doc: &Document, page_id: ObjectId) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for item in annots(doc, page_id) {
        let Ok(id) = item.as_reference() else { continue };
        let Ok(dict) = doc.get_dictionary(id) else { continue };
        let mut name = handle(dict, id);
        // Два одинаковых `/NM` на странице — чужой файл: второй зовём по номеру.
        if seen.contains_key(&name) {
            name = format!("@{}-{}", id.0, id.1);
        }
        seen.insert(name.clone(), out.len());
        out.push(Entry { id, dict: dict.clone(), handle: name });
    }
    out
}

fn find<'a>(list: &'a [Entry], handle: &str) -> AppResult<&'a Entry> {
    list.iter()
        .find(|e| e.handle == handle)
        .ok_or_else(|| AppError::msg("Комментарий уже не найден на странице — список устарел, обновите его"))
}

fn numbers(object: Option<&Object>) -> Vec<f32> {
    object
        .and_then(|o| o.as_array().ok())
        .map(|items| items.iter().filter_map(|v| v.as_float().ok()).collect())
        .unwrap_or_default()
}

fn rect_of(dict: &Dictionary) -> Option<Rect> {
    let v = numbers(dict.get(b"Rect").ok());
    (v.len() == 4).then(|| Rect::new(v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])))
}

/// Рамки пометки в пространстве страницы: четырёхугольники `/QuadPoints`
/// охватывающими прямоугольниками или `/Rect`.
fn pdf_rects(dict: &Dictionary) -> Vec<Rect> {
    let quads = numbers(dict.get(b"QuadPoints").ok());
    if quads.len() >= 8 {
        return quads
            .chunks_exact(8)
            .map(|q| {
                let xs = [q[0], q[2], q[4], q[6]];
                let ys = [q[1], q[3], q[5], q[7]];
                Rect::new(
                    xs.iter().copied().fold(f32::INFINITY, f32::min),
                    ys.iter().copied().fold(f32::INFINITY, f32::min),
                    xs.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                    ys.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                )
            })
            .collect();
    }
    rect_of(dict).into_iter().collect()
}

fn colour_of(dict: &Dictionary) -> Option<String> {
    let v = numbers(dict.get(b"C").ok());
    let rgb = match v.as_slice() {
        [g] => [*g, *g, *g],
        [r, g, b] => [*r, *g, *b],
        [c, m, y, k] => [(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)],
        _ => return None,
    };
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(format!("#{:02x}{:02x}{:02x}", byte(rgb[0]), byte(rgb[1]), byte(rgb[2])))
}

/// `D:20261017140512+03'00'` → `2026-10-17T14:05:12`. Часовой пояс
/// отбрасывается: время показывается так, как его записал автор.
fn iso_date(value: &str) -> Option<String> {
    let digits: String = value.trim().trim_start_matches("D:").chars().take_while(char::is_ascii_digit).collect();
    if digits.len() < 8 {
        return None;
    }
    let part = |from: usize, to: usize| digits.get(from..to).unwrap_or("00").to_string();
    Some(format!(
        "{}-{}-{}T{}:{}:{}",
        part(0, 4),
        part(4, 6),
        part(6, 8),
        part(8, 10),
        part(10, 12),
        part(12, 14)
    ))
}

/// Действует ли «выполнено»: последнее по времени состояние ветки.
fn state_of(states: &[&Entry]) -> (bool, Option<String>) {
    let latest = states.iter().max_by(|a, b| {
        let key = |e: &Entry| e.modified().and_then(|m| iso_date(&m)).unwrap_or_default();
        key(a).cmp(&key(b)).then(a.id.cmp(&b.id))
    });
    match latest {
        Some(entry) => {
            let state = entry.name(b"State").unwrap_or_default();
            let done = matches!(state.as_str(), "Completed" | "Accepted" | "Marked");
            (done, entry.text(b"T"))
        }
        None => (false, None),
    }
}

/// Ветки одной страницы — без цитат.
fn page_threads(doc: &Document, page_id: ObjectId, page: u32) -> Vec<(ReviewThread, Vec<Rect>, bool)> {
    let list = entries(doc, page_id);
    let space = PageSpace::of(doc, page_id);
    let by_id: HashMap<ObjectId, &Entry> = list.iter().map(|e| (e.id, e)).collect();
    // Корень ветки: идём по `/IRT`, пока он ведёт к аннотации этой страницы.
    let root_of = |entry: &Entry| -> ObjectId {
        let mut at = entry.id;
        for _ in 0..64 {
            match by_id.get(&at).and_then(|e| e.reply_to()) {
                Some(parent) if by_id.contains_key(&parent) => at = parent,
                _ => break,
            }
        }
        at
    };

    let mut threads = Vec::new();
    for root in &list {
        if root.reply_to().is_some() || !MARKUP.contains(&root.subtype()) || EDITS.contains(&root.subtype()) {
            continue;
        }
        let descendants: Vec<&Entry> = list.iter().filter(|e| e.id != root.id && e.reply_to().is_some() && root_of(e) == root.id).collect();
        let states: Vec<&Entry> = descendants.iter().copied().filter(|e| e.is_state()).collect();
        let mut replies: Vec<&Entry> = descendants.iter().copied().filter(|e| !e.is_state()).collect();
        replies.sort_by_key(|e| e.modified().and_then(|m| iso_date(&m)).unwrap_or_default());

        let text = root.text(b"Contents").unwrap_or_default();
        let ours = root.handle.starts_with("review-");
        if text.trim().is_empty() && replies.is_empty() && !ours {
            continue;
        }
        let (done, state_author) = state_of(&states);
        let rects = pdf_rects(&root.dict);
        let kind = match root.subtype() {
            b"Highlight" if ours => "highlight".to_string(),
            b"Square" if ours => "area".to_string(),
            other => String::from_utf8_lossy(other).to_lowercase(),
        };
        threads.push((
            ReviewThread {
                id: root.handle.clone(),
                page,
                kind,
                rects: rects.iter().map(|r| space.view_of_pdf(*r)).collect(),
                quote: None,
                author: root.text(b"T"),
                text,
                modified: root.modified().and_then(|m| iso_date(&m)),
                color: colour_of(&root.dict),
                done,
                state_author,
                replies: replies
                    .iter()
                    .map(|e| ReviewComment {
                        id: e.handle.clone(),
                        author: e.text(b"T"),
                        text: e.text(b"Contents").unwrap_or_default(),
                        modified: e.modified().and_then(|m| iso_date(&m)),
                    })
                    .collect(),
            },
            rects,
            OVER_TEXT.contains(&root.subtype()),
        ));
    }
    threads.sort_by(|(a, _, _), (b, _, _)| {
        let top = |t: &ReviewThread| t.rects.first().map_or((0.0, 0.0), |r| (r.top, r.left));
        let (at, al) = top(a);
        let (bt, bl) = top(b);
        at.total_cmp(&bt).then(al.total_cmp(&bl))
    });
    threads
}

/// Цитата: текст страницы внутри рамок пометки — средствами PDFium, который
/// знает текст лучше нас. Рамки — в собственном пространстве страницы, как
/// и у `FPDFText_GetBoundedText`.
fn quote_of(text: &PdfPageText, rects: &[Rect]) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for r in rects {
        let piece = text.inside_rect(PdfRect::new_from_values(r.y0, r.x0, r.y1, r.x1));
        let piece = piece.split_whitespace().collect::<Vec<_>>().join(" ");
        if !piece.is_empty() {
            parts.push(piece);
        }
    }
    let joined = parts.join(" ");
    if joined.is_empty() {
        return None;
    }
    Some(if joined.chars().count() > QUOTE_LIMIT {
        joined.chars().take(QUOTE_LIMIT).collect::<String>() + "…"
    } else {
        joined
    })
}

/// Все ветки документа по страницам и сверху вниз.
pub fn list(source: &SourceRef) -> AppResult<Vec<ReviewThread>> {
    let input = source.as_path();
    let doc = pdfdoc::load(&input, source.password())?;
    let mut found: Vec<(ReviewThread, Vec<Rect>, bool)> = Vec::new();
    for (index, page_id) in pdfdoc::page_ids(&doc).into_iter().enumerate() {
        found.extend(page_threads(&doc, page_id, index as u32 + 1));
    }
    drop(doc);
    if found.iter().any(|(_, _, over)| *over) && pdfium_engine::is_available() {
        // Цитаты — не главное: не открылся PDFium — список всё равно нужен.
        if let Ok(document) = pdfium_engine::open(&input, source.password()) {
            let mut pages: Vec<u32> = found.iter().filter(|(_, _, over)| *over).map(|(t, _, _)| t.page).collect();
            pages.dedup();
            for number in pages {
                // Текстовый слой живёт, пока жива страница, — она и держится
                // здесь на все пометки листа.
                let Ok(page) = document.pages().get((number - 1) as i32) else { continue };
                let Ok(text) = page.text() else { continue };
                for (thread, rects, _) in found.iter_mut().filter(|(t, _, over)| *over && t.page == number) {
                    thread.quote = quote_of(&text, rects);
                }
            }
        }
    }
    Ok(found.into_iter().map(|(thread, _, _)| thread).collect())
}

// ---------------------------------------------------------------------------
// Запись
// ---------------------------------------------------------------------------

fn real(value: f32) -> Object {
    Object::Real(value)
}

fn rgb_operands(rgb: Rgb) -> Vec<Object> {
    vec![real(rgb.r), real(rgb.g), real(rgb.b)]
}

/// Дата в формате PDF: `D:ГГГГММДДччммсс+чч'мм'`.
fn pdf_date() -> Object {
    let now = chrono::Local::now();
    let offset = now.offset().local_minus_utc();
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.abs() / 60;
    let text = format!("D:{}{sign}{:02}'{:02}'", now.format("%Y%m%d%H%M%S"), minutes / 60, minutes % 60);
    Object::String(text.into_bytes(), lopdf::StringFormat::Literal)
}

fn new_name(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

fn literal(text: &str) -> Object {
    Object::String(text.as_bytes().to_vec(), lopdf::StringFormat::Literal)
}

/// Заменяет `/Annots` страницы. Массив кладётся в словарь страницы, а не
/// правится по ссылке: он бывает общим у нескольких страниц.
fn set_annots(doc: &mut Document, page_id: ObjectId, items: Vec<Object>) -> AppResult<()> {
    doc.get_dictionary_mut(page_id)?.set("Annots", Object::Array(items));
    Ok(())
}

fn append(doc: &mut Document, page_id: ObjectId, annotation: ObjectId) -> AppResult<()> {
    let mut items = annots(doc, page_id);
    items.push(Object::Reference(annotation));
    set_annots(doc, page_id, items)
}

/// Пустой внешний вид — у ответа и состояния, чтобы на странице их не было.
fn empty_appearance(doc: &mut Document) -> ObjectId {
    doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => Rect::new(0.0, 0.0, 1.0, 1.0).to_object(),
        },
        Vec::new(),
    ))
}

/// Вид пометки: форма в пространстве страницы, `/BBox` совпадает с `/Rect`.
fn appearance(doc: &mut Document, bbox: Rect, resources: Dictionary, ops: Vec<Operation>) -> AppResult<ObjectId> {
    let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
    let mut stream = Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => bbox.to_object(),
            "Resources" => resources,
        },
        bytes,
    );
    let _ = stream.compress();
    Ok(doc.add_object(stream))
}

/// Углы рамки интерфейса в пространстве страницы: левый верхний, правый
/// верхний, левый нижний, правый нижний — порядок `/QuadPoints`, которого
/// держатся Acrobat и pdf.js.
fn quad(space: &PageSpace, rect: ViewRect) -> [(f32, f32); 4] {
    let screen = space.from_view(rect);
    let at = |x: f32, y: f32| transform(space.to_pdf, x, y);
    [at(screen.x0, screen.y1), at(screen.x1, screen.y1), at(screen.x0, screen.y0), at(screen.x1, screen.y0)]
}

fn bounds(points: &[(f32, f32)]) -> Rect {
    let xs = points.iter().map(|p| p.0);
    let ys = points.iter().map(|p| p.1);
    Rect::new(
        xs.clone().fold(f32::INFINITY, f32::min),
        ys.clone().fold(f32::INFINITY, f32::min),
        xs.fold(f32::NEG_INFINITY, f32::max),
        ys.fold(f32::NEG_INFINITY, f32::max),
    )
}

/// Ставит пометку с комментарием.
pub fn add_mark(doc: &mut Document, page_id: ObjectId, mark: &ReviewMark) -> AppResult<String> {
    if mark.rects.is_empty() {
        return Err(AppError::msg("Пометке нужна хотя бы одна рамка"));
    }
    for rect in &mark.rects {
        super::check_view_rect(*rect, "Пометка")?;
    }
    if mark.text.trim().is_empty() {
        return Err(AppError::msg("Напишите, что здесь поправить: пустой комментарий не нужен никому"));
    }
    let space = PageSpace::of(doc, page_id);
    let colour = Rgb::parse(mark.color.as_deref().unwrap_or(COMMENT_COLOUR));
    let name = new_name("review");

    let mut dict = dictionary! {
        "Type" => "Annot",
        "P" => Object::Reference(page_id),
        "NM" => literal(&name),
        "T" => pdfdoc::text_string(mark.author.trim()),
        "Contents" => pdfdoc::text_string(mark.text.trim()),
        "Subj" => pdfdoc::text_string("Примечание"),
        "M" => pdf_date(),
        "CreationDate" => pdf_date(),
        "F" => Object::Integer(PRINT),
        "C" => Object::Array(rgb_operands(colour)),
    };

    let (rect, form) = match mark.kind {
        MarkKind::Text => {
            let quads: Vec<[(f32, f32); 4]> = mark.rects.iter().map(|r| quad(&space, *r)).collect();
            let all: Vec<(f32, f32)> = quads.iter().flatten().copied().collect();
            let rect = bounds(&all);
            // Маркер умножается на страницу: текст под ним остаётся чёрным.
            let mut ops = vec![
                Operation::new("gs", vec![Object::Name(b"GS0".to_vec())]),
                Operation::new("rg", rgb_operands(colour)),
            ];
            for [tl, tr, bl, br] in &quads {
                ops.push(Operation::new("m", vec![real(tl.0), real(tl.1)]));
                ops.push(Operation::new("l", vec![real(tr.0), real(tr.1)]));
                ops.push(Operation::new("l", vec![real(br.0), real(br.1)]));
                ops.push(Operation::new("l", vec![real(bl.0), real(bl.1)]));
                ops.push(Operation::new("h", vec![]));
            }
            ops.push(Operation::new("f", vec![]));
            let resources = dictionary! {
                "ExtGState" => dictionary! {
                    "GS0" => dictionary! { "Type" => "ExtGState", "BM" => "Multiply", "CA" => real(1.0), "ca" => real(1.0) },
                },
            };
            let form = appearance(doc, rect, resources, ops)?;
            dict.set("Subtype", Object::Name(b"Highlight".to_vec()));
            dict.set(
                "QuadPoints",
                Object::Array(quads.iter().flatten().flat_map(|(x, y)| [real(*x), real(*y)]).collect()),
            );
            (rect, form)
        }
        MarkKind::Area => {
            let corners: Vec<(f32, f32)> = quad(&space, mark.rects[0]).to_vec();
            let rect = bounds(&corners);
            let half = AREA_LINE / 2.0;
            let ops = vec![
                Operation::new("w", vec![real(AREA_LINE)]),
                Operation::new("RG", rgb_operands(colour)),
                Operation::new(
                    "re",
                    vec![real(rect.x0 + half), real(rect.y0 + half), real(rect.width() - AREA_LINE), real(rect.height() - AREA_LINE)],
                ),
                Operation::new("S", vec![]),
            ];
            let form = appearance(doc, rect, Dictionary::new(), ops)?;
            dict.set("Subtype", Object::Name(b"Square".to_vec()));
            dict.set("BS", dictionary! { "W" => real(AREA_LINE), "S" => "S" });
            (rect, form)
        }
    };
    dict.set("Rect", rect.to_object());
    dict.set("AP", dictionary! { "N" => Object::Reference(form) });
    let id = doc.add_object(dict);
    append(doc, page_id, id)?;
    Ok(name)
}

/// Аннотация-спутник ветки: ответ или состояние.
fn companion(doc: &mut Document, page_id: ObjectId, parent: &Entry, name: &str, author: &str, contents: &str, flags: i64) -> Dictionary {
    let form = empty_appearance(doc);
    dictionary! {
        "Type" => "Annot",
        "Subtype" => "Text",
        "P" => Object::Reference(page_id),
        "Rect" => rect_of(&parent.dict).unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0)).to_object(),
        "IRT" => Object::Reference(parent.id),
        "NM" => literal(name),
        "T" => pdfdoc::text_string(author.trim()),
        "Contents" => pdfdoc::text_string(contents),
        "M" => pdf_date(),
        "CreationDate" => pdf_date(),
        "F" => Object::Integer(flags),
        "Open" => Object::Boolean(false),
        "Name" => "Comment",
        "AP" => dictionary! { "N" => Object::Reference(form) },
    }
}

/// Ответ в ветке.
pub fn add_reply(doc: &mut Document, page_id: ObjectId, request: &ReviewReply) -> AppResult<String> {
    if request.text.trim().is_empty() {
        return Err(AppError::msg("Пустой ответ записывать незачем"));
    }
    let list = entries(doc, page_id);
    let parent = find(&list, &request.thread)?;
    if parent.is_state() {
        return Err(AppError::msg("Отвечать можно на комментарий, а не на отметку о выполнении"));
    }
    let name = new_name("review-reply");
    let mut dict = companion(doc, page_id, parent, &name, &request.author, request.text.trim(), REPLY_FLAGS);
    dict.set("RT", "R");
    let id = doc.add_object(dict);
    append(doc, page_id, id)?;
    Ok(name)
}

/// Отметка «выполнено»: своё состояние ветки правится, а не множится.
pub fn set_state(doc: &mut Document, page_id: ObjectId, request: &ReviewStateChange) -> AppResult<String> {
    let list = entries(doc, page_id);
    let parent = find(&list, &request.thread)?;
    let state: &[u8] = if request.done { b"Completed" } else { b"None" };
    let words = if request.done { "Выполнено" } else { "Не выполнено" };
    let contents = format!("{words} — {}", request.author.trim());

    let own = list.iter().find(|e| {
        e.reply_to() == Some(parent.id)
            && e.is_state()
            && e.handle.starts_with("review-state-")
            && e.name(b"StateModel").as_deref() == Some("Review")
    });
    if let Some(own) = own {
        let handle = own.handle.clone();
        let dict = doc.get_dictionary_mut(own.id)?;
        dict.set("State", Object::Name(state.to_vec()));
        dict.set("T", pdfdoc::text_string(request.author.trim()));
        dict.set("Contents", pdfdoc::text_string(&contents));
        dict.set("M", pdf_date());
        return Ok(handle);
    }
    let name = new_name("review-state");
    let mut dict = companion(doc, page_id, parent, &name, &request.author, &contents, STATE_FLAGS);
    dict.set("StateModel", Object::Name(b"Review".to_vec()));
    dict.set("State", Object::Name(state.to_vec()));
    let id = doc.add_object(dict);
    append(doc, page_id, id)?;
    Ok(name)
}

/// Новый текст комментария или ответа. Оформленный текст `/RC` снимается:
/// он показывался бы вместо нового `/Contents`.
pub fn edit_text(doc: &mut Document, page_id: ObjectId, request: &ReviewEdit) -> AppResult<String> {
    if request.text.trim().is_empty() {
        return Err(AppError::msg("Пустой комментарий — это удаление, а не правка"));
    }
    let list = entries(doc, page_id);
    let entry = find(&list, &request.id)?;
    let handle = entry.handle.clone();
    let dict = doc.get_dictionary_mut(entry.id)?;
    dict.set("Contents", pdfdoc::text_string(request.text.trim()));
    dict.remove(b"RC");
    dict.set("M", pdf_date());
    Ok(handle)
}

/// Снимает аннотацию вместе со всем, что на неё отвечает, и её окном.
///
/// Объекты заменяются на `null`, а не только теряют ссылку: на них бывает
/// ссылается дерево структуры, и тогда текст комментария уцелел бы в файле.
pub fn remove(doc: &mut Document, page_id: ObjectId, request: &ReviewRemoval) -> AppResult<String> {
    let list = entries(doc, page_id);
    let target = find(&list, &request.id)?;
    let handle = target.handle.clone();
    let mut doomed = vec![target.id];
    loop {
        let more: Vec<ObjectId> = list
            .iter()
            .filter(|e| !doomed.contains(&e.id))
            .filter(|e| {
                e.reply_to().is_some_and(|p| doomed.contains(&p))
                    || e.dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok()).is_some_and(|p| doomed.contains(&p))
            })
            .map(|e| e.id)
            .collect();
        if more.is_empty() {
            break;
        }
        doomed.extend(more);
    }
    let popups: Vec<ObjectId> = list
        .iter()
        .filter(|e| doomed.contains(&e.id))
        .filter_map(|e| e.dict.get(b"Popup").ok().and_then(|o| o.as_reference().ok()))
        .collect();
    doomed.extend(popups);
    let kept: Vec<Object> = annots(doc, page_id)
        .into_iter()
        .filter(|item| !item.as_reference().is_ok_and(|id| doomed.contains(&id)))
        .collect();
    set_annots(doc, page_id, kept)?;
    for id in doomed {
        if let Some(object) = doc.objects.get_mut(&id) {
            *object = Object::Null;
        }
    }
    Ok(handle)
}

/// Снимает ветки всего документа — выполненные или все. Чужие комментарии
/// тоже: «удалить все» значит все, а не только свои.
pub fn clear_threads(doc: &mut Document, done_only: bool) -> AppResult<u32> {
    let mut removed = 0u32;
    for (index, page_id) in pdfdoc::page_ids(doc).into_iter().enumerate() {
        let doomed: Vec<String> = page_threads(doc, page_id, index as u32 + 1)
            .into_iter()
            .filter(|(thread, _, _)| !done_only || thread.done)
            .map(|(thread, _, _)| thread.id)
            .collect();
        for id in doomed {
            remove(doc, page_id, &ReviewRemoval { page: index as u32 + 1, id })?;
            removed += 1;
        }
    }
    Ok(removed)
}

// ---------------------------------------------------------------------------
// Файловые обёртки для команд
// ---------------------------------------------------------------------------

/// Открывает документ, правит страницу и пишет результат в новый файл.
fn change(
    source: &SourceRef,
    page: u32,
    output: &Path,
    edit: impl FnOnce(&mut Document, ObjectId) -> AppResult<String>,
) -> AppResult<ReviewReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    let id = edit(&mut doc, page_id)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    Ok(ReviewReport { outcome: OpOutcome::single(output, total, timer.ms()), id })
}

pub fn add(source: &SourceRef, mark: &ReviewMark, output: &Path) -> AppResult<ReviewReport> {
    change(source, mark.page, output, |doc, page| add_mark(doc, page, mark))
}

pub fn reply(source: &SourceRef, request: &ReviewReply, output: &Path) -> AppResult<ReviewReport> {
    change(source, request.page, output, |doc, page| add_reply(doc, page, request))
}

pub fn state(source: &SourceRef, request: &ReviewStateChange, output: &Path) -> AppResult<ReviewReport> {
    change(source, request.page, output, |doc, page| set_state(doc, page, request))
}

pub fn edit(source: &SourceRef, request: &ReviewEdit, output: &Path) -> AppResult<ReviewReport> {
    change(source, request.page, output, |doc, page| edit_text(doc, page, request))
}

pub fn delete(source: &SourceRef, request: &ReviewRemoval, output: &Path) -> AppResult<ReviewReport> {
    change(source, request.page, output, |doc, page| remove(doc, page, request))
}

pub fn clear(source: &SourceRef, request: &ReviewClear, output: &Path) -> AppResult<ReviewClearReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let removed = clear_threads(&mut doc, request.done_only)?;
    if removed == 0 {
        return Err(AppError::msg(if request.done_only {
            "Выполненных правок нет — убирать нечего"
        } else {
            "Правок нет — убирать нечего"
        }));
    }
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    Ok(ReviewClearReport { outcome: OpOutcome::single(output, total, timer.ms()), removed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(rotate: i64) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let content = doc.add_object(Stream::new(dictionary! {}, b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET".to_vec()));
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 600.into(), 800.into()],
            "Rotate" => rotate,
            "Contents" => Object::Reference(content),
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font) } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1 }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id)
    }

    fn mark(kind: MarkKind, rects: Vec<ViewRect>) -> ReviewMark {
        ReviewMark { page: 1, kind, rects, text: "Поправить дату".into(), author: "Автор".into(), color: None }
    }

    fn view(left: f32, top: f32, width: f32, height: f32) -> ViewRect {
        ViewRect { left, top, width, height }
    }

    /// Пометка по тексту — `/Highlight` с четырёхугольниками и комментарием;
    /// список видит её на том же месте и с тем же текстом.
    #[test]
    fn a_text_mark_is_a_highlight_with_its_comment() {
        let (mut doc, page) = document(0);
        let rects = vec![view(72.0, 88.0, 40.0, 14.0), view(72.0, 104.0, 90.0, 14.0)];
        let name = add_mark(&mut doc, page, &mark(MarkKind::Text, rects.clone())).unwrap();
        let threads = page_threads(&doc, page, 1);
        assert_eq!(threads.len(), 1);
        let thread = &threads[0].0;
        assert_eq!((thread.id.as_str(), thread.kind.as_str()), (name.as_str(), "highlight"));
        assert_eq!(thread.text, "Поправить дату");
        assert_eq!(thread.author.as_deref(), Some("Автор"));
        assert_eq!(thread.color.as_deref(), Some(COMMENT_COLOUR));
        assert!(!thread.done && thread.replies.is_empty());
        for (seen, want) in thread.rects.iter().zip(&rects) {
            assert!((seen.left - want.left).abs() < 1e-3 && (seen.top - want.top).abs() < 1e-3, "{seen:?} против {want:?}");
            assert!((seen.width - want.width).abs() < 1e-3 && (seen.height - want.height).abs() < 1e-3);
        }
        let annot = entries(&doc, page).into_iter().next().unwrap();
        assert_eq!(annot.subtype(), b"Highlight");
        assert_eq!(numbers(annot.dict.get(b"QuadPoints").ok()).len(), 16);
        assert!(annot.dict.has(b"AP"));
    }

    /// На повёрнутом листе рамка возвращается в интерфейс той же, что ушла.
    #[test]
    fn an_area_mark_on_a_rotated_page_comes_back_in_place() {
        let (mut doc, page) = document(90);
        let rect = view(100.0, 50.0, 120.0, 60.0);
        add_mark(&mut doc, page, &mark(MarkKind::Area, vec![rect])).unwrap();
        let thread = &page_threads(&doc, page, 1)[0].0;
        assert_eq!(thread.kind, "area");
        let seen = thread.rects[0];
        assert!((seen.left - rect.left).abs() < 1e-3 && (seen.top - rect.top).abs() < 1e-3, "{seen:?}");
        assert!((seen.width - rect.width).abs() < 1e-3 && (seen.height - rect.height).abs() < 1e-3, "{seen:?}");
    }

    /// Ответы по порядку, отметка «выполнено» ставится и снимается, а своё
    /// состояние правится на месте, а не множится.
    #[test]
    fn replies_and_the_done_mark_live_in_the_thread() {
        let (mut doc, page) = document(0);
        let root = add_mark(&mut doc, page, &mark(MarkKind::Area, vec![view(10.0, 10.0, 50.0, 50.0)])).unwrap();
        let reply = add_reply(&mut doc, page, &ReviewReply { page: 1, thread: root.clone(), text: "Готово?".into(), author: "Анна".into() }).unwrap();
        let change = |done: bool| ReviewStateChange { page: 1, thread: root.clone(), done, author: "Анна".into() };
        let state = set_state(&mut doc, page, &change(true)).unwrap();
        let thread = &page_threads(&doc, page, 1)[0].0;
        assert!(thread.done);
        assert_eq!(thread.state_author.as_deref(), Some("Анна"));
        assert_eq!(thread.replies.len(), 1, "состояние не ответ: {:?}", thread.replies);
        assert_eq!((thread.replies[0].id.as_str(), thread.replies[0].text.as_str()), (reply.as_str(), "Готово?"));

        assert_eq!(set_state(&mut doc, page, &change(false)).unwrap(), state);
        assert!(!page_threads(&doc, page, 1)[0].0.done);
        assert_eq!(entries(&doc, page).len(), 3, "пометка, ответ и одно состояние");
        // Ответ и состояние на странице не рисуются: вид у них пустой.
        for entry in entries(&doc, page).iter().filter(|e| e.reply_to().is_some()) {
            let form = entry.dict.get(b"AP").unwrap().as_dict().unwrap().get(b"N").unwrap().as_reference().unwrap();
            assert!(doc.get_object(form).unwrap().as_stream().unwrap().content.is_empty());
        }
    }

    /// Ветка уходит целиком — с ответами и состояниями; ответ — один.
    #[test]
    fn removing_a_thread_takes_its_replies_with_it() {
        let (mut doc, page) = document(0);
        let first = add_mark(&mut doc, page, &mark(MarkKind::Area, vec![view(10.0, 10.0, 50.0, 50.0)])).unwrap();
        let second = add_mark(&mut doc, page, &mark(MarkKind::Area, vec![view(10.0, 300.0, 50.0, 50.0)])).unwrap();
        let reply = add_reply(&mut doc, page, &ReviewReply { page: 1, thread: first.clone(), text: "Да".into(), author: "А".into() }).unwrap();
        add_reply(&mut doc, page, &ReviewReply { page: 1, thread: first.clone(), text: "Нет".into(), author: "Б".into() }).unwrap();
        set_state(&mut doc, page, &ReviewStateChange { page: 1, thread: first.clone(), done: true, author: "А".into() }).unwrap();

        remove(&mut doc, page, &ReviewRemoval { page: 1, id: reply }).unwrap();
        assert_eq!(page_threads(&doc, page, 1)[0].0.replies.len(), 1);

        remove(&mut doc, page, &ReviewRemoval { page: 1, id: first }).unwrap();
        let left = page_threads(&doc, page, 1);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].0.id, second);
        assert_eq!(entries(&doc, page).len(), 1, "ответы и состояние ушли вслед за веткой");
    }

    /// Правка текста снимает устаревший `/RC`, пустой текст не принимается.
    #[test]
    fn editing_replaces_the_text_and_drops_rich_text() {
        let (mut doc, page) = document(0);
        let root = add_mark(&mut doc, page, &mark(MarkKind::Area, vec![view(10.0, 10.0, 50.0, 50.0)])).unwrap();
        let id = entries(&doc, page)[0].id;
        doc.get_dictionary_mut(id).unwrap().set("RC", literal("<body>старое</body>"));
        edit_text(&mut doc, page, &ReviewEdit { page: 1, id: root.clone(), text: "Новое".into() }).unwrap();
        assert_eq!(page_threads(&doc, page, 1)[0].0.text, "Новое");
        assert!(!doc.get_dictionary(id).unwrap().has(b"RC"));
        assert!(edit_text(&mut doc, page, &ReviewEdit { page: 1, id: root, text: "  ".into() }).is_err());
    }

    /// Чужой комментарий без `/NM` (из Acrobat) — тоже ветка, со своим именем
    /// по номеру объекта; пустая чужая рамка — нет.
    #[test]
    fn a_foreign_comment_is_a_thread_and_an_empty_frame_is_not() {
        let (mut doc, page) = document(0);
        let note = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Text", "Rect" => vec![10.into(), 10.into(), 30.into(), 30.into()],
            "Contents" => pdfdoc::text_string("Чужой комментарий"), "T" => pdfdoc::text_string("Acrobat"),
            "M" => literal("D:20250102030405Z"),
        });
        let frame = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Square", "Rect" => vec![10.into(), 10.into(), 30.into(), 30.into()],
        });
        let completed = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Text", "Rect" => vec![10.into(), 10.into(), 30.into(), 30.into()],
            "IRT" => Object::Reference(note), "StateModel" => "Review", "State" => "Accepted",
            "T" => pdfdoc::text_string("Acrobat"), "M" => literal("D:20250102030500Z"),
        });
        set_annots(&mut doc, page, vec![note.into(), frame.into(), completed.into()]).unwrap();
        let threads = page_threads(&doc, page, 1);
        assert_eq!(threads.len(), 1);
        let thread = &threads[0].0;
        assert_eq!(thread.id, format!("@{}-{}", note.0, note.1));
        assert_eq!(thread.kind, "text");
        assert!(thread.done, "«Accepted» у Acrobat — тоже выполнено");
        assert_eq!(thread.modified.as_deref(), Some("2025-01-02T03:04:05"));
        add_reply(&mut doc, page, &ReviewReply { page: 1, thread: thread.id.clone(), text: "Ответ".into(), author: "Я".into() }).unwrap();
        assert_eq!(page_threads(&doc, page, 1)[0].0.replies.len(), 1);
    }

    /// «Удалить выполненные» оставляет открытые, «удалить все» — ничего.
    #[test]
    fn clearing_takes_done_threads_or_all() {
        let (mut doc, page) = document(0);
        let open = add_mark(&mut doc, page, &mark(MarkKind::Area, vec![view(10.0, 10.0, 50.0, 50.0)])).unwrap();
        let done = add_mark(&mut doc, page, &mark(MarkKind::Area, vec![view(10.0, 300.0, 50.0, 50.0)])).unwrap();
        add_reply(&mut doc, page, &ReviewReply { page: 1, thread: done.clone(), text: "Сделано".into(), author: "А".into() }).unwrap();
        set_state(&mut doc, page, &ReviewStateChange { page: 1, thread: done, done: true, author: "А".into() }).unwrap();

        assert_eq!(clear_threads(&mut doc, true).unwrap(), 1);
        let left = page_threads(&doc, page, 1);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].0.id, open);
        assert_eq!(entries(&doc, page).len(), 1, "ответ и состояние ушли вместе с веткой");

        assert_eq!(clear_threads(&mut doc, false).unwrap(), 1);
        assert!(entries(&doc, page).is_empty());
    }

    #[test]
    fn dates_are_read_without_the_time_zone() {
        assert_eq!(iso_date("D:20261017140512+03'00'").as_deref(), Some("2026-10-17T14:05:12"));
        assert_eq!(iso_date("D:20261017").as_deref(), Some("2026-10-17T00:00:00"));
        assert_eq!(iso_date("вчера"), None);
    }
}
