//! Строки и абзацы страницы — правка строкой, а не показом.
//!
//! Показ ([`super::text`]) — это то, как текст порезала программа-источник:
//! строка, слово, а то и буква. Человек же видит строки. Здесь показы
//! собираются в строки **той же группировкой, что у текстового слоя**
//! (`ops::info::lines_by_direction`): из кодов показов получаются символы с
//! рамками, а слова и строки — повёрнутые, справа налево, с иероглифами —
//! собирает `info`. Второй группировки нет, и строка редактора читается так
//! же, как её выделяет просмотрщик.
//!
//! ## Команды
//!
//! * `editor_list_lines(source, page)` → [`PageLines`]: строки страницы с
//!   рамками, шрифтом, кеглем, цветом и номерами показов, из которых они
//!   собраны, и абзацы — списками номеров строк;
//! * `editor_replace_line(source, edit: LineEdit, output)` →
//!   [`LineEditReport`]: замена текста строки. `LineEdit.expected` — текст
//!   строки, который видел человек: изменилась страница — правка отвергается.
//!
//! ## Что меняется при замене
//!
//! Только то, что нужно. Прежний и новый текст сравниваются: общее начало и
//! общий конец остаются, а показы, в которые попала разница, переписываются —
//! первый получает новый текст своего куска, остальные снимаются (`TJ` из
//! одного числа: перо идёт как шло). Справить опечатку в слове значит
//! переписать один показ; соседние слова, их шрифт и разрядка остаются байт в
//! байт.
//!
//! Новый текст бывает шире или уже старого. Показы строки **после** правки
//! сдвигаются на разницу: кто продолжает перо правленого показа, сдвинется
//! сам, а поставленному своим `Td`/`Tm` спереди дописывается число `TJ`. Кто
//! сдвинется сам, а кому нужна поправка, видно по признаку `Show::chained` —
//! сдвиг передаётся по цепочке показов, пока её не оборвёт `Td`.
//!
//! Строку справа налево правка переписывает целиком своим шрифтом и
//! выравнивает по правому краю: порядок и формы арабских букв знает только
//! шейпинг, а подмножество шрифта документа для этого бесполезно.
//!
//! ## Новое оформление
//!
//! `LineEdit.style` меняет шрифт, кегль или цвет строки — Times New Roman на
//! Calibri, как в текстовом редакторе. Строка тогда переписывается целиком
//! выбранным шрифтом (установленным, `Calibri|bold`, или обобщённым) с левым
//! краем на месте — справа налево с правым, — а показы после неё сдвигаются
//! на разницу ширин, как при обычной правке. Шрифт документа здесь не годится
//! по определению: его и меняют.
//!
//! Цвет ставится перед строкой и **возвращается** после неё тем же
//! оператором, каким был задан (`cs`/`scn`, `g`, `k`), — внутри `BT` нет
//! `q`/`Q`, и без возврата перекрасился бы весь текст до конца потока.
//!
//! «Ложный полужирный» (та же строка второй раз со сдвигом) и невидимый слой
//! распознавания под строкой в группировку не попадают — как не попадают они
//! в текстовый слой PDFium — и правятся вслед за своей строкой: копия получает
//! тот же текст, слой распознавания под правленым показом снимается.
//!
//! ## Строки и колонки
//!
//! `info` собирает в строку всё, что стоит на одной базовой линии, — и две
//! колонки тоже. Для выделения это терпимо, для правки нет: сдвиг после
//! правки уехал бы в соседнюю колонку. Поэтому строка редактора рвётся на
//! промежутке, который шире [`COLUMN_GAP`] кегля **и** в [`COLUMN_RATIO`] раз
//! шире остальных промежутков строки, — если слова по обе его стороны
//! поставлены разными цепочками показов. Разрядка внутри одного показа строку
//! не рвёт, сколь бы широкой ни была, а у выключки по формату все промежутки
//! строки растут вместе.

use std::collections::HashSet;
use std::path::Path;

use lopdf::{Dictionary, Document, ObjectId};
use serde::{Deserialize, Serialize};

use super::text::{coincide, encode_same, erase, hex, number_bytes, own_font, page_text, same_font, EditMethod, FontInfo, PageText, Plan, Show, Target};
use super::tokens::{self, Op, Operand};
use super::{content, flow, transform, transform_rect, PageSpace, ViewRect};
use crate::error::{AppError, AppResult};
use crate::ops::info::{self, Direction, Glyph};
use crate::ops::layout::{
    self, hyphenated, starts_lowercase, AiArea, ColumnBounds, FrameChar, FrameKind, FrameLine,
    FrameRegion, PageFrames, TextFrameInfo,
};
use crate::ops::layout_ai::AiRegion;
use crate::ops::{columns, regions, OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::{FontFamily, TextFont};

/// Промежуток между колонками — не уже этого (в долях кегля). У LaTeX
/// колонки стоят в кегле друг от друга (`\columnsep` 10 pt при 10 pt), а
/// пробел между словами даже в растянутой строке редко шире половины кегля.
const COLUMN_GAP: f32 = 0.8;

/// И во столько раз шире остальных промежутков строки: у строки, выключенной
/// по формату, промежутки растут все разом, а колонку выдаёт один.
const COLUMN_RATIO: f32 = 2.5;

/// Обычный пробел — в долях кегля: с ним сравнивается промежуток, когда
/// других в строке нет.
const SPACE: f32 = 0.3;

/// Поправка меньше этого (в пунктах) не пишется: глаз её не различит, а
/// лишний оператор — это правка байтов, которые трогать незачем.
const SHIFT_EPSILON: f32 = 0.01;

// ---------------------------------------------------------------------------
// Для интерфейса
// ---------------------------------------------------------------------------

/// Строка текста страницы.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextLineItem {
    /// Номер строки на странице: по нему строку и заменяют.
    pub index: u32,
    /// Текст строки — так же, как его читает текстовый слой.
    pub text: String,
    pub rect: ViewRect,
    /// Номер абзаца в [`PageLines::paragraphs`].
    pub paragraph: u32,
    /// Шрифт первого показа строки — без метки подмножества.
    pub font: String,
    /// Кегль на бумаге первого показа строки.
    pub font_size: f32,
    pub color: Option<String>,
    /// Куда идёт строка на экране, градусы против часовой: 0 — как обычно,
    /// 90 — снизу вверх.
    pub angle: i32,
    /// Строка справа налево: арабская, еврейская.
    pub rtl: bool,
    /// Номера показов (`TextRun.index`), из которых строка собрана, в
    /// порядке чтения.
    pub fragments: Vec<u32>,
    /// Шрифты всех показов прочитаны — строку можно заменить.
    pub editable: bool,
}

/// Абзац: строки, которые продолжают друг друга.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextParagraph {
    pub index: u32,
    /// Номера строк сверху вниз.
    pub lines: Vec<u32>,
    pub rect: ViewRect,
    /// Текст абзаца: строки через пробел.
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageLines {
    pub page: u32,
    pub lines: Vec<TextLineItem>,
    pub paragraphs: Vec<TextParagraph>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineEdit {
    pub page: u32,
    /// [`TextLineItem::index`].
    pub line: u32,
    /// Текст строки, который видел человек.
    pub expected: String,
    /// Новый текст строки, без переводов строки.
    pub text: String,
    /// Шрифт на случай, когда шрифтом документа не выйдет. По умолчанию —
    /// обобщённая гарнитура по имени шрифта документа.
    #[serde(default)]
    pub font_family: Option<String>,
    /// Новое оформление строки. Задано — строка переписывается целиком.
    #[serde(default)]
    pub style: Option<LineStyle>,
}

/// Поиск и замена текста: что искать и на что менять.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextReplace {
    /// Страница: 0 — весь документ.
    pub page: u32,
    /// Что искать.
    pub find: String,
    /// На что менять.
    pub replace: String,
    /// Учитывать регистр.
    #[serde(default)]
    pub case_sensitive: bool,
    /// Заменять все совпадения в строке, а не только первое.
    #[serde(default = "default_true")]
    pub all: bool,
}

/// Итог поиска и замены.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextReplaceReport {
    pub outcome: OpOutcome,
    /// Сколько совпадений нашлось.
    pub found: u32,
    /// Сколько совпадений заменено.
    pub replaced: u32,
    /// Сколько совпадений осталось: строку не удалось переписать.
    pub skipped: u32,
    /// Страницы, где нашлись совпадения.
    pub pages: Vec<u32>,
}

/// Замена по умолчанию — по всем совпадениям.
fn default_true() -> bool {
    true
}

/// Оформление, которое получает строка целиком.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineStyle {
    /// Имя для ядра: обобщённая гарнитура (`serif-bold`) или установленный
    /// шрифт (`Calibri|bold|italic`) — как у блока текста.
    pub font_family: String,
    /// Кегль на бумаге, пункты. Пусто — прежний.
    #[serde(default)]
    pub font_size: Option<f32>,
    /// Цвет `#rrggbb`. Пусто — прежний.
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LineEditReport {
    pub outcome: OpOutcome,
    pub method: EditMethod,
    /// Сколько показов строки переписано или снято.
    pub changed: u32,
    /// Скольким показам после правки дописан сдвиг.
    pub shifted: u32,
    /// Сколько копий («ложный полужирный») переписано вслед за строкой.
    pub copies: u32,
    /// Сколько невидимых показов слоя распознавания снято.
    pub removed: u32,
}

/// Итог замены строки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineReplaced {
    pub method: EditMethod,
    pub changed: u32,
    pub shifted: u32,
    pub copies: u32,
    pub removed: u32,
}

// ---------------------------------------------------------------------------
// Разбор страницы
// ---------------------------------------------------------------------------

/// Откуда знак строки.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    /// Код показа.
    Code { show: usize, code: usize },
    /// Пробел между словами: его дал промежуток, в файле его может не быть.
    Join,
}

/// Кем показ приходится строкам.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Own,
    /// Тот же текст на том же месте, что у другого показа.
    CopyOf(usize),
    /// Невидимый показ поверх видимого — слой распознавания.
    ShadowOf(usize),
}

struct Line {
    chars: Vec<(char, Source)>,
    text: String,
    direction: Direction,
    /// Рамка в пространстве страницы PDF.
    rect: Rect,
    /// Кегль букв — для порогов абзаца.
    size: f32,
    rtl: bool,
    /// Показы, чьи знаки в строке, — в порядке чтения.
    owners: Vec<usize>,
    editable: bool,
}

struct Analysis<'a> {
    page: PageText<'a>,
    kinds: Vec<Kind>,
    lines: Vec<Line>,
    paragraphs: Vec<Vec<usize>>,
    rotation: i64,
    /// Границы колонки каждой строки в пространстве страницы PDF.
    columns: Vec<(f32, f32)>,
    /// Таблицы без нарисованных границ: ячейки по коридорам между столбцами.
    tables: Vec<regions::Region>,
    /// Таблица, нарисованная линиями: сетка её ячеек.
    ///
    /// По этой сетке строка рвётся на части: слова соседних ячеек стоят на
    /// одной базовой линии, и без разрыва одна рамка накрыла бы несколько
    /// столбцов сразу.
    grids: Vec<regions::TableRegion>,
    /// Нарисованное на странице: линейки и заливки.
    painted: regions::Painted,
}

fn is_blank(show: &Show) -> bool {
    show.text.as_deref().is_some_and(|t| t.chars().all(char::is_whitespace))
}

/// Копии и слой распознавания: в группировку они не идут, как не идут и в
/// текстовый слой PDFium, — иначе строка читалась бы дважды.
pub(crate) fn classify(shows: &[Show]) -> Vec<Kind> {
    let mut kinds = vec![Kind::Own; shows.len()];
    for j in 0..shows.len() {
        let (Some(b), Some(text)) = (shows[j].bbox, shows[j].text.as_deref()) else { continue };
        if text.trim().is_empty() {
            continue;
        }
        let copy = (0..j).find(|&i| {
            kinds[i] == Kind::Own
                && shows[i].text.as_deref() == Some(text)
                && shows[i].bbox.is_some_and(|a| coincide(a, b))
        });
        if let Some(i) = copy {
            kinds[j] = Kind::CopyOf(i);
        }
    }
    for j in 0..shows.len() {
        if kinds[j] != Kind::Own || !shows[j].invisible {
            continue;
        }
        let Some(b) = shows[j].bbox else { continue };
        let under = (0..shows.len()).find(|&i| {
            kinds[i] == Kind::Own && !shows[i].invisible && !is_blank(&shows[i]) && shows[i].bbox.is_some_and(|a| coincide(a, b))
        });
        if let Some(i) = under {
            kinds[j] = Kind::ShadowOf(i);
        }
    }
    kinds
}

/// Номер цепочки показов: следующий показ продолжает перо предыдущего, пока
/// цепочку не оборвёт `Td`, `Tm`, `T*` или `BT`.
fn chains(shows: &[Show]) -> Vec<usize> {
    let mut out = Vec::with_capacity(shows.len());
    for (i, show) in shows.iter().enumerate() {
        let id = match out.last() {
            Some(&last) if show.chained => last,
            Some(&last) => last + 1,
            None => i,
        };
        out.push(id);
    }
    out
}

/// Символы показов — для группировки `info`.
///
/// Порядок — порядок чтения, как у PDFium. Внутри показа коды идут слева
/// направо, и у арабской строки это обратный порядок; его переставляет
/// `info::reading_order` — по цепочке показов, а не по одному: слово, разрезанное
/// кернингом на два `Tj`, иначе развалилось бы надвое.
///
/// Код из нескольких букв (лигатура «fi», «لا») получает по куску своей рамки
/// на букву. Общая рамка у соседних букв для `info` — признак лигатуры PDFium,
/// которую тот отдаёт задом наперёд и которую `info` разворачивает обратно; у
/// нас буквы уже в порядке чтения.
fn feed(page: &PageText, kinds: &[Kind], chain: &[usize]) -> (Vec<Glyph>, Vec<(usize, usize)>) {
    let shows = &page.scanner.shows;
    let mut glyphs = Vec::new();
    let mut sources = Vec::new();
    // Конец последнего знака, его базовая линия и половина пробела его
    // шрифта: по ним судят, разделён ли следующий показ с предыдущим словом.
    let mut previous: Option<(usize, f32, f32, f32)> = None;
    let mut start = 0;
    while start < shows.len() {
        let mut end = start + 1;
        while end < shows.len() && chain[end] == chain[start] {
            end += 1;
        }
        let run: Vec<(usize, usize)> = (start..end)
            .filter(|&s| kinds[s] == Kind::Own)
            .flat_map(|s| (0..shows[s].codes.len()).map(move |c| (s, c)))
            .collect();
        start = end;

        let texts: Vec<String> = run.iter().map(|&(s, c)| code_text(&shows[s], c)).collect();
        let order: Vec<usize> = if texts.iter().any(|t| t.chars().any(info::is_rtl_letter)) {
            let pieces: Vec<&str> = texts.iter().map(String::as_str).collect();
            info::reading_order(&pieces, "")
        } else {
            (0..run.len()).collect()
        };
        for at in order {
            let (s, c) = run[at];
            let show = &shows[s];
            let code = &show.codes[c];
            let m = show.matrix;
            let font = page.scanner.fonts.get(&show.font);
            let (ascent, descent) = font.map_or((800.0, -200.0), |f| (f.ascent, f.descent));
            let (y0, y1) = (show.rise + descent / 1000.0 * show.size, show.rise + ascent / 1000.0 * show.size);
            let direction = Direction::of_glyph(m[0], m[1], m[2], m[3], show.size);
            let font_size = info::letter_height(direction, show.size, m[2], m[3]);
            let chars: Vec<char> = texts[at].chars().collect();
            let backwards = chars.iter().any(|&ch| info::is_rtl_letter(ch)) && !chars.iter().any(|ch| ch.is_alphabetic() && !info::is_rtl_letter(*ch));
            let n = chars.len().max(1) as f32;
            // Ширина в пунктах страницы: кегль, сжатие `Tz` и масштаб
            // матрицы показа.
            let scale = show.horizontal * m[0].abs().max(1e-6);
            let half = half_space(font, show.size, scale);
            // Пробел перед показом, поставленным отдельно: формула в строке,
            // слово другим шрифтом. Разрыв тут равен пробелу шрифта, и по
            // величине он с кернингом не отличим — меряем от половины пробеля.
            if direction == Direction::Right {
                if let Some((previous_show, end, baseline, previous_half)) = previous {
                    if previous_show != s {
                        let first = transform_rect(m, Rect::new(code.pen, y0, code.pen, y1));
                        let gap = first.x0 - end;
                        let same_line = (first.y0 - baseline).abs() <= show.size * 0.5;
                        // Порог — половина пробела. У двух шрифтов она разная:
                        // у математического пробел широкий, а разрыв между
                        // словами может быть сжат (строка вписывается по
                        // ширине), — поэтому берём меньшую из двух.
                        if gap >= previous_half.min(half) && gap <= show.size * 2.0 && same_line {
                            glyphs.push(Glyph {
                                ch: ' ',
                                rect: first,
                                ink_rect: None,
                                font_size,
                                style: 0,
                                index: glyphs.len(),
                                direction,
                                generated: false,
                            });
                            sources.push((s, c));
                        }
                    }
                }
            }
            // Пробел между словами: в файле его нет — он приходит разрывом
            // `TJ`, — и без него слово не оторвать от следующего: разрыв
            // такой же, как у букв внутри слова, и порог по геометрии его не
            // берёт. Знак без глифа, но с положением: по нему слово рвётся.
            if code.space_before {
                glyphs.push(Glyph {
                    ch: ' ',
                    rect: transform_rect(m, Rect::new(code.pen, y0, code.pen, y1)),
                    ink_rect: None,
                    font_size,
                    style: 0,
                    index: glyphs.len(),
                    direction,
                    generated: false,
                });
                sources.push((s, c));
            }
            for (k, ch) in chars.iter().enumerate() {
                let part = if backwards { chars.len() - 1 - k } else { k } as f32;
                let x0 = code.pen + code.advance * part / n;
                let x1 = code.pen + code.advance * (part + 1.0) / n;
                glyphs.push(Glyph {
                    ch: *ch,
                    rect: transform_rect(m, Rect::new(x0, y0, x1, y1)),
                    // Свой разбор потока чернил не знает: подсветка пойдёт по
                    // свободным границам знака.
                    ink_rect: None,
                    font_size,
                    // Начертание редактор не знает: шрифт здесь свой,
                    // собственный разбор потока чернил о шрифте не помнит.
                    style: 0,
                    index: glyphs.len(),
                    direction,
                    generated: false,
                });
                sources.push((s, c));
            }
            // Конец показа: по нему следующий показ поймёт, отделён ли он
            // от предыдущего слова. Показы внутри одной цепочки разрывов не
            // имеют — там пробел приходит разрывом `TJ`.
            if direction == Direction::Right {
                let end = transform_rect(
                    m,
                    Rect::new(code.pen + code.advance, y0, code.pen + code.advance, y1),
                );
                previous = Some((s, end.x1, end.y0, half));
            }
        }
    }
    (glyphs, sources)
}

/// Половина пробела шрифта в пунктах страницы.
///
/// Ширину пробела берём из метрики шрифта: у подмножества, где знака пробела
/// нет, в метрике сидит ноль — там берём четверть кегля. Пробел в файле
/// сжат (строка вписывается по ширине), поэтому половины пробела как
/// порога хватает: настоящий пробел больше половины, а кернинг внутри
/// слова — меньше.
///
/// `scale` — сжатие `Tz` вместе с масштабом матрицы показа.
fn half_space(font: Option<&FontInfo>, size: f32, scale: f32) -> f32 {
    let width = font
        .map(|font| font.width(32))
        .filter(|width| *width > 0.0 && *width < 1000.0)
        .unwrap_or(250.0);
    width / 1000.0 * size * scale / 2.0
}

/// Текст кода; нечитаемый — знак замены: строка с ним видна, но не правится.
fn code_text(show: &Show, code: usize) -> String {
    match (&show.text, &show.codes[code].text) {
        (Some(_), Some(text)) => text.clone(),
        _ => "\u{FFFD}".to_string(),
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::new(a.x0.min(b.x0), a.y0.min(b.y0), a.x1.max(b.x1), a.y1.max(b.y1))
}

/// Строка редактора из слов `info`: знаки с источниками.
fn make_line(segment: &[(Vec<usize>, &info::Word)], direction: Direction, glyphs: &[Glyph], sources: &[(usize, usize)], shows: &[Show]) -> Line {
    let mut chars = Vec::new();
    let mut matches = true;
    let mut rect: Option<Rect> = None;
    let mut sizes: Vec<f32> = Vec::new();
    for (n, (members, word)) in segment.iter().enumerate() {
        if n > 0 {
            chars.push((' ', Source::Join));
        }
        let read: String = members.iter().map(|&i| glyphs[i].ch).collect();
        matches &= read == word.text;
        for &i in members {
            let (show, code) = sources[i];
            chars.push((glyphs[i].ch, Source::Code { show, code }));
        }
        rect = Some(rect.map_or(word.rect, |r| union(r, word.rect)));
        sizes.push(word.font_size);
    }
    let text: String = chars.iter().map(|(c, _)| *c).collect();
    let mut owners: Vec<usize> = Vec::new();
    for (_, source) in &chars {
        if let Source::Code { show, .. } = source {
            if !owners.contains(show) {
                owners.push(*show);
            }
        }
    }
    // Сдвиг пишется числом `TJ`, а оно делится на кегль и сжатие.
    let movable = |s: usize| shows[s].size.abs() * shows[s].horizontal.abs() > 1e-6 && shows[s].matrix[0].hypot(shows[s].matrix[1]) > 1e-6;
    let readable = !text.contains('\u{FFFD}') && owners.iter().all(|&s| movable(s));
    sizes.sort_by(f32::total_cmp);
    Line {
        rtl: info::is_rtl_line(&text),
        size: sizes[sizes.len() / 2],
        text,
        chars,
        direction,
        rect: rect.unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0)),
        owners,
        editable: matches && readable,
    }
}

/// Строки `info` — в строки редактора: знаки с источниками, разрыв колонок.
fn build_lines(
    text_lines: Vec<info::TextLine>,
    glyphs: &[Glyph],
    sources: &[(usize, usize)],
    shows: &[Show],
    chain: &[usize],
    row_of: &mut Vec<usize>,
    grids: &[regions::TableRegion],
) -> Vec<Line> {
    let mut lines = Vec::new();
    for (row, text_line) in text_lines.iter().enumerate() {
        // Слово — знаки его отрезка номеров того же направления, без пробелов:
        // так его собирает `info::group_words`.
        let mut words: Vec<(Vec<usize>, &info::Word)> = Vec::new();
        for word in &text_line.words {
            let direction = glyphs[word.first_index].direction;
            let members: Vec<usize> = (word.first_index..=word.last_index)
                .filter(|&i| glyphs[i].direction == direction && !glyphs[i].ch.is_whitespace())
                .collect();
            if !members.is_empty() {
                words.push((members, word));
            }
        }
        let Some(direction) = words.first().map(|(m, _)| glyphs[m[0]].direction) else {
            continue;
        };

        let gaps: Vec<f32> = words
            .windows(2)
            .map(|pair| {
                let a = direction.to_line_space(pair[0].1.rect);
                let b = direction.to_line_space(pair[1].1.rect);
                (b.x0 - a.x1).max(a.x0 - b.x1)
            })
            .collect();
        let mut start = 0;
        for n in 1..=words.len() {
            let split = n == words.len() || {
                let (previous, last) = &words[n - 1];
                let (members, word) = &words[n];
                let gap = gaps[n - 1];
                let size = last.font_size.max(word.font_size).max(1.0);
                let mut others: Vec<f32> = gaps.iter().enumerate().filter(|&(i, _)| i != n - 1).map(|(_, g)| *g).collect();
                others.sort_by(f32::total_cmp);
                let usual = others.get(others.len() / 2).copied().unwrap_or(size * SPACE);
                let apart = chain[sources[*previous.last().unwrap()].0] != chain[sources[members[0]].0];
                // Ячейки таблицы: слова соседних ячеек стоят на одной базовой
                // линии, и без разрыва одна рамка накрыла бы несколько
                // столбцов сразу.
                let across = gap > 0.0 && cell_break(last.rect, word.rect, grids);
                across || (apart && gap > size * COLUMN_GAP && gap > usual * COLUMN_RATIO)
            };
            if split {
                lines.push(make_line(&words[start..n], direction, glyphs, sources, shows));
                row_of.push(row);
                start = n;
            }
        }
    }
    lines
}

/// Разные ячейки таблицы: строка перескакивает из одной ячейки в другую.
///
/// Соседние ячейки нарисованы по одной базовой линии, и слова их стоят рядом:
/// без разрыва редактор собрал бы их в одну рамку, а та накрыла бы несколько
/// столбцов.
fn cell_break(a: Rect, b: Rect, grids: &[regions::TableRegion]) -> bool {
    let cell_of = |rect: Rect| {
        let cx = (rect.x0 + rect.x1) / 2.0;
        let cy = (rect.y0 + rect.y1) / 2.0;
        grids
            .iter()
            .flat_map(|grid| grid.cells.iter())
            .position(|cell| {
                cx >= cell.rect.x0
                    && cx <= cell.rect.x1
                    && cy >= cell.rect.y0
                    && cy <= cell.rect.y1
            })
    };
    match (cell_of(a), cell_of(b)) {
        (Some(first), Some(second)) => first != second,
        _ => false,
    }
}

/// Геометрия строки в её собственной системе: текст идёт вдоль +X.
struct Shape {
    direction: Direction,
    x0: f32,
    x1: f32,
    bottom: f32,
    size: f32,
    rtl: bool,
    /// Строка кончается дефисом — слово перенесено по слогам.
    hyphen: bool,
    /// Строка начинается со строчной — продолжение разрезанного слова.
    lower: bool,
}

impl Shape {
    fn of(line: &Line) -> Shape {
        let r = line.direction.to_line_space(line.rect);
        Shape {
            direction: line.direction,
            x0: r.x0,
            x1: r.x1,
            bottom: r.y0,
            size: line.size.max(1.0),
            rtl: line.rtl,
            hyphen: hyphenated(line.chars.iter().map(|(ch, _)| ch)),
            lower: starts_lowercase(line.chars.iter().map(|(ch, _)| ch)),
        }
    }
}

/// Продолжает ли строка абзац — правило переводчика (`ops::layout`), только
/// в системе строки, где текст идёт вдоль +X: так оно работает и на
/// повёрнутых строках.
fn continues(previous: &Shape, current: &Shape, block: (f32, f32)) -> bool {
    if previous.direction != current.direction || previous.rtl != current.rtl {
        return false;
    }
    let size = previous.size.max(current.size);
    let gap = previous.bottom - current.bottom;
    // Выше предыдущей или на той же линии — другая колонка; вдвое дальше
    // обычного — пустая строка между абзацами.
    if gap <= size * 0.4 || gap > size * 2.0 {
        return false;
    }
    if (previous.size - current.size).abs() / size > 0.1 {
        return false;
    }
    let shared = (previous.x1.min(current.x1) - previous.x0.max(current.x0)).max(0.0);
    if shared / (previous.x1 - previous.x0).min(current.x1 - current.x0).max(0.01) < 0.3 {
        return false;
    }
    // Строка кончилась заметно раньше края — абзац кончился; красная строка у
    // следующей — начался новый. У строки справа налево края зеркальны.
    let (ended, indented) = if previous.rtl {
        (previous.x0 > block.0 + size * 2.0, current.x1 < previous.x1 - size * 1.2)
    } else {
        (previous.x1 < block.1 - size * 2.0, current.x0 > previous.x0 + size * 1.2)
    };
    // Перенос по слогам: короткая строка — не конец абзаца, слово разрезано.
    let hyphen = previous.hyphen && current.lower;
    (!ended || hyphen) && !indented
}

/// Абзацы: строка присоединяется к первому открытому абзацу, который она
/// продолжает. Не только к последнему — у двух колонок строки идут
/// вперемешку: левая, правая, левая.
fn paragraphs(lines: &[Line]) -> Vec<Vec<usize>> {
    let shapes: Vec<Shape> = lines.iter().map(Shape::of).collect();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, shape) in shapes.iter().enumerate() {
        let host = groups.iter().rposition(|group| {
            let block = group.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &i| (lo.min(shapes[i].x0), hi.max(shapes[i].x1)));
            continues(&shapes[*group.last().unwrap()], shape, block)
        });
        match host {
            Some(at) => groups[at].push(index),
            None => groups.push(vec![index]),
        }
    }
    groups
}

/// Границы колонки каждой строки — по разбивке страницы на колонки.
///
/// У одноколоночной страницы колонка одна: её края — края всего текста
/// страницы, к ним и прилипает рамка при перетаскивании.
fn column_bounds(
    rows: &[Vec<columns::Item>],
    split: &columns::Split,
    row_of: &[usize],
    lines: &[Line],
) -> Vec<(f32, f32)> {
    let extent = |band: usize| -> (f32, f32) {
        split.bands.get(band).map_or((f32::MAX, f32::MIN), |band| {
            band.rows.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &row| {
                rows.get(row).map_or((lo, hi), |items| {
                    items.iter().fold((lo, hi), |(lo, hi), item| {
                        (lo.min(item.rect.x0), hi.max(item.rect.x1))
                    })
                })
            })
        })
    };
    if split.count < 2 {
        let whole = lines
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), line| (lo.min(line.rect.x0), hi.max(line.rect.x1)));
        return vec![whole; lines.len()];
    }
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let band = split.band_of(row_of.get(index).copied().unwrap_or(0));
            let gutters = split.gutters_of(band);
            let column = split.column_at(band, line.rect.x0);
            let (band_left, band_right) = extent(band);
            let left = if column == 0 { band_left } else { gutters[column - 1].x1 };
            let right = if column >= gutters.len() { band_right } else { gutters[column].x0 };
            (left, right)
        })
        .collect()
}

fn analyse<'a>(doc: &'a Document, page_id: ObjectId, resources: &'a Dictionary) -> AppResult<Analysis<'a>> {
    let page = page_text(doc, page_id, resources)?;
    let shows = &page.scanner.shows;
    let kinds = classify(shows);
    let chain = chains(shows);
    let (glyphs, sources) = feed(&page, &kinds, &chain);
    let rotation = pdfdoc::page_rotation(doc, page_id);
    let text_lines = info::lines_by_direction(glyphs.clone(), Direction::upright(rotation));
    // Таблица, нарисованная линиями: её ячейки задают границы строк.
    let painted = regions::page_painted(doc, page_id);
    // Слова, а не строки: строка таблицы стоит на одной базовой линии со
    // словами соседних ячеек, и её середина ушла бы в соседнюю ячейку.
    let words: Vec<Rect> = text_lines
        .iter()
        .flat_map(|line| line.words.iter().map(|word| word.rect))
        .collect();
    let grids = regions::ruled_grids(&painted.rulings, &words);
    // Таблицы без нарисованных границ: ячейки по коридорам между столбцами.
    // Без них редактор не знает про такую таблицу: строки её ячеек склеиваются
    // в абзац по колонке страницы, и одна рамка получает текст двух столбцов.
    let tables = regions::page_tables(&info::probe_rows_of(&text_lines));
    // Колонки страницы — по словам строк, той же разбивкой, что у переводчика.
    let rows: Vec<Vec<columns::Item>> = text_lines
        .iter()
        .map(|line| {
            line.words
                .iter()
                .map(|word| columns::Item::new(word.rect, word.font_size))
                .collect()
        })
        .collect();
    let split = columns::plan(&rows);
    let mut row_of: Vec<usize> = Vec::new();
    let lines = build_lines(
        text_lines,
        &glyphs,
        &sources,
        shows,
        &chain,
        &mut row_of,
        &grids,
    );
    let columns = column_bounds(&rows, &split, &row_of, &lines);
    let paragraphs = paragraphs(&lines);
    Ok(Analysis {
        page,
        kinds,
        lines,
        paragraphs,
        rotation,
        columns,
        tables,
        grids,
        painted,
    })
}

fn degrees(direction: Direction) -> i64 {
    match direction {
        Direction::Right => 0,
        Direction::Up => 90,
        Direction::Left => 180,
        Direction::Down => 270,
    }
}

/// Строки и абзацы страницы.
pub fn page_lines(doc: &Document, page_id: ObjectId, page: u32) -> AppResult<PageLines> {
    let resources = pdfdoc::effective_resources(doc, page_id);
    let analysis = analyse(doc, page_id, &resources)?;
    let space = PageSpace::of(doc, page_id);
    let shows = &analysis.page.scanner.shows;
    let mut paragraph_of = vec![0u32; analysis.lines.len()];
    for (p, group) in analysis.paragraphs.iter().enumerate() {
        for &line in group {
            paragraph_of[line] = p as u32;
        }
    }
    let lines = analysis
        .lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let first = &shows[line.owners[0]];
            let m = first.matrix;
            TextLineItem {
                index: index as u32,
                text: line.text.clone(),
                rect: space.view_of_pdf(line.rect),
                paragraph: paragraph_of[index],
                font: analysis.page.scanner.fonts.get(&first.font).map(|f| f.base_font.clone()).unwrap_or_default(),
                font_size: first.size.abs() * m[2].hypot(m[3]),
                color: first.fill.map(hex),
                angle: (degrees(line.direction) - analysis.rotation).rem_euclid(360) as i32,
                rtl: line.rtl,
                fragments: line.owners.iter().map(|&s| s as u32).collect(),
                editable: line.editable,
            }
        })
        .collect();
    let paragraphs = analysis
        .paragraphs
        .iter()
        .enumerate()
        .map(|(index, group)| TextParagraph {
            index: index as u32,
            lines: group.iter().map(|&i| i as u32).collect(),
            rect: space.view_of_pdf(group.iter().map(|&i| analysis.lines[i].rect).reduce(union).unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0))),
            text: group.iter().map(|&i| analysis.lines[i].text.as_str()).collect::<Vec<_>>().join(" "),
        })
        .collect();
    Ok(PageLines { page, lines, paragraphs })
}

// ---------------------------------------------------------------------------
// Замена строки
// ---------------------------------------------------------------------------

/// Элемент массива `TJ`.
#[derive(Debug, Clone, PartialEq)]
enum Item {
    Codes(Vec<u8>),
    /// Сдвиг пера в тысячных кегля — как число в `TJ`: положительное влево.
    Move(f32),
}

/// Что встаёт на место показа, в который попала правка.
enum NewText {
    /// Шрифтом документа: элементы `TJ` и их ширина в пространстве текста.
    Same(Vec<Item>, f32),
    /// Своим шрифтом.
    Own(String),
}

/// Роль показа в правке.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    /// Остаётся на месте.
    Fixed,
    /// Стоит в строке после правки — сдвигается на разницу ширин.
    Follow,
    /// Снимается: его текст ушёл в первый показ или это слой распознавания.
    Erase,
    /// Получает новый текст.
    First,
}

/// Коды нового текста шрифтом документа.
///
/// Пробела в подмножестве шрифта часто нет вовсе: LaTeX и многие драйверы
/// печати ставят слова промежутками `TJ`. Тогда пробел нового текста — тоже
/// промежуток, шириной с промежутки этой строки, а не повод менять шрифт.
fn encode_items(font: &FontInfo, text: &str, seen: &HashSet<u32>, gap: f32) -> Option<Vec<Item>> {
    if let Some(bytes) = encode_same(font, text, seen) {
        return Some(vec![Item::Codes(bytes)]);
    }
    let mut items = Vec::new();
    for (n, word) in text.split(' ').enumerate() {
        if n > 0 {
            items.push(Item::Move(-gap));
        }
        if !word.is_empty() {
            items.push(Item::Codes(encode_same(font, word, seen)?));
        }
    }
    Some(items)
}

/// Ширина элементов `TJ` в пространстве текста — как её посчитает сканер.
fn items_advance(font: &FontInfo, show: &Show, items: &[Item]) -> f32 {
    let mut pen = 0.0;
    for item in items {
        match item {
            Item::Codes(bytes) => {
                for code in font.codes(bytes) {
                    let word = if font.code_len == 1 && code == 32 { show.word_spacing } else { 0.0 };
                    pen += (font.width(code) / 1000.0 * show.size + show.char_spacing + word) * show.horizontal;
                }
            }
            Item::Move(n) => pen -= n / 1000.0 * show.size * show.horizontal,
        }
    }
    pen
}

/// Переходы строки `'` и `"`: в переписанном показе они идут первыми.
fn line_moves(target: &Target) -> Vec<u8> {
    let mut out = Vec::new();
    if target.operator == "\"" {
        for (operand, operator) in target.operands.iter().take(2).zip(["Tw", "Tc"]) {
            out.extend(number_bytes(operand.number().unwrap_or(0.0)));
            out.push(b' ');
            out.extend_from_slice(operator.as_bytes());
            out.push(b' ');
        }
    }
    if target.operator == "'" || target.operator == "\"" {
        out.extend_from_slice(b"T* ");
    }
    out
}

/// Показ из элементов `TJ`. Без сдвигов и из одной строки — тем же
/// оператором, что был: правка тогда меняет только строку.
fn items_bytes(target: &Target, lead: f32, items: &[Item]) -> Vec<u8> {
    let mut merged: Vec<Item> = Vec::new();
    for item in std::iter::once(Item::Move(lead)).chain(items.iter().cloned()) {
        match (merged.last_mut(), item) {
            (Some(Item::Codes(a)), Item::Codes(b)) => a.extend(b),
            (Some(Item::Move(a)), Item::Move(b)) => *a += b,
            (_, item) => merged.push(item),
        }
    }
    merged.retain(|item| !matches!(item, Item::Move(n) if n.abs() < 1e-3) && !matches!(item, Item::Codes(b) if b.is_empty()));
    let mut out = line_moves(target);
    match merged.as_slice() {
        [Item::Codes(bytes)] => return same_font(target, bytes),
        // Текст стёрт целиком: остаётся только переход строки, если он был.
        [] => {
            out.pop();
            return out;
        }
        _ => {}
    }
    out.push(b'[');
    for (n, item) in merged.iter().enumerate() {
        if n > 0 {
            out.push(b' ');
        }
        match item {
            Item::Codes(bytes) => out.extend(tokens::write_string(bytes)),
            Item::Move(value) => out.extend(number_bytes(*value)),
        }
    }
    out.extend_from_slice(b"] TJ");
    out
}

/// Элементы показа как есть — для сдвига без правки текста.
fn original_items(target: &Target) -> Vec<Item> {
    let shown = match target.operator.as_str() {
        "TJ" => target.operands.first(),
        "\"" => target.operands.get(2),
        _ => target.operands.first(),
    };
    match shown {
        Some(Operand::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                Operand::String(bytes) => Some(Item::Codes(bytes.clone())),
                Operand::Number(n) => Some(Item::Move(*n)),
                _ => None,
            })
            .collect(),
        Some(Operand::String(bytes)) => vec![Item::Codes(bytes.clone())],
        _ => Vec::new(),
    }
}

fn target_of(page: &PageText, show: &Show) -> Target {
    Target {
        primary: false,
        span: show.span.clone(),
        operator: show.operator.clone(),
        operands: page.ops[show.op].operands.clone(),
        font: show.font.clone(),
        size: show.size,
        rise: show.rise,
        horizontal: show.horizontal,
        advance: show.advance,
        plan: Plan::Erase,
    }
}

/// Длина единицы пространства текста на странице — вдоль строки.
fn scale(show: &Show) -> f32 {
    show.matrix[0].hypot(show.matrix[1])
}

/// Сдвиг в пунктах страницы → число `TJ` показа.
fn thousandths(show: &Show, shift: f32) -> AppResult<f32> {
    let unit = scale(show) * show.size * show.horizontal;
    if unit.abs() < 1e-6 {
        return Err(AppError::msg("Показ с нулевым кеглем или сжатием не сдвинуть"));
    }
    Ok(-shift / unit * 1000.0)
}

/// Всё, что решено о правке, пока документ открыт только на чтение.
struct Prepared {
    raw: Vec<u8>,
    shows: Vec<Show>,
    targets: Vec<Target>,
    roles: Vec<Role>,
    /// Новый текст для первого показа и его копий.
    new_texts: Vec<(usize, NewText)>,
    /// Шрифт на случай `NewText::Own` и его кегль.
    family: String,
    /// Начало первого показа и конец последнего — вдоль строки, в пунктах.
    span_start: f32,
    span_end: f32,
    /// Где должен начаться новый текст строки слева направо.
    anchor: f32,
    /// Строка справа налево: держим правый край.
    rtl: bool,
    /// Новый кегль на бумаге и цвет — у переписанной целиком строки.
    style_size: Option<f32>,
    style_color: Option<[f32; 3]>,
    /// Как вернуть цвет заливки после строки — по показам.
    fills: Vec<Vec<u8>>,
    removed: u32,
    copies: u32,
    changed: u32,
}

fn along(unit: (f32, f32), point: (f32, f32)) -> f32 {
    unit.0 * point.0 + unit.1 * point.1
}

fn start_of(show: &Show) -> (f32, f32) {
    transform(show.matrix, 0.0, 0.0)
}

fn end_of(show: &Show) -> (f32, f32) {
    transform(show.matrix, show.advance, 0.0)
}

fn prepare(doc: &Document, page_id: ObjectId, resources: &Dictionary, edit: &LineEdit) -> AppResult<Prepared> {
    let analysis = analyse(doc, page_id, resources)?;
    let page = &analysis.page;
    let shows = &page.scanner.shows;
    let line = analysis
        .lines
        .get(edit.line as usize)
        .ok_or_else(|| AppError::msg(format!("Строки №{} на странице нет", edit.line)))?;
    if line.text != edit.expected {
        return Err(AppError::msg("Текст на странице уже другой — обновите страницу и повторите правку"));
    }
    if !line.editable {
        return Err(AppError::msg("Шрифт этой строки не прочесть — заменить её нельзя"));
    }
    if edit.text.contains(['\n', '\r']) {
        return Err(AppError::msg("Строка заменяется строкой: переводов строки в новом тексте быть не может"));
    }
    // Удаление строки оформления не требует: его и не будет.
    let style = edit.style.as_ref().filter(|_| !edit.text.is_empty());
    if edit.text == line.text && style.is_none() {
        return Err(AppError::msg("Новый текст совпадает с прежним — записывать нечего"));
    }
    let style_size = match style.and_then(|s| s.font_size) {
        Some(size) if !(1.0..=500.0).contains(&size) => {
            return Err(AppError::msg(format!("Кегль {size} пт вне разумного: от 1 до 500")));
        }
        size => size,
    };
    let style_color = match style.and_then(|s| s.color.as_deref()) {
        Some(color) => Some(parse_hex(color).ok_or_else(|| AppError::msg(format!("Цвет «{color}» не разобрать: нужен вид #rrggbb")))?),
        None => None,
    };
    let restyle = style.is_some();

    let old: Vec<char> = line.chars.iter().map(|(c, _)| *c).collect();
    let new: Vec<char> = edit.text.chars().collect();
    let owner = |i: usize| match line.chars[i].1 {
        Source::Code { show, .. } => Some(show),
        Source::Join => None,
    };
    let first_position = |show: usize| (0..old.len()).find(|&i| owner(i) == Some(show));
    let rtl = line.rtl || new.iter().any(|&c| info::is_rtl_letter(c));

    // Разница: общее начало и общий конец остаются как были. Новое
    // оформление получает строка целиком.
    let (a, b) = if rtl || restyle {
        (0, old.len())
    } else {
        let prefix = old.iter().zip(&new).take_while(|(x, y)| x == y).count();
        let room = old.len().min(new.len()) - prefix;
        let suffix = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(x, y)| x == y).count();
        (prefix, old.len() - suffix)
    };
    let middle: String = new[a..new.len() - (old.len() - b)].iter().collect();

    // Показы, в которые попала разница, — сплошным отрезком строки.
    let mut affected: HashSet<usize> = (a..b).filter_map(owner).collect();
    if affected.is_empty() {
        let anchor = (a < old.len()).then(|| owner(a)).flatten().or_else(|| a.checked_sub(1).and_then(owner));
        affected.insert(anchor.ok_or_else(|| AppError::msg("Строка пуста — править нечего"))?);
    }
    let (lo, hi) = loop {
        let positions: Vec<usize> = (0..old.len()).filter(|&i| owner(i).is_some_and(|s| affected.contains(&s))).collect();
        let (lo, hi) = (positions[0], *positions.last().unwrap());
        let extra: Vec<usize> = (lo..=hi).filter_map(owner).filter(|s| !affected.contains(s)).collect();
        if extra.is_empty() {
            break (lo, hi);
        }
        affected.extend(extra);
    };
    let (s0, e0) = (a.min(lo), b.max(hi + 1));
    let span: String = old[s0..a].iter().collect::<String>() + &middle + &old[b..e0].iter().collect::<String>();

    let mut ordered: Vec<usize> = affected.iter().copied().collect();
    ordered.sort_by_key(|&s| first_position(s));
    let unit = {
        let m = shows[ordered[0]].matrix;
        let length = m[0].hypot(m[1]).max(1e-6);
        (m[0] / length, m[1] / length)
    };
    // Справа налево новый текст пишется в показ, что левее всех, — с него
    // перо и идёт.
    let first = if rtl {
        *ordered.iter().min_by(|&&x, &&y| along(unit, start_of(&shows[x])).total_cmp(&along(unit, start_of(&shows[y])))).unwrap()
    } else {
        ordered[0]
    };
    let last = *ordered.last().unwrap();

    // Пробелы и прочее по краям показов, которых нет в словах, остаются.
    let in_line = |show: usize| -> Vec<usize> {
        line.chars
            .iter()
            .filter_map(|(_, src)| match src {
                Source::Code { show: s, code } if *s == show => Some(*code),
                _ => None,
            })
            .collect()
    };
    let text_of = |show: usize, codes: std::ops::Range<usize>| -> String { codes.map(|c| code_text(&shows[show], c)).collect() };
    let new_text = if rtl {
        edit.text.clone()
    } else {
        let head = in_line(first).into_iter().min().unwrap_or(0);
        let tail = in_line(last).into_iter().max().map_or(shows[last].codes.len(), |c| c + 1);
        text_of(first, 0..head) + &span + &text_of(last, tail..shows[last].codes.len())
    };

    // Промежуток для пробелов: медиана промежутков между словами строки.
    let mut gaps: Vec<f32> = Vec::new();
    for i in 1..old.len().saturating_sub(1) {
        if let (Source::Join, Source::Code { show: ps, code: pc }, Source::Code { show: ns, code: nc }) =
            (line.chars[i].1, line.chars[i - 1].1, line.chars[i + 1].1)
        {
            let (p, n) = (&shows[ps], &shows[ns]);
            let end = along(unit, transform(p.matrix, p.codes[pc].pen + p.codes[pc].advance, 0.0));
            let start = along(unit, transform(n.matrix, n.codes[nc].pen, 0.0));
            gaps.push((start - end).abs());
        }
    }
    gaps.sort_by(f32::total_cmp);
    let host = &shows[first];
    let gap = gaps
        .get(gaps.len() / 2)
        .map(|g| g / (scale(host) * host.size * host.horizontal).abs().max(1e-6) * 1000.0)
        .unwrap_or(250.0)
        .clamp(100.0, 1000.0);

    // Новый текст — первому показу и его копиям.
    let family = match style {
        Some(style) => style.font_family.clone(),
        None => edit.font_family.clone().unwrap_or_else(|| {
            page.scanner.fonts.get(&host.font).map(|f| f.base_font.clone()).unwrap_or_default()
        }),
    };
    let mut new_texts = Vec::new();
    for (s, show) in shows.iter().enumerate() {
        if s != first && analysis.kinds[s] != Kind::CopyOf(first) {
            continue;
        }
        let font = page.scanner.fonts.get(&show.font).ok_or_else(|| AppError::msg("Шрифт показа не найден"))?;
        let seen: HashSet<u32> = shows.iter().filter(|o| o.font == show.font).flat_map(|o| font.codes(&o.bytes)).collect();
        let encoded = if rtl || restyle { None } else { encode_items(font, &new_text, &seen, gap) };
        new_texts.push((
            s,
            match encoded {
                Some(items) => {
                    let width = items_advance(font, show, &items);
                    NewText::Same(items, width)
                }
                None => NewText::Own(new_text.clone()),
            },
        ));
    }

    // Роли: кто переписывается, кто снимается, кто сдвигается.
    let role_of_owner = |s: usize| {
        if s == first {
            Role::First
        } else if affected.contains(&s) {
            Role::Erase
        } else if first_position(s).is_some_and(|p| p > hi) {
            Role::Follow
        } else {
            Role::Fixed
        }
    };
    let span_start = along(unit, start_of(&shows[first]));
    let mut span_end = ordered.iter().map(|&s| along(unit, end_of(&shows[s]))).fold(f32::MIN, f32::max);
    // Правка кончается пробелом между словами — она забирает и промежуток до
    // следующего слова: иначе после удаления слова от двух промежутков
    // остались бы оба.
    if b > a && b < old.len() && line.chars[b - 1].1 == Source::Join {
        if let Source::Code { show, code } = line.chars[b].1 {
            let next = &shows[show];
            span_end = span_end.max(along(unit, transform(next.matrix, next.codes[code].pen, 0.0)));
        }
    }
    // Начинается пробелом — забирает промежуток перед собой: новый текст
    // встаёт вплотную к предыдущему слову.
    let mut anchor = span_start;
    if b > a && a > 0 && a == s0 && line.chars[a].1 == Source::Join {
        if let Source::Code { show, code } = line.chars[a - 1].1 {
            let previous = &shows[show];
            let end = previous.codes[code].pen + previous.codes[code].advance;
            anchor = anchor.min(along(unit, transform(previous.matrix, end, 0.0)));
        }
    }
    let band = line.direction.to_line_space(line.rect);
    let mut roles = Vec::with_capacity(shows.len());
    let (mut removed, mut copies) = (0u32, 0u32);
    for (s, show) in shows.iter().enumerate() {
        let role = match analysis.kinds[s] {
            _ if line.owners.contains(&s) => role_of_owner(s),
            Kind::CopyOf(o) if line.owners.contains(&o) => {
                let role = role_of_owner(o);
                if matches!(role, Role::First | Role::Erase) {
                    copies += 1;
                }
                role
            }
            Kind::ShadowOf(o) if line.owners.contains(&o) => {
                if affected.contains(&o) {
                    removed += 1;
                    Role::Erase
                } else {
                    role_of_owner(o)
                }
            }
            // Пустой показ на строке: пробел между словами, поставленный
            // отдельным `Tj`. Внутри правки он снимается — пробел уже в новом
            // тексте, — после неё едет со строкой.
            Kind::Own if is_blank(show) && !rtl => {
                let own = show.bbox.map(|r| line.direction.to_line_space(r));
                let on_line = own.is_some_and(|r| {
                    let shared = (r.y1.min(band.y1) - r.y0.max(band.y0)).max(0.0);
                    shared > 0.5 * r.height().max(0.01)
                });
                let at = along(unit, start_of(show));
                if !on_line || at < span_start - SHIFT_EPSILON {
                    Role::Fixed
                } else if at < span_end - SHIFT_EPSILON {
                    Role::Erase
                } else {
                    Role::Follow
                }
            }
            _ => Role::Fixed,
        };
        roles.push(role);
    }
    let changed = roles.iter().enumerate().filter(|(s, r)| line.owners.contains(s) && matches!(r, Role::First | Role::Erase)).count() as u32;
    let fills = shows
        .iter()
        .map(|show| {
            if show.fill_ops.is_empty() {
                return b"0 g".to_vec();
            }
            let mut out = Vec::new();
            for &op in &show.fill_ops {
                if !out.is_empty() {
                    out.push(b' ');
                }
                out.extend_from_slice(&page.raw[page.ops[op].span.clone()]);
            }
            out
        })
        .collect();

    Ok(Prepared {
        raw: page.raw.clone(),
        targets: shows.iter().map(|s| target_of(page, s)).collect(),
        shows: shows.clone(),
        roles,
        new_texts,
        family,
        span_start,
        span_end,
        anchor,
        rtl,
        style_size,
        style_color,
        fills,
        removed,
        copies,
        changed,
    })
}

/// `#rrggbb` → доли единицы.
fn parse_hex(color: &str) -> Option<[f32; 3]> {
    let digits = color.trim().strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok().map(|v| v as f32 / 255.0);
    Some([channel(0)?, channel(2)?, channel(4)?])
}

/// Кегль `Tf`, при котором текст показа выйдет на бумаге кеглем `paper`.
///
/// Кегль на бумаге — `Tf`, умноженный на длину образа вертикали матрицы
/// (так его отдаёт `TextLineItem::font_size`); знак `Tf` сохраняется —
/// отрицательный кегль переворачивает глифы, и это часть вёрстки.
fn tf_for_paper(show: &Show, paper: f32) -> f32 {
    let unit = show.matrix[2].hypot(show.matrix[3]);
    if unit < 1e-6 {
        return show.size;
    }
    let sign = if show.size < 0.0 { -1.0 } else { 1.0 };
    sign * paper / unit
}

/// Заменяет текст строки.
pub fn replace_line(doc: &mut Document, page_id: ObjectId, edit: &LineEdit) -> AppResult<LineReplaced> {
    let resources = pdfdoc::effective_resources(doc, page_id);
    let prepared = prepare(doc, page_id, &resources, edit)?;
    let Prepared { raw, shows, targets, roles, new_texts, family, span_start, span_end, anchor, rtl, style_size, style_color, fills, removed, copies, changed } = prepared;
    // Кегль `Tf` своего текста у показа: новый, если его задали.
    let own_size = |show: &Show| style_size.map_or(show.size, |paper| tf_for_paper(show, paper));

    // Свой шрифт — один на первый показ и копии, и только если понадобился.
    let own_text = new_texts.iter().find_map(|(_, t)| match t {
        NewText::Own(text) => Some(text.clone()),
        NewText::Same(..) => None,
    });
    let mut own: Option<(TextFont, String, bool)> = None;
    if let Some(text) = &own_text {
        let mut font = flow::font_for(&family, text);
        font.prepare(text);
        let font_id = font.install(doc)?;
        let name = pdfdoc::free_resource_name(doc, page_id, "Font", "MPED");
        pdfdoc::add_page_resource(doc, page_id, "Font", &name, font_id)?;
        // Простой шрифт пишет пробел однобайтовым кодом 32, и к нему
        // применяется `Tw`; у Type0 — нет (9.3.3).
        let single_byte = doc
            .get_dictionary(font_id)
            .ok()
            .and_then(|d| d.get(b"Subtype").ok())
            .and_then(|o| o.as_name().ok())
            != Some(&b"Type0"[..]);
        own = Some((font, name, single_byte));
    }

    // Ширина нового текста в пространстве текста показа.
    let advance_of = |show: &Show, text: &NewText| -> f32 {
        match (text, &own) {
            (NewText::Same(_, width), _) => *width,
            (NewText::Own(text), Some((font, _, single_byte))) => {
                let spaces = if *single_byte { text.chars().filter(|&c| c == ' ').count() as f32 } else { 0.0 };
                (font.width(text, own_size(show)) + show.char_spacing * font.glyph_count(text) as f32 + show.word_spacing * spaces) * show.horizontal
            }
            (NewText::Own(_), None) => 0.0,
        }
    };
    let first = new_texts.first().map(|(s, _)| *s).ok_or_else(|| AppError::msg("Внутренняя ошибка: нет показа для нового текста"))?;
    let new_width = advance_of(&shows[first], &new_texts[0].1) * scale(&shows[first]);
    // Строка слева направо держит левый край, и всё после правки сдвигается
    // на разницу. Справа налево — держит правый край: сдвигается начало.
    let start = if rtl { span_end - new_width } else { anchor };
    let first_lead = start - span_start;
    let delta = start + new_width - span_end;

    // Сдвиг передаётся по цепочке показов; поправка нужна тому, кто уехал не
    // туда, куда должен.
    let mut corrections = vec![0.0f32; shows.len()];
    let mut carried = 0.0f32;
    for (s, show) in shows.iter().enumerate() {
        let inherited = if show.chained { carried } else { 0.0 };
        let (desired, own_delta) = match roles[s] {
            Role::First => {
                let width = new_texts.iter().find(|(t, _)| *t == s).map_or(show.advance, |(_, t)| advance_of(show, t));
                (Some(first_lead), (width - show.advance) * scale(show))
            }
            Role::Erase => (None, 0.0),
            Role::Follow => (Some(delta), 0.0),
            Role::Fixed => (Some(0.0), 0.0),
        };
        let correction = desired.map(|d| d - inherited).filter(|c| c.abs() > SHIFT_EPSILON).unwrap_or(0.0);
        corrections[s] = correction;
        carried = inherited + correction + own_delta;
    }

    // Новые байты — с конца потока к началу: замена не сдвигает тех, что раньше.
    let mut method = EditMethod::SameFont;
    let mut shifted = 0u32;
    let mut replacements: Vec<(std::ops::Range<usize>, Vec<u8>)> = Vec::new();
    for (s, show) in shows.iter().enumerate() {
        let target = &targets[s];
        let lead = if corrections[s] != 0.0 { thousandths(show, corrections[s])? } else { 0.0 };
        let bytes = match roles[s] {
            Role::First => match new_texts.iter().find(|(t, _)| *t == s).map(|(_, t)| t) {
                Some(NewText::Same(items, _)) => items_bytes(target, lead, items),
                Some(NewText::Own(text)) => {
                    let Some((font, name, _)) = &own else {
                        return Err(AppError::msg("Внутренняя ошибка: свой шрифт не поставлен"));
                    };
                    if s == first {
                        method = EditMethod::NewFont;
                    }
                    let mut out = line_moves(target);
                    if lead != 0.0 {
                        out.push(b'[');
                        out.extend(number_bytes(lead));
                        out.extend_from_slice(b"] TJ ");
                    }
                    // Переходы строки уже записаны: свой шрифт рисует как `Tj`.
                    let plain = Target {
                        primary: false,
                        span: target.span.clone(),
                        operator: "Tj".into(),
                        operands: Vec::new(),
                        font: target.font.clone(),
                        size: target.size,
                        rise: target.rise,
                        horizontal: target.horizontal,
                        advance: target.advance,
                        plan: Plan::Erase,
                    };
                    if let Some([r, g, b]) = style_color {
                        for value in [r, g, b] {
                            out.extend(number_bytes(value));
                            out.push(b' ');
                        }
                        out.extend_from_slice(b"rg ");
                    }
                    out.extend(own_font(&plain, font, name, text, own_size(show))?);
                    if style_color.is_some() {
                        out.push(b' ');
                        out.extend_from_slice(&fills[s]);
                    }
                    out
                }
                None => continue,
            },
            Role::Erase => erase(target),
            Role::Follow | Role::Fixed if lead != 0.0 => {
                shifted += 1;
                items_bytes(target, lead, &original_items(target))
            }
            _ => continue,
        };
        replacements.push((show.span.clone(), bytes));
    }
    replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut updated = raw;
    for (span, bytes) in replacements {
        updated.splice(span, bytes).for_each(drop);
    }
    // Своя запись обязана разбираться тем же разбором, что и чужая.
    tokens::parse_ops(&updated)?;
    content::replace_page_content(doc, page_id, updated)?;
    Ok(LineReplaced { method, changed, shifted, copies, removed })
}

// ---------------------------------------------------------------------------
// Рамки текста
// ---------------------------------------------------------------------------
//
// «Редактировать текст» правит абзац целиком: рамку с переносом строк,
// выравниванием и сдвигом блоков ниже. Модель и правила сборки — в
// `ops::layout`; здесь показы превращаются в строки для неё, а её результат
// переводится в координаты интерфейса.

/// Медиана — базовая линия строки по её показам.
fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f32::total_cmp);
    values[values.len() / 2]
}

/// Строка редактора → строка для сборки рамок, в системе строки.
fn frame_line(line: &Line, page: &PageText, kinds: &[Kind]) -> FrameLine {
    let shows = &page.scanner.shows;
    let mut chars: Vec<FrameChar> = Vec::with_capacity(line.chars.len());
    for (ch, source) in &line.chars {
        let styled = match source {
            Source::Code { show, .. } if kinds[*show] == Kind::Own => {
                let show = &shows[*show];
                let base = page
                    .scanner
                    .fonts
                    .get(&show.font)
                    .map(|font| font.base_font.clone())
                    .unwrap_or_default();
                let (bold, italic) = FontFamily::parse(&base).flags();
                let m = show.matrix;
                Some(FrameChar {
                    ch: *ch,
                    font: base,
                    size: info::letter_height(line.direction, show.size, m[2], m[3]),
                    bold,
                    italic,
                    color: show.fill.map(|[r, g, b]| Rgb { r, g, b }).unwrap_or_default(),
                    rise: show.rise,
                    // Ссылка на исходный шрифт страницы и текстовое состояние
                    // показа: правка вернёт текст тому же шрифту с тем же `Tz`.
                    font_resource: show.font.clone(),
                    font_object: show.font_object,
                    horizontal: show.horizontal * 100.0,
                    char_spacing: show.char_spacing,
                    word_spacing: show.word_spacing,
                })
            }
            _ => None,
        };
        match styled {
            Some(styled) => chars.push(styled),
            None => {
                // Пробел между словами в файле может не храниться вовсе: его
                // оформление берётся у соседа.
                let mut space = chars
                    .last()
                    .cloned()
                    .unwrap_or_else(|| FrameChar::plain(' ', String::new(), line.size));
                space.ch = *ch;
                space.rise = 0.0;
                chars.push(space);
            }
        }
    }
    let mut origins: Vec<f32> = line
        .owners
        .iter()
        .filter_map(|&s| {
            let show = &shows[s];
            let (x, y) = transform(show.matrix, 0.0, 0.0);
            Some(line.direction.to_line_space(Rect::new(x, y, x, y)).y0)
        })
        .collect();
    FrameLine {
        chars,
        rect: line.direction.to_line_space(line.rect),
        baseline: median(&mut origins),
        size: line.size,
        rtl: line.rtl,
        direction: line.direction,
        shows: line.owners.clone(),
        editable: line.editable,
    }
}

/// Ячейки таблиц и плашки страницы — в системе строки.
fn frame_regions(
    doc: &Document,
    page_id: ObjectId,
    upright: Direction,
    lines: &[FrameLine],
    tables: &[regions::Region],
    grids: &[regions::TableRegion],
    painted: &regions::Painted,
) -> Vec<FrameRegion> {
    let mut out = Vec::new();
    let mut found = regions::regions_of(&painted.fills, pdfdoc::visible_box(doc, page_id));
    // Ячейка, найденная по линиям, точнее заливки: у неё видимая граница, и
    // строка из неё не должна попасть в плашку, лежащую поверх. Таблица,
    // нарисованная линиями, заливок не имеет — её ячейки пришли из сетки,
    // по которой рвались и строки.
    found.splice(0..0, regions::grid_regions(grids));
    for region in found {
        let (kind, cells) = match region.kind {
            regions::RegionKind::Table => (
                FrameKind::TableCell,
                region.cells.iter().map(|cell| cell.rect).collect::<Vec<_>>(),
            ),
            regions::RegionKind::Callout => (FrameKind::CalloutLine, vec![region.rect]),
        };
        for cell in cells {
            out.push(cell_region(lines, upright.to_line_space(cell), kind));
        }
    }
    // Таблицы без нарисованных границ: ячейки по коридорам между столбцами.
    // Их рамки уже в системе строки, и строки ячейки склеиваются в одну
    // рамку: текст соседнего столбца в неё не попадает.
    for region in tables {
        for cell in &region.cells {
            out.push(cell_region(lines, cell.rect, FrameKind::TableCell));
        }
    }
    out
}

/// Рамка ячейки: сама рамка и поля от края её текста.
fn cell_region(lines: &[FrameLine], rect: Rect, kind: FrameKind) -> FrameRegion {
    let text = lines
        .iter()
        .filter(|line| {
            let (x, y) = (
                (line.rect.x0 + line.rect.x1) / 2.0,
                (line.rect.y0 + line.rect.y1) / 2.0,
            );
            x >= rect.x0 - 0.5 && x <= rect.x1 + 0.5 && y >= rect.y0 - 0.5 && y <= rect.y1 + 0.5
        })
        .map(|line| line.rect)
        .reduce(union);
    let mut padding = [2.0f32; 4];
    if let Some(text) = text {
        let measured = [
            text.x0 - rect.x0,
            rect.x1 - text.x1,
            rect.y1 - text.y1,
            text.y0 - rect.y0,
        ];
        for (slot, value) in padding.iter_mut().zip(measured) {
            *slot = value.clamp(2.0, 12.0);
        }
    }
    FrameRegion { rect, padding, kind }
}

/// Разные границы колонок страницы — без повторов, узкие впереди: строка
/// относится к первой колонке, в границы которой попадает её середина.
fn distinct_columns(bounds: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    for &(left, right) in bounds {
        if !out
            .iter()
            .any(|(l, r)| (l - left).abs() < 0.5 && (r - right).abs() < 0.5)
        {
            out.push((left, right));
        }
    }
    out.sort_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)));
    out
}

/// Рамка страницы вместе с тем, что нужно ядру, чтобы её переписать.
#[derive(Debug, Clone)]
pub struct FrameTarget {
    pub info: TextFrameInfo,
    /// Рамка по чернилам в пространстве страницы PDF.
    pub rect: Rect,
    /// Номера показов рамки.
    pub shows: Vec<usize>,
    /// Номера показов блоков ниже в той же колонке.
    pub next_shows: Vec<usize>,
    /// Нижняя граница самого нижнего из блоков ниже, в пространстве PDF.
    pub next_bottom: f32,
    /// Базовая линия первой строки в пространстве PDF.
    pub first_baseline: f32,
    /// Куда идёт строка на странице: в этой системе рамка и верстается.
    pub direction: Direction,
    /// Ячейка таблицы или плашка, за границы которой текст не выходит.
    pub clip: Option<Rect>,
}

/// Всё, что нужно знать о рамках страницы: и интерфейсу, и правке.
///
/// Наружу не выходит: интерфейс получает `PageFrames`, а правка держит эту
/// структуру при себе — в ней показы потока, а не сериализуемые рамки.
pub(crate) struct FramePage {
    pub raw: Vec<u8>,
    pub ops: Vec<Op>,
    pub shows: Vec<Show>,
    pub kinds: Vec<Kind>,
    pub space: PageSpace,
    pub frames: Vec<FrameTarget>,
}

/// Области нейросети в системе строки: доли видимой страницы → пункты PDF.
///
/// Модель смотрит на страницу так, как её видит человек, — уже повёрнутую по
/// `/Rotate`. Поэтому сначала доли переводятся в экранные пункты, потом в
/// координаты страницы и только после этого — в систему строки, в которой
/// лежат рамки строк.
fn ai_areas(space: &PageSpace, upright: Direction, regions: &[AiRegion]) -> Vec<AiArea> {
    regions
        .iter()
        .map(|region| {
            let (x0, y0, x1, y1) = region.rect;
            let view = ViewRect {
                left: x0 * space.width,
                top: y0 * space.height,
                width: (x1 - x0) * space.width,
                height: (y1 - y0) * space.height,
            };
            AiArea {
                kind: region.kind,
                score: region.score,
                rect: upright.to_line_space(transform_rect(space.to_pdf, space.from_view(view))),
            }
        })
        .collect()
}

/// Рамки страницы: абзацы, ячейки таблиц, строки плашек и отдельные строки.
pub(crate) fn frame_page(doc: &Document, page_id: ObjectId, page: u32) -> AppResult<FramePage> {
    frame_page_with(doc, page_id, page, &[])
}

/// Те же рамки, но с областями нейросети: строки внутри одной области
/// склеиваются в абзац по области, а не по геометрии.
pub(crate) fn frame_page_with(
    doc: &Document,
    page_id: ObjectId,
    page: u32,
    ai: &[AiRegion],
) -> AppResult<FramePage> {
    let resources = pdfdoc::effective_resources(doc, page_id);
    let analysis = analyse(doc, page_id, &resources)?;
    let space = PageSpace::of(doc, page_id);
    let upright = Direction::upright(analysis.rotation);

    // Прямые строки идут в общий поток, повёрнутые подписи — отдельными рамками.
    let mut straight: Vec<FrameLine> = Vec::new();
    let mut straight_columns: Vec<(f32, f32)> = Vec::new();
    let mut turned: Vec<FrameLine> = Vec::new();
    for (index, line) in analysis.lines.iter().enumerate() {
        let built = frame_line(line, &analysis.page, &analysis.kinds);
        if line.direction != upright {
            turned.push(built);
            continue;
        }
        let bounds = analysis
            .columns
            .get(index)
            .copied()
            .unwrap_or((built.rect.x0, built.rect.x1));
        let converted = upright.to_line_space(Rect::new(bounds.0, line.rect.y0, bounds.1, line.rect.y0));
        straight_columns.push((converted.x0, converted.x1));
        straight.push(built);
    }

    let regions = frame_regions(
        doc,
        page_id,
        upright,
        &straight,
        &analysis.tables,
        &analysis.grids,
        &analysis.painted,
    );
    let columns = distinct_columns(&straight_columns);
    let areas = ai_areas(&space, upright, ai);
    let bound = layout::bind_ai(&straight, &areas);
    let mut drafts = layout::build_frames_ai(&straight, &columns, &regions, &areas, &bound);
    let following: Vec<Vec<usize>> = (0..drafts.len())
        .map(|index| layout::following_in_column(&drafts, index))
        .collect();
    let paragraph_count = drafts.len();
    let mut directions: Vec<Direction> = vec![upright; paragraph_count];
    drafts.extend(layout::build_line_frames(&straight, &columns, &regions));
    directions.extend(std::iter::repeat_n(upright, drafts.len() - paragraph_count));
    let turned_from = drafts.len();
    for line in &turned {
        if let Some(draft) = layout::single_line_frame(line) {
            drafts.push(draft);
            directions.push(line.direction);
        }
    }

    let ids: Vec<String> = (0..drafts.len())
        .map(|index| {
            if index < paragraph_count {
                format!("p{index}")
            } else if index < turned_from {
                format!("l{}", index - paragraph_count)
            } else {
                format!("t{}", index - turned_from)
            }
        })
        .collect();

    let mut frames = Vec::with_capacity(drafts.len());
    for (index, draft) in drafts.iter().enumerate() {
        let direction = directions[index];
        let pdf_rect = direction.from_line_space(draft.rect);
        let mid = (draft.rect.y0 + draft.rect.y1) / 2.0;
        let point = |x: f32, y: f32| space.view_of_pdf(direction.from_line_space(Rect::new(x, y, x, y)));
        let (a, b) = (point(draft.column.0, mid), point(draft.column.1, mid));
        let top = point(draft.rect.x0, draft.rect.y1);
        let base = point(draft.rect.x0, draft.first_baseline);
        let next: Vec<usize> = following.get(index).cloned().unwrap_or_default();
        let clip = draft.clip.map(|r| direction.from_line_space(r));
        frames.push(FrameTarget {
            info: TextFrameInfo {
                id: ids[index].clone(),
                kind: draft.kind,
                bbox: space.view_of_pdf(pdf_rect),
                column_bounds: ColumnBounds {
                    left: a.left.min(b.left),
                    right: (a.left + a.width).max(b.left + b.width),
                },
                alignment: draft.alignment,
                indent: draft.indent,
                line_height: draft.line_height,
                spans: draft.spans.clone(),
                next_blocks_in_column: next.iter().map(|&other| ids[other].clone()).collect(),
                page,
                text: draft.text.clone(),
                font_family: FontFamily::parse(&draft.font).name().to_string(),
                font_size: draft.size,
                color: layout::hex_of(draft.color),
                first_baseline: (base.top - top.top).abs(),
                angle: (degrees(direction) - analysis.rotation).rem_euclid(360) as i32,
                rtl: draft.rtl,
                lines: draft.lines.len() as u32,
                line_widths: draft
                    .lines
                    .iter()
                    .map(|&index| straight[index].rect.width())
                    .collect(),
                shows: draft.shows.iter().map(|&show| show as u32).collect(),
                editable: draft.editable,
                clip: clip.map(|r| space.view_of_pdf(r)),
            },
            rect: pdf_rect,
            shows: draft.shows.clone(),
            next_shows: next.iter().flat_map(|&other| drafts[other].shows.clone()).collect(),
            next_bottom: next
                .iter()
                .map(|&other| directions[other].from_line_space(drafts[other].rect).y0)
                .fold(f32::MAX, f32::min),
            first_baseline: direction
                .from_line_space(Rect::new(draft.rect.x0, draft.first_baseline, draft.rect.x0, draft.first_baseline))
                .y0,
            direction,
            clip,
        });
    }

    Ok(FramePage {
        raw: analysis.page.raw.clone(),
        ops: analysis.page.ops.clone(),
        shows: analysis.page.scanner.shows.clone(),
        kinds: analysis.kinds,
        space,
        frames,
    })
}

/// Рамки страницы для интерфейса.
pub fn page_frames(doc: &Document, page_id: ObjectId, page: u32) -> AppResult<PageFrames> {
    let built = frame_page(doc, page_id, page)?;
    Ok(PageFrames {
        page,
        frames: built.frames.into_iter().map(|frame| frame.info).collect(),
    })
}

// ---------------------------------------------------------------------------
// Файловые обёртки для команд
// ---------------------------------------------------------------------------

pub fn list_frames(source: &SourceRef, page: u32) -> AppResult<PageFrames> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    // Разметки может не быть вовсе — тогда рамки соберёт геометрия.
    let ai = crate::ops::layout_ai::regions_of_page(&source.as_path(), source.password(), page)
        .unwrap_or_default();
    let built = frame_page_with(&doc, page_id, page, &ai)?;
    Ok(PageFrames {
        page,
        frames: built.frames.into_iter().map(|frame| frame.info).collect(),
    })
}

pub fn list(source: &SourceRef, page: u32) -> AppResult<PageLines> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    page_lines(&doc, page_id, page)
}

/// Ищет текст на странице и меняет его.
///
/// Замена идёт по строкам: строка переписывается целиком, шрифт документа и
/// разрядка сохраняются, а остальные строки страницы не трогаются.
///
/// Возвращает: сколько совпадений нашлось, сколько заменено и сколько
/// осталось (строку не удалось переписать).
pub fn replace_matches(
    doc: &mut Document,
    page_id: ObjectId,
    page: u32,
    request: &TextReplace,
) -> AppResult<(u32, u32, u32)> {
    let lines = page_lines(doc, page_id, page)?;
    let mut found = 0u32;
    let mut replaced = 0u32;
    let mut skipped = 0u32;
    for line in lines.lines {
        let (count, text) = replace_in_line(
            &line.text,
            &request.find,
            &request.replace,
            request.case_sensitive,
            request.all,
        );
        if count == 0 {
            continue;
        }
        found += count;
        // Строку, которую переписать нельзя, считаем пропущенной: сказать об
        // этом честнее, чем оставить старый текст и промолчать.
        if !line.editable {
            skipped += count;
            continue;
        }
        let edit = LineEdit {
            page,
            line: line.index,
            expected: line.text.clone(),
            text,
            font_family: None,
            style: None,
        };
        match replace_line(doc, page_id, &edit) {
            Ok(_) => replaced += count,
            Err(_) => skipped += count,
        }
    }
    Ok((found, replaced, skipped))
}

/// Совпадения строки с искомым текстом: сколько их и какой текст получится.
///
/// Сравнение идёт по знакам, а не по подстроке: смена регистра меняет длину
/// строки («İ» — «i» с чёрточкой), и индексы совпадений после этого поехали бы.
fn replace_in_line(
    text: &str,
    find: &str,
    replace: &str,
    case_sensitive: bool,
    all: bool,
) -> (u32, String) {
    let hay: Vec<char> = text.chars().collect();
    let needle: Vec<char> = find.chars().collect();
    if needle.is_empty() || hay.len() < needle.len() {
        return (0, text.to_string());
    }
    let same = |a: char, b: char| {
        if case_sensitive {
            a == b
        } else {
            a.to_lowercase().eq(b.to_lowercase())
        }
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0usize;
    let mut count = 0u32;
    while at + needle.len() <= hay.len() {
        if (0..needle.len()).all(|i| same(hay[at + i], needle[i])) {
            count += 1;
            out.push_str(replace);
            at += needle.len();
            if !all {
                // Первое совпадение заменили — остальное оставляем как есть.
                out.extend(hay[at..].iter());
                at = hay.len();
                break;
            }
        } else {
            out.push(hay[at]);
            at += 1;
        }
    }
    out.extend(hay[at..].iter());
    (count, out)
}

/// Ищет текст в документе и меняет его.
///
/// Страница 0 — весь документ. Документ читается и пишется один раз: замена
/// каждой строки отдельно открывала бы файл заново.
pub fn replace_all(source: &SourceRef, request: &TextReplace, output: &Path) -> AppResult<TextReplaceReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let total = pdfdoc::page_count(&doc);
    let pages: Vec<u32> = if request.page == 0 {
        (1..=total).collect()
    } else {
        vec![request.page]
    };
    let mut found = 0u32;
    let mut replaced = 0u32;
    let mut skipped = 0u32;
    let mut hits: Vec<u32> = Vec::new();
    for page in pages {
        let page_id = super::page_id(&doc, page)?;
        let (page_found, page_replaced, page_skipped) = replace_matches(&mut doc, page_id, page, request)?;
        if page_found > 0 {
            hits.push(page);
        }
        found += page_found;
        replaced += page_replaced;
        skipped += page_skipped;
    }
    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    if skipped > 0 {
        outcome = outcome.note(format!(
            "Часть совпадений не заменена — строку переписать не удалось: {skipped}"
        ));
    }
    Ok(TextReplaceReport {
        outcome,
        found,
        replaced,
        skipped,
        pages: hits,
    })
}

pub fn replace(source: &SourceRef, edit: &LineEdit, output: &Path) -> AppResult<LineEditReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, edit.page)?;
    let done = replace_line(&mut doc, page_id, edit)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    // Новое оформление и есть «свой шрифт» — объяснять тут нечего.
    if done.method == EditMethod::NewFont && edit.style.is_none() {
        outcome = outcome.note("Шрифт документа не содержит нужных букв — текст набран похожим системным шрифтом");
    }
    if done.copies > 0 {
        outcome = outcome.note(format!("Строка была нарисована ещё раз поверх себя — заменено копий: {}", done.copies));
    }
    if done.removed > 0 {
        outcome = outcome.note(format!(
            "Из-под строки снят невидимый слой распознавания со старым текстом — фрагментов: {}",
            done.removed
        ));
    }
    Ok(LineEditReport {
        outcome,
        method: done.method,
        changed: done.changed,
        shifted: done.shifted,
        copies: done.copies,
        removed: done.removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::text::text_runs;
    use lopdf::content::Content;
    use lopdf::{dictionary, Object, Stream};

    /// Helvetica без `/Widths`: ширины, как у просмотрщика, — от Arial.
    fn helvetica() -> Dictionary {
        dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        }
    }

    fn document_with(install: impl FnOnce(&mut Document) -> ObjectId, page: &[u8], rotate: i64) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = install(&mut doc);
        let content = doc.add_object(Stream::new(dictionary! {}, page.to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Rotate" => rotate,
            "Contents" => Object::Reference(content),
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1 }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id)
    }

    fn document(page: &[u8]) -> (Document, ObjectId) {
        document_with(|doc| doc.add_object(helvetica()), page, 0)
    }

    fn texts(doc: &Document, page: ObjectId) -> Vec<String> {
        page_lines(doc, page, 1).unwrap().lines.into_iter().map(|l| l.text).collect()
    }

    fn edit(line: u32, expected: &str, text: &str) -> LineEdit {
        LineEdit { page: 1, line, expected: expected.into(), text: text.into(), font_family: None, style: None }
    }

    /// Новое оформление: строка целиком переписана своим шрифтом и кеглем,
    /// цвет поставлен перед ней и возвращён после — следующая строка того же
    /// `BT` остаётся прежнего цвета, а показ за правленой строкой сдвигается
    /// на разницу ширин.
    #[test]
    fn a_restyled_line_gets_its_font_size_and_colour_and_gives_the_colour_back() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 0.2 0.4 0.6 rg 72 700 Td (Hello) Tj ( World) Tj 0 -14 Td (Next) Tj ET");
        let restyle = LineEdit {
            style: Some(LineStyle { font_family: "serif".into(), font_size: Some(18.0), color: Some("#ff0000".into()) }),
            ..edit(0, "Hello World", "Hello World")
        };
        let done = replace_line(&mut doc, page, &restyle).unwrap();
        assert_eq!(done.method, EditMethod::NewFont);
        let bytes = page_bytes(&doc, page);
        let red = bytes.find("1 0 0 rg").unwrap_or_else(|| panic!("цвет не поставлен: {bytes}"));
        let back = bytes[red..].find("0.2 0.4 0.6 rg").unwrap_or_else(|| panic!("цвет не возвращён: {bytes}"));
        assert!(bytes[red + back..].contains("(Next)"), "возврат цвета обязан стоять до следующей строки: {bytes}");

        let lines = page_lines(&doc, page, 1).unwrap();
        let read: Vec<&str> = lines.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(read, ["Hello World", "Next"]);
        let first = &lines.lines[0];
        assert!((first.font_size - 18.0).abs() < 0.01, "кегль {}", first.font_size);
        assert_eq!(first.color.as_deref(), Some("#ff0000"));
        assert_eq!(lines.lines[1].color.as_deref(), Some("#336699"), "следующая строка перекрасилась");
        assert!((lines.lines[1].font_size - 12.0).abs() < 0.01);
    }

    /// Справить текст и сменить оформление можно разом; плохой цвет и кегль
    /// отвергаются до записи, а одинаковый текст с оформлением — уже правка.
    #[test]
    fn restyle_checks_its_values() {
        let page: &[u8] = b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET";
        let (mut doc, id) = document(page);
        let bad = |size: Option<f32>, color: Option<&str>| LineEdit {
            style: Some(LineStyle { font_family: "sans".into(), font_size: size, color: color.map(Into::into) }),
            ..edit(0, "Hello", "Hello")
        };
        assert!(replace_line(&mut doc, id, &bad(Some(0.0), None)).is_err());
        assert!(replace_line(&mut doc, id, &bad(None, Some("red"))).is_err());
        assert!(replace_line(&mut doc, id, &bad(None, Some("#12345"))).is_err());
        let done = replace_line(&mut doc, id, &LineEdit { text: "Hullo".into(), ..bad(Some(14.0), None) }).unwrap();
        assert_eq!(done.method, EditMethod::NewFont);
        assert_eq!(texts(&doc, id), ["Hullo"]);
    }

    fn page_bytes(doc: &Document, page: ObjectId) -> String {
        String::from_utf8_lossy(&content::read_raw(doc, page).unwrap().bytes).into_owned()
    }

    fn left_of(doc: &Document, page: ObjectId, text: &str) -> f32 {
        text_runs(doc, page)
            .unwrap()
            .into_iter()
            .find(|r| r.text == text)
            .and_then(|r| r.rect)
            .unwrap_or_else(|| panic!("показа «{text}» нет"))
            .left
    }

    #[test]
    fn fragments_of_a_line_read_as_one_line() {
        let (doc, page) = document(b"BT /F1 12 Tf 72 700 Td (Hel) Tj (lo) Tj ( World) Tj 0 -14 Td (Next) Tj ET");
        let lines = page_lines(&doc, page, 1).unwrap();
        let first = &lines.lines[0];
        assert_eq!(first.text, "Hello World");
        assert_eq!(first.fragments, [0, 1, 2]);
        assert!(first.editable);
        assert_eq!(first.angle, 0);
        assert_eq!(first.font, "Helvetica");
        assert_eq!(lines.lines[1].text, "Next");
        assert_eq!(lines.paragraphs.len(), 1, "{:?}", lines.paragraphs);
        assert_eq!(lines.paragraphs[0].text, "Hello World Next");
    }

    /// Две колонки на одной базовой линии: текстовый слой видит одну строку,
    /// редактор — две, и абзацы у колонок свои.
    #[test]
    fn columns_on_one_baseline_are_separate_lines_and_paragraphs() {
        let (doc, page) = document(
            b"BT /F1 10 Tf 72 700 Td (Left one) Tj 0 -12 Td (Left two) Tj ET \
              BT /F1 10 Tf 300 700 Td (Right one) Tj 0 -12 Td (Right two) Tj ET",
        );
        let lines = page_lines(&doc, page, 1).unwrap();
        let read: Vec<&str> = lines.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(read, ["Left one", "Right one", "Left two", "Right two"]);
        let groups: Vec<Vec<u32>> = lines.paragraphs.iter().map(|p| p.lines.clone()).collect();
        assert_eq!(groups, [vec![0, 2], vec![1, 3]]);
    }

    /// Слово в середине строки, набранной по словам: меняется один показ, а
    /// слово за ним сдвигается на разницу ширин. Первое слово — байт в байт.
    #[test]
    fn a_word_in_the_middle_changes_one_show_and_the_rest_moves() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 72 700 Td (The) Tj 24 0 Td (quick) Tj 32 0 Td (fox) Tj ET");
        let fox = left_of(&doc, page, "fox");
        let quick = text_runs(&doc, page).unwrap()[1].rect.unwrap().width;
        let done = replace_line(&mut doc, page, &edit(0, "The quick fox", "The slow fox")).unwrap();
        assert_eq!((done.method, done.changed, done.shifted), (EditMethod::SameFont, 1, 1));
        let bytes = page_bytes(&doc, page);
        assert!(bytes.starts_with("BT /F1 12 Tf 72 700 Td (The) Tj 24 0 Td (slow) Tj 32 0 Td ["), "{bytes}");
        let slow = text_runs(&doc, page).unwrap()[1].rect.unwrap().width;
        let moved = left_of(&doc, page, "fox");
        assert!((moved - (fox + slow - quick)).abs() < 0.01, "{moved} против {}", fox + slow - quick);
        assert_eq!(texts(&doc, page), ["The slow fox"]);
    }

    /// Удаление слова забирает и промежуток после него; вставка — раздвигает.
    #[test]
    fn deleting_and_inserting_words_keep_one_gap() {
        let page: &[u8] = b"BT /F1 12 Tf 72 700 Td (The) Tj 24 0 Td (quick) Tj 32 0 Td (fox) Tj ET";
        let (mut doc, id) = document(page);
        let quick = left_of(&doc, id, "quick");
        replace_line(&mut doc, id, &edit(0, "The quick fox", "The fox")).unwrap();
        assert_eq!(texts(&doc, id), ["The fox"]);
        assert!((left_of(&doc, id, "fox") - quick).abs() < 0.01, "лиса встала не на место «quick»");

        let (mut doc, id) = document(page);
        replace_line(&mut doc, id, &edit(0, "The quick fox", "The quick red fox")).unwrap();
        assert_eq!(texts(&doc, id), ["The quick red fox"]);

        let (mut doc, id) = document(page);
        replace_line(&mut doc, id, &edit(0, "The quick fox", "Thequick fox")).unwrap();
        assert_eq!(texts(&doc, id), ["Thequick fox"]);
    }

    /// Встроенное подмножество без пробела: пробел нового текста — промежуток
    /// `TJ` той же ширины, что у соседей, а не повод менять шрифт.
    #[test]
    fn a_subset_without_a_space_gets_gaps_instead() {
        let mut widths = vec![Object::Integer(500); 96];
        widths[0] = Object::Integer(250);
        let font = |doc: &mut Document| {
            let file = doc.add_object(Stream::new(dictionary! {}, vec![0]));
            let descriptor = doc.add_object(dictionary! {
                "Type" => "FontDescriptor", "FontName" => "ABCDEF+Kerned", "FontFile" => Object::Reference(file),
            });
            doc.add_object(dictionary! {
                "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "ABCDEF+Kerned", "Encoding" => "WinAnsiEncoding",
                "FirstChar" => 32, "Widths" => widths.clone(), "FontDescriptor" => Object::Reference(descriptor),
            })
        };
        let (mut doc, page) = document_with(font, b"BT /F1 12 Tf 72 700 Td [(Hello) -500 (World)] TJ ET", 0);
        assert_eq!(texts(&doc, page), ["Hello World"]);
        let done = replace_line(&mut doc, page, &edit(0, "Hello World", "Hello Word")).unwrap();
        assert_eq!(done.method, EditMethod::SameFont);
        assert_eq!(page_bytes(&doc, page), "BT /F1 12 Tf 72 700 Td [(Hello) -500 (Word)] TJ ET");
    }

    #[test]
    fn a_letter_the_font_lacks_switches_to_our_font() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 72 700 Td (Hello) Tj 31 0 Td (World) Tj ET");
        let done = replace_line(&mut doc, page, &edit(0, "Hello World", "Привет World")).unwrap();
        assert_eq!(done.method, EditMethod::NewFont);
        assert_eq!(texts(&doc, page), ["Привет World"]);
        assert!(page_bytes(&doc, page).contains("31 0 Td"), "второе слово стоит своим Td");
    }

    #[test]
    fn a_stale_or_unchanged_line_is_refused() {
        let page: &[u8] = b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET";
        let (mut doc, id) = document(page);
        assert!(replace_line(&mut doc, id, &edit(0, "Hallo", "World")).is_err());
        assert!(replace_line(&mut doc, id, &edit(3, "Hello", "World")).is_err());
        assert!(replace_line(&mut doc, id, &edit(0, "Hello", "Hello")).is_err());
        assert!(replace_line(&mut doc, id, &edit(0, "Hello", "Two\nlines")).is_err());
        assert_eq!(page_bytes(&doc, id), "BT /F1 12 Tf 72 700 Td (Hello) Tj ET");
    }

    /// «Ложный полужирный» читается один раз и правится дважды.
    #[test]
    fn fake_bold_reads_once_and_changes_twice() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET BT /F1 12 Tf 72.4 700 Td (Hello) Tj ET");
        assert_eq!(texts(&doc, page), ["Hello"]);
        let done = replace_line(&mut doc, page, &edit(0, "Hello", "Help")).unwrap();
        assert_eq!(done.copies, 1);
        let runs: Vec<String> = text_runs(&doc, page).unwrap().into_iter().map(|r| r.text).collect();
        assert_eq!(runs, ["Help", "Help"]);
    }

    /// Слой распознавания под строкой не удваивает её и уходит со старым текстом.
    #[test]
    fn an_ocr_layer_is_not_read_twice_and_goes_away() {
        let (mut doc, page) =
            document(b"BT /F1 12 Tf 72 700 Td (Ivanov Ivan) Tj ET BT 3 Tr /F1 12 Tf 72 700 Td (Ivaiov) Tj ( Ivan) Tj ET");
        assert_eq!(texts(&doc, page), ["Ivanov Ivan"]);
        let done = replace_line(&mut doc, page, &edit(0, "Ivanov Ivan", "Petrov Ivan")).unwrap();
        assert_eq!(done.removed, 2);
        let runs: Vec<String> = text_runs(&doc, page).unwrap().into_iter().map(|r| r.text).collect();
        assert_eq!(runs, ["Petrov Ivan"]);
    }

    /// Альбомный лист: `/Rotate 90` и встречный `cm`. Строка из двух показов
    /// идёт в файле вдоль оси Y, а на экране — как обычно.
    #[test]
    fn a_line_turned_with_the_page_is_one_line() {
        let (mut doc, page) = document_with(
            |doc| doc.add_object(helvetica()),
            b"q 0 1 -1 0 595 0 cm BT /F1 12 Tf 72 300 Td (Hello) Tj 31 0 Td (World) Tj ET Q",
            90,
        );
        let lines = page_lines(&doc, page, 1).unwrap();
        assert_eq!(lines.lines.len(), 1, "{:?}", lines.lines);
        assert_eq!((lines.lines[0].text.as_str(), lines.lines[0].angle), ("Hello World", 0));
        replace_line(&mut doc, page, &edit(0, "Hello World", "Hi World")).unwrap();
        assert_eq!(texts(&doc, page), ["Hi World"]);
    }

    /// Арабская строка читается в порядке чтения и заменяется целиком —
    /// своим шрифтом, с правым краем на прежнем месте.
    #[cfg(windows)]
    #[test]
    fn an_arabic_line_is_read_in_order_and_keeps_its_right_edge() {
        let text = "\u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}";
        let replacement = "\u{634}\u{643}\u{631}\u{627} \u{644}\u{643}";
        let mut font = TextFont::load_named("Arial|");
        font.prepare(text);
        let shown = Content { operations: font.show(text, 12.0) }.encode().unwrap();
        let mut page = b"BT /F1 12 Tf 300 700 Td ".to_vec();
        page.extend(shown);
        page.extend_from_slice(b" ET");
        let (mut doc, id) = document_with(|doc| font.install(doc).unwrap(), &page, 0);
        let before = page_lines(&doc, id, 1).unwrap();
        assert_eq!(before.lines.len(), 1, "{:?}", before.lines);
        assert_eq!(before.lines[0].text, text);
        assert!(before.lines[0].rtl);
        let right = before.lines[0].rect.left + before.lines[0].rect.width;

        replace_line(&mut doc, id, &edit(0, text, replacement)).unwrap();
        let after = page_lines(&doc, id, 1).unwrap();
        assert_eq!(after.lines[0].text, replacement);
        let moved = after.lines[0].rect.left + after.lines[0].rect.width;
        assert!((moved - right).abs() < 1.0, "правый край {moved} против {right}");
    }

    /// Запрос поиска и замены — как его присылает интерфейс.
    fn request(find: &str, replace: &str, all: bool) -> TextReplace {
        TextReplace {
            page: 1,
            find: find.into(),
            replace: replace.into(),
            case_sensitive: false,
            all,
        }
    }

    /// Найденный текст меняется в строке, а строка переписывается целиком.
    #[test]
    fn a_found_text_is_replaced_in_the_line() {
        let (mut doc, page) = document(
            b"BT /F1 12 Tf 72 700 Td (Hello old world) Tj 0 -14 Td (Second line) Tj ET",
        );
        let (found, replaced, skipped) =
            replace_matches(&mut doc, page, 1, &request("old", "new", true)).unwrap();
        assert_eq!(found, 1, "совпадений найдено");
        assert_eq!(replaced, 1, "совпадений заменено");
        assert_eq!(skipped, 0, "пропущено");
        let after = texts(&doc, page);
        assert!(
            after.iter().any(|line| line.contains("Hello new world")),
            "строки после замены: {after:?}"
        );
        assert!(
            after.iter().any(|line| line.contains("Second line")),
            "соседняя строка пропала: {after:?}"
        );
    }

    /// Регистр не учитывается, и меняются все совпадения в строке.
    #[test]
    fn every_match_in_a_line_is_replaced() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 72 700 Td (Old and old and OLD) Tj ET");
        let (found, replaced, _) =
            replace_matches(&mut doc, page, 1, &request("old", "new", true)).unwrap();
        assert_eq!(found, 3, "совпадений найдено");
        assert_eq!(replaced, 3, "совпадений заменено");
        let after = texts(&doc, page);
        assert!(
            after.iter().any(|line| line.contains("new and new and new")),
            "строки после замены: {after:?}"
        );
    }

    /// Первое совпадение — и только оно, когда просят одно.
    #[test]
    fn only_the_first_match_is_replaced_when_asked() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 72 700 Td (Old and old) Tj ET");
        let (found, replaced, _) =
            replace_matches(&mut doc, page, 1, &request("old", "new", false)).unwrap();
        assert_eq!(found, 1, "совпадений найдено");
        assert_eq!(replaced, 1, "совпадений заменено");
        let after = texts(&doc, page);
        assert!(
            after.iter().any(|line| line.contains("new and old")),
            "строки после замены: {after:?}"
        );
    }

    /// Пустая строка поиска ничего не находит: иначе «заменить всё» вычеркнуло
    /// бы весь текст документа.
    #[test]
    fn an_empty_search_finds_nothing() {
        let (mut doc, page) = document(b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET");
        let (found, replaced, _) = replace_matches(&mut doc, page, 1, &request("", "new", true)).unwrap();
        assert_eq!(found, 0);
        assert_eq!(replaced, 0);
        assert_eq!(texts(&doc, page), ["Hello"]);
    }
}
