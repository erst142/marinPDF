//! Вписывание перевода в рамку оригинала: каскад уступок и выход в поля.
//!
//! Модуль — чистая арифметика. Ни PDFium, ни lopdf здесь нет: на вход идут
//! текст, рамка абзаца, метрики шрифта и занятые места на странице, на выход —
//! план набора, который [`crate::ops::translate`] переводит в операторы `Tf`,
//! `Tc`, `Tz` и `Tm`. Поэтому всё проверяется тестами без единого документа.
//!
//! ## Каскад
//!
//! Русский перевод длиннее английского оригинала в среднем на 10–15 %, так что
//! сжатие — обычный режим, а не редкий случай. Уступки идут от незаметных к
//! заметным:
//!
//! 0. **Интерлиньяж** — поджать межстрочное расстояние и уместить лишнюю
//!    строку в высоту рамки. По договорённости абзац обязан уложиться в то же
//!    число строк, что и оригинал, поэтому ступень выключена
//!    (`extra_lines = 0`) и включается только явно.
//! 1. **Трекинг** (`Tc`) — уплотнить межзнаковый интервал.
//! 2. **Горизонтальный масштаб** (`Tz`) — сжать глифы по ширине, не трогая
//!    высоту.
//! 3. **Кегль** — уменьшить шрифт целиком.
//! 4. **Поля** — расширить рамку по горизонтали в пустое место на странице.
//!
//! Ступени 1–3 работают **непрерывно**. Ищется наименьшее общее сжатие `k`,
//! при котором текст влезает, и раздаётся по ступеням по порядку: трекинг
//! отдаёт сколько может, остаток уходит масштабу, остаток от него — кеглю.
//! Скачками так не выйдет: два процента нехватки съели бы весь запас кегля
//! там, где хватило бы трекинга.
//!
//! Поиск двоичный и честный, потому что жадный перенос монотонен: если каждое
//! слово стало не шире, чем было, ни одна строка не закончится раньше, и строк
//! не станет больше. Доказывается индукцией по концам строк — а значит, «влезает
//! при `k`» влечёт «влезает при любом меньшем `k`».
//!
//! Ступени **перемножаются**: при пределах 0,92 × 0,85 × 0,88 общее сжатие
//! доходит до 0,69. Это сильнее прежних 0,75 по одному кеглю, но читается
//! лучше: уступка размазана по трём осям, а не собрана в одну.
//!
//! ## Поля — последняя ступень и в меньшую силу
//!
//! BabelDOC, движок pdf2zh, при нехватке места расширяет рамку и начинает
//! сжатие заново с единицы. У нас порядок уступок задан явно, поля в нём
//! последние, поэтому расширение берётся **наименьшее достаточное** при уже
//! исчерпанном сжатии. Поля трогаются минимально — меньше шансов задеть
//! соседа и меньше заметно, что вёрстка поехала.
//!
//! Куда расширяться, решает выравнивание: левое растёт вправо, правое — влево,
//! центрированное — в обе стороны поровну. Препятствием считается всё, что
//! лежит в полосе абзаца по высоте сбоку от него: соседняя колонка, картинка,
//! вертикальная линейка. Отдельного кода «проверки колонок по оси X» не нужно —
//! колонка просто препятствие в полосе.
//!
//! ## Две ловушки спецификации PDF
//!
//! **`Tc` умножается на `Tz`.** Смещение после глифа по PDF 32000-1, 9.4.4:
//! `tx = ((w₀ − Tj/1000) · Tfs + Tc + Tw) · Th`. Межзнаковый интервал задан в
//! неотмасштабированных единицах и **сжимается вместе с глифами**. Посчитать
//! трекинг и масштаб независимо — значит получить строку уже расчётной ровно
//! там, где сработали обе ступени, и недобрать сжатия. Ширину здесь считает
//! одна функция, [`width_with`], и других способов в модуле нет.
//!
//! **`Tw` нашему шрифту не достаётся.** Интервал между словами применяется
//! только к однобайтовому коду 32 (PDF 32000-1, 9.3.3). Наш шрифт — Type0 с
//! кодировкой `Identity-H`, коды двухбайтовые, и `Tw` на нём не делает ничего.
//! Отсюда два следствия: выключку по формату через `Tw` не сделать вовсе, а
//! пробелы сжимаются тем же `Tc`, что и буквы, — это и учтено в подсчёте
//! глифов.

use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

use hyphenation::{Hyphenator, Language, Load, Standard};
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, ObjectId, StringFormat};
use serde::{Deserialize, Serialize};

use crate::editor::layout::TextAlign;
use crate::editor::{self, content, flow, lines, text, tokens, ViewRect};
use crate::error::{AppError, AppResult};
use crate::ops::fontkeep;
use crate::ops::info::Direction;
use crate::ops::layout::{line_to_page, Align, ColumnLimits, InlineSpan, TextBlock};
use crate::ops::{OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::{self, FontFamily, TextFont};

// ---------------------------------------------------------------------------
// Метрики
// ---------------------------------------------------------------------------

/// Что каскаду нужно знать о шрифте.
///
/// Трейт, а не прямая зависимость от [`TextFont`]: так математику проверяют
/// тесты с моноширинными метриками, где каждое ожидаемое число считается в
/// уме, а не подглядывается у системного шрифта.
pub trait GlyphMetrics {
    /// Сумма продвижений глифов при кегле в 1 пт — без трекинга и масштаба.
    ///
    /// Обязана быть **аддитивной**: ширина строки равна сумме ширин её
    /// кусков между точками переноса. Перенос на этом держится — ширину
    /// строки он собирает из ширин слов. У [`TextFont`] кернинг есть, но
    /// шейпинг идёт по тем же кускам, и аддитивность сохраняется.
    fn advance_em(&self, text: &str) -> f32;

    /// Сколько глифов нарисует текст: `Tc` добавляется после каждого.
    ///
    /// После шейпинга это не число символов — арабское «лям-алиф» один глиф
    /// на две буквы.
    fn glyph_count(&self, text: &str) -> usize {
        text.chars().count()
    }
}

impl GlyphMetrics for TextFont {
    fn advance_em(&self, text: &str) -> f32 {
        self.width(text, 1.0)
    }

    fn glyph_count(&self, text: &str) -> usize {
        TextFont::glyph_count(self, text)
    }
}

/// Ширина строки так, как её нарисует PDF.
///
/// * `size` — кегль, операнд `Tf`;
/// * `tracking` — межзнаковый интервал в пунктах, операнд `Tc`;
/// * `horizontal` — горизонтальный масштаб **долей**, а не процентами:
///   0,85 здесь — это `Tz 85` в потоке.
///
/// `Tc` добавляется после каждого глифа, включая пробелы и последний. Но
/// после последнего он лишь сдвигает позицию текста и ничего не рисует, а
/// строку вписывают и выравнивают по видимой ширине — поэтому интервалов на
/// один меньше, чем глифов.
pub fn width_with(
    metrics: &impl GlyphMetrics,
    text: &str,
    size: f32,
    tracking: f32,
    horizontal: f32,
) -> f32 {
    line_width(
        metrics.advance_em(text),
        metrics.glyph_count(text),
        size,
        tracking,
        horizontal,
    )
}

/// Та же формула, но по заранее посчитанным слагаемым — для переноса, где
/// строка собирается из слов и мерить её заново было бы расточительно.
fn line_width(advance_em: f32, glyphs: usize, size: f32, tracking: f32, horizontal: f32) -> f32 {
    if glyphs == 0 {
        return 0.0;
    }
    // Скобки здесь и есть смысл функции: трекинг внутри, масштаб снаружи.
    (advance_em * size + (glyphs - 1) as f32 * tracking) * horizontal
}

// ---------------------------------------------------------------------------
// Пределы
// ---------------------------------------------------------------------------

/// Пределы каскада: у каждой уступки свой потолок.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FitLimits {
    /// До какой доли естественной ширины строку может сузить трекинг.
    ///
    /// 0,92 — это около −0,04 кегля на знак для обычного текста; в терминах
    /// вёрсточных программ — трекинг −40. Дальше буквы начинают слипаться.
    #[serde(default = "default_min_tracking")]
    pub min_tracking: f32,
    /// Предел горизонтального сжатия глифов: 0,85 — это `Tz 85`.
    #[serde(default = "default_min_horizontal")]
    pub min_horizontal: f32,
    /// Предел уменьшения кегля: 0,88 — «не более чем на 12 %».
    #[serde(default = "default_min_font_scale")]
    pub min_font_scale: f32,
    /// Сколько строк сверх исходного числа разрешено уместить в высоту рамки,
    /// поджав интерлиньяж. Ноль — договорное правило «новых строк не
    /// добавлять».
    #[serde(default)]
    pub extra_lines: u32,
    /// Предел сжатия интерлиньяжа в долях кегля — только при `extra_lines`.
    #[serde(default = "default_min_leading_factor")]
    pub min_leading_factor: f32,
    /// Разрешено ли выходить в поля.
    #[serde(default = "yes")]
    pub allow_overflow: bool,
    /// Не ближе этого к соседнему объекту, пункты.
    #[serde(default = "default_overflow_gap")]
    pub overflow_gap: f32,
    /// Не ближе этого к краю листа, пункты.
    ///
    /// Четверть дюйма: столько примерно не пропечатывает обычный принтер, и
    /// текст, выехавший туда, на бумаге просто обрежется.
    #[serde(default = "default_page_margin")]
    pub page_margin: f32,
    /// Насколько рамка может стать шире, в долях исходной ширины.
    #[serde(default = "default_max_overflow_ratio")]
    pub max_overflow_ratio: f32,
}

fn default_min_tracking() -> f32 {
    0.92
}
fn default_min_horizontal() -> f32 {
    0.85
}
fn default_min_font_scale() -> f32 {
    0.88
}
fn default_min_leading_factor() -> f32 {
    1.05
}
fn yes() -> bool {
    true
}
fn default_overflow_gap() -> f32 {
    6.0
}
fn default_page_margin() -> f32 {
    18.0
}
fn default_max_overflow_ratio() -> f32 {
    0.5
}

// Производный `Default` заполнил бы пределы нулями, не заглянув в
// `#[serde(default = "…")]`, — и каскад разрешил бы сжать текст в точку.
impl Default for FitLimits {
    fn default() -> Self {
        FitLimits {
            min_tracking: default_min_tracking(),
            min_horizontal: default_min_horizontal(),
            min_font_scale: default_min_font_scale(),
            extra_lines: 0,
            min_leading_factor: default_min_leading_factor(),
            allow_overflow: yes(),
            overflow_gap: default_overflow_gap(),
            page_margin: default_page_margin(),
            max_overflow_ratio: default_max_overflow_ratio(),
        }
    }
}

impl FitLimits {
    /// Пределы, приведённые к разумному.
    ///
    /// Они приходят из окна, и ноль в поле «предел кегля» не должен означать
    /// «сжимать до нуля», а двойка — «растягивать вдвое».
    fn sanitized(&self) -> FitLimits {
        FitLimits {
            min_tracking: self.min_tracking.clamp(0.8, 1.0),
            min_horizontal: self.min_horizontal.clamp(0.5, 1.0),
            min_font_scale: self.min_font_scale.clamp(0.5, 1.0),
            extra_lines: self.extra_lines.min(10),
            min_leading_factor: self.min_leading_factor.clamp(0.9, 3.0),
            allow_overflow: self.allow_overflow,
            overflow_gap: self.overflow_gap.clamp(0.0, 72.0),
            page_margin: self.page_margin.clamp(0.0, 144.0),
            max_overflow_ratio: self.max_overflow_ratio.clamp(0.0, 2.0),
        }
    }

    /// Наибольшее общее сжатие ступенями 1–3.
    fn floor(&self) -> f32 {
        self.min_tracking * self.min_horizontal * self.min_font_scale
    }
}

// ---------------------------------------------------------------------------
// Вход
// ---------------------------------------------------------------------------

/// Рамка абзаца — всё, что каскаду нужно знать об оригинале.
///
/// Всё здесь — в системе строки абзаца (`Direction::to_line_space`): ширина
/// идёт вдоль его строк, высота — поперёк. У обычного абзаца эта система
/// совпадает с собственной системой страницы, у повёрнутого на четверть —
/// повёрнута вместе с ним, и каскад о повороте не знает вовсе.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub rect: Rect,
    /// Базовая линия первой строки — от неё отсчитываются остальные.
    pub first_baseline: f32,
    pub font_size: f32,
    /// Расстояние между базовыми линиями.
    pub leading: f32,
    /// Сколько строк было в оригинале — столько же разрешено и переводу.
    pub line_count: u32,
    pub align: Align,
    /// Межколонники вокруг абзаца: расширяться в них нельзя. `None` — колонок
    /// нет или абзац идёт через них.
    pub column: Option<ColumnLimits>,
}

impl From<&TextBlock> for Frame {
    fn from(block: &TextBlock) -> Frame {
        Frame {
            rect: block.line_rect(),
            first_baseline: block.first_baseline,
            font_size: block.font_size,
            leading: block.leading,
            line_count: block.line_count,
            align: block.align,
            column: block.column,
        }
    }
}

/// Всё занятое на странице: чужие абзацы, картинки, линейки.
///
/// Собирается один раз на страницу — в `translate::strip_text` страница уже
/// открыта PDFium, и второй проход означал бы второе открытие документа.
///
/// Рамки — в собственных координатах страницы, одних для всех абзацев, куда
/// бы ни шли их строки. Повёрнутому абзацу страницу поворачивают вместе с ним
/// ([`PageObstacles::in_line_space`]).
#[derive(Debug, Clone)]
pub struct PageObstacles {
    pub page: u32,
    /// Граница листа: `CropBox`, если он есть, иначе `MediaBox`.
    pub media: Rect,
    pub items: Vec<Rect>,
}

impl PageObstacles {
    pub fn new(page: u32, media: Rect, items: Vec<Rect>) -> PageObstacles {
        PageObstacles { page, media, items }
    }

    /// Отмечает, что абзац занял новую рамку.
    ///
    /// Абзацы планируются по очереди, и без этой отметки два соседа, растущие
    /// навстречу друг другу, заняли бы один и тот же промежуток между
    /// колонками: каждый видел бы его свободным.
    ///
    /// Обе рамки — в собственных координатах страницы. План повёрнутого
    /// абзаца считается в системе его строки, и занятое переводится обратно
    /// (`Direction::from_line_space`): иначе соседу другого направления
    /// отметка досталась бы повёрнутой и легла бы не туда.
    pub fn claim(&mut self, original: Rect, taken: Rect) {
        if let Some(slot) = self.items.iter_mut().find(|item| **item == original) {
            *slot = taken;
        } else {
            self.items.push(taken);
        }
    }

    /// Та же страница в системе строки `direction` — для [`free_space`].
    ///
    /// Свободное место ищется вдоль строки и в полосе поперёк неё: у подписи,
    /// идущей по полю снизу вверх, «справа» — это выше по листу, а край листа
    /// и соседи поворачиваются вместе с ней. Поворот на четверть оборота
    /// переводит прямоугольник в прямоугольник, поэтому правила
    /// [`free_space`] — полоса, подложка, зазор — остаются теми же.
    pub fn in_line_space(&self, direction: Direction) -> PageObstacles {
        PageObstacles {
            page: self.page,
            media: direction.to_line_space(self.media),
            items: self.items.iter().map(|item| direction.to_line_space(*item)).collect(),
        }
    }
}

/// Сколько свободного места слева и справа от абзаца, пункты.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FreeSpace {
    pub left: f32,
    pub right: f32,
}

impl FreeSpace {
    /// Расширяться некуда.
    pub const NONE: FreeSpace = FreeSpace {
        left: 0.0,
        right: 0.0,
    };
}

// ---------------------------------------------------------------------------
// Результат
// ---------------------------------------------------------------------------

/// Ступени каскада — по порядку уступок.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FitStage {
    /// Влез как есть.
    Natural,
    /// Поджали интерлиньяж.
    Leading,
    /// Поджали межзнаковый интервал.
    Tracking,
    /// Сжали глифы по горизонтали.
    Horizontal,
    /// Уменьшили кегль.
    FontSize,
    /// Вышли в поля.
    Overflow,
    /// Не влез и после всего — текст выходит за рамку.
    Failed,
}

/// Одна строка плана.
#[derive(Debug, Clone, PartialEq)]
pub struct FitLine {
    pub text: String,
    /// Левый край — уже с учётом выравнивания и расширения.
    pub x: f32,
    pub baseline: f32,
    /// Видимая ширина при выбранных кегле, трекинге и масштабе.
    pub width: f32,
}

/// Готовый план набора одного абзаца.
#[derive(Debug, Clone)]
pub struct FitPlan {
    pub lines: Vec<FitLine>,
    /// Операнд `Tf`.
    pub font_size: f32,
    /// Кегль относительно оригинала — для отчёта.
    pub font_scale: f32,
    pub leading: f32,
    /// Горизонтальный масштаб долей. В поток идёт [`FitPlan::tz_operand`].
    pub horizontal: f32,
    /// Межзнаковый интервал в пунктах — операнд `Tc` как есть.
    pub tracking: f32,
    /// Рамка, в которую абзац лёг: шире исходной, если вышли в поля.
    pub rect: Rect,
    /// На сколько пунктов рамка стала шире исходной.
    pub expanded_by: f32,
    /// До какой ступени дошли — в отчёт и в подсказку интерфейса.
    pub stage: FitStage,
}

impl FitPlan {
    /// Уложился ли текст. Единственный источник этого признака: отдельное
    /// поле «переполнение» рядом со ступенью `Overflow` («вышли в поля»)
    /// путало бы два разных смысла одного слова.
    pub fn fits(&self) -> bool {
        self.stage != FitStage::Failed
    }

    /// Операнд `Tz` — проценты.
    pub fn tz_operand(&self) -> f32 {
        self.horizontal * 100.0
    }
}

// ---------------------------------------------------------------------------
// Разбор текста на слова
// ---------------------------------------------------------------------------

/// Кусок абзаца между двумя точками переноса.
///
/// В тексте с пробелами это слово и пробел за ним; у иероглифов — один знак,
/// иногда со скобкой или знаком препинания, которые от него не отрываются.
struct Piece {
    /// Байты самого куска в тексте абзаца, без пробела на конце.
    body: std::ops::Range<usize>,
    advance: f32,
    glyphs: usize,
    /// Пробел за куском. В конце строки он не рисуется и в ширину не идёт.
    gap_advance: f32,
    gap_glyphs: usize,
}

/// Текст, заранее измеренный по кускам.
///
/// Двоичный поиск переносит абзац десятки раз; мерить каждый кусок шрифтом
/// на каждой попытке — это шейпинг в горячем цикле. Благодаря аддитивности
/// метрик ширина любой строки собирается из готовых слагаемых.
struct Measured {
    /// Текст с пробелами, сведёнными к одному: перевод приходит и с
    /// переводами строк, и с двойными пробелами, а рисуется в строки заново.
    text: String,
    pieces: Vec<Piece>,
    /// Префиксные суммы ширины кусков: `advance_prefix[i]` — ширина кусков
    /// `0..i` вместе с пробелами за ними.
    ///
    /// Ширина строки спрашивается переносом для каждой строки-кандидата, а
    /// кандидатов столько же, сколько кусков. Считать её прямой суммой по
    /// кускам — значит считать одно и то же много раз; с префиксными
    /// суммами ширина строки стоит O(1).
    advance_prefix: Vec<f32>,
    /// Префиксные суммы числа глифов — с тем же делением.
    glyph_prefix: Vec<usize>,
    /// Средняя ширина знака по всему абзацу, при кегле 1 пт. От неё
    /// считается трекинг: доля сужения переводится в пункты на знак.
    average: f32,
}

impl Measured {
    fn new(text: &str, metrics: &impl GlyphMetrics) -> Measured {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut pieces = Vec::new();
        let mut start = 0;
        for at in textfont::break_points(&text) {
            let slice = &text[start..at];
            let body_len = slice.trim_end().len();
            let (body, gap) = slice.split_at(body_len);
            pieces.push(Piece {
                body: start..start + body_len,
                advance: metrics.advance_em(body),
                glyphs: metrics.glyph_count(body),
                gap_advance: if gap.is_empty() { 0.0 } else { metrics.advance_em(gap) },
                gap_glyphs: if gap.is_empty() { 0 } else { metrics.glyph_count(gap) },
            });
            start = at;
        }

        // Префиксные суммы считаются один раз, а дальше ширина любой строки
        // берётся из них двумя вычитаниями.
        let mut advance_prefix = Vec::with_capacity(pieces.len() + 1);
        let mut glyph_prefix = Vec::with_capacity(pieces.len() + 1);
        advance_prefix.push(0.0);
        glyph_prefix.push(0);
        let mut advance_sum = 0.0f32;
        let mut glyph_sum = 0usize;
        for piece in &pieces {
            advance_sum += piece.advance + piece.gap_advance;
            glyph_sum += piece.glyphs + piece.gap_glyphs;
            advance_prefix.push(advance_sum);
            glyph_prefix.push(glyph_sum);
        }

        let (advance, glyphs) = pieces.iter().enumerate().fold((0.0f32, 0usize), |(a, g), (i, p)| {
            let last = i + 1 == pieces.len();
            let gap_a = if last { 0.0 } else { p.gap_advance };
            let gap_g = if last { 0 } else { p.gap_glyphs };
            (a + p.advance + gap_a, g + p.glyphs + gap_g)
        });
        let average = if glyphs == 0 {
            0.0
        } else {
            advance / glyphs as f32
        };

        Measured {
            text,
            pieces,
            advance_prefix,
            glyph_prefix,
            average,
        }
    }

    /// Ширина строки из кусков `range`.
    fn width(&self, range: (usize, usize), setting: Setting) -> f32 {
        let (start, end) = range;
        if end <= start {
            return 0.0;
        }
        // Пробел за последним куском строки не рисуется: из префиксной суммы
        // его надо вычесть.
        let last = end - 1;
        let advance = self.advance_prefix[end] - self.advance_prefix[start]
            - self.pieces[last].gap_advance;
        let glyphs = self.glyph_prefix[end] - self.glyph_prefix[start]
            - self.pieces[last].gap_glyphs;
        line_width(
            advance,
            glyphs,
            setting.size,
            setting.tracking,
            setting.horizontal,
        )
    }

    /// Жадный перенос по кускам: диапазоны кусков по строкам.
    ///
    /// Алгоритм общий для всего приложения — [`textfont::first_fit`], а
    /// ширину строки-кандидата меряет [`Measured::width`]: из-за `Tc` она не
    /// сумма ширин кусков, и правило «одна формула ширины» остаётся в силе.
    ///
    /// Кусок шире строки встаёт на отдельную строку и остаётся шире — резать
    /// слова мы не умеем, а потерять их нельзя. Такая строка просто не
    /// проходит проверку [`Measured::fits`].
    fn wrap(&self, setting: Setting, width: f32) -> Vec<(usize, usize)> {
        textfont::first_fit(self.pieces.len(), |line| {
            self.width((line.start, line.end), setting) <= width + EPSILON
        })
        .into_iter()
        .map(|line| (line.start, line.end))
        .collect()
    }

    fn fits(&self, setting: Setting, width: f32, lines: usize) -> bool {
        let wrapped = self.wrap(setting, width);
        wrapped.len() <= lines
            && wrapped
                .iter()
                .all(|range| self.width(*range, setting) <= width + EPSILON)
    }

    /// Текст строки: от начала первого куска до конца последнего, без
    /// пробела на конце.
    fn text(&self, range: (usize, usize)) -> String {
        if range.1 <= range.0 {
            return String::new();
        }
        let from = self.pieces[range.0].body.start;
        let to = self.pieces[range.1 - 1].body.end;
        self.text[from..to].to_string()
    }
}

/// Сотая пункта: меньше, чем различает любое устройство вывода, и больше
/// ошибки округления `f32` на ширине строки.
const EPSILON: f32 = 0.01;

/// Параметры набора в единицах потока: кегль, `Tc`, доля `Tz`.
#[derive(Debug, Clone, Copy)]
struct Setting {
    size: f32,
    tracking: f32,
    horizontal: f32,
}

/// Доли трёх ступеней, произведение которых — общее сжатие.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Split {
    tracking: f32,
    horizontal: f32,
    size: f32,
}

impl Split {
    const NONE: Split = Split {
        tracking: 1.0,
        horizontal: 1.0,
        size: 1.0,
    };

    /// Раздаёт общее сжатие по ступеням по порядку уступок.
    ///
    /// Каждая берёт сколько может в пределах своего потолка и передаёт
    /// остаток дальше. Пока сжатие укладывается в пределы, произведение долей
    /// равно `k` в точности.
    fn of(k: f32, limits: &FitLimits) -> Split {
        let tracking = k.max(limits.min_tracking).min(1.0);
        let rest = k / tracking;
        let horizontal = rest.max(limits.min_horizontal).min(1.0);
        let rest = rest / horizontal;
        let size = rest.max(limits.min_font_scale).min(1.0);
        Split {
            tracking,
            horizontal,
            size,
        }
    }

    fn setting(self, base_size: f32, measured: &Measured) -> Setting {
        let size = base_size * self.size;
        Setting {
            size,
            // Доля сужения превращается в пункты на знак: сузить строку до
            // 0,92 — значит отнять по 8 % средней ширины знака у каждого.
            tracking: -(1.0 - self.tracking) * measured.average * size,
            horizontal: self.horizontal,
        }
    }

    /// Самая заметная из задействованных ступеней.
    fn stage(self) -> FitStage {
        const TOUCHED: f32 = 1.0 - 1e-4;
        if self.size < TOUCHED {
            FitStage::FontSize
        } else if self.horizontal < TOUCHED {
            FitStage::Horizontal
        } else if self.tracking < TOUCHED {
            FitStage::Tracking
        } else {
            FitStage::Natural
        }
    }
}

// ---------------------------------------------------------------------------
// Свободное место на странице
// ---------------------------------------------------------------------------

/// Меньше полупункта перекрытия — касание, а не соседство.
const TOUCH: f32 = 0.5;

/// Сколько места слева и справа от абзаца до ближайшего препятствия.
///
/// Препятствие — всё, что лежит в **полосе** абзаца по высоте (с запасом в
/// половину интерлиньяжа: выносные элементы соседей тоже занимают место) и
/// выходит за его край в сторону расширения. Соседняя колонка, картинка,
/// вертикальная линейка — всё это одинаково препятствия.
///
/// Объект, охватывающий абзац по ширине целиком, препятствием не считается:
/// это подложка — фон страницы, рамка вокруг текста, картинка скана, над
/// которой лежит распознанный слой. Считать его соседом значило бы запретить
/// расширение на любой странице с фоном.
pub fn free_space(
    rect: Rect,
    leading: f32,
    page: &PageObstacles,
    limits: &FitLimits,
) -> FreeSpace {
    let limits = limits.sanitized();
    let pad = leading.max(0.0) * 0.5;
    let (band_bottom, band_top) = (rect.y0 - pad, rect.y1 + pad);

    let mut left_limit = page.media.x0 + limits.page_margin;
    let mut right_limit = page.media.x1 - limits.page_margin;

    for item in &page.items {
        let overlap = item.y1.min(band_top) - item.y0.max(band_bottom);
        if overlap <= TOUCH {
            continue;
        }
        let encloses = item.x0 <= rect.x0 + TOUCH && item.x1 >= rect.x1 - TOUCH;
        if encloses {
            continue;
        }
        if item.x1 > rect.x1 + TOUCH {
            right_limit = right_limit.min(item.x0 - limits.overflow_gap);
        }
        if item.x0 < rect.x0 - TOUCH {
            left_limit = left_limit.max(item.x1 + limits.overflow_gap);
        }
    }

    FreeSpace {
        left: (rect.x0 - left_limit).max(0.0),
        right: (right_limit - rect.x1).max(0.0),
    }
}

/// Сколько всего можно добавить к ширине при данном выравнивании.
fn available_extra(align: Align, room: FreeSpace, cap: f32) -> f32 {
    let extra = match align {
        Align::Left | Align::Justify => room.right,
        Align::Right => room.left,
        // Центр обязан остаться центром — значит, поровну в обе стороны, и
        // потолок задаёт меньшая из них.
        Align::Center => 2.0 * room.left.min(room.right),
    };
    extra.min(cap).max(0.0)
}

/// Рамка, расширенная на `extra` в сторону, которую задаёт выравнивание.
fn widen(rect: Rect, align: Align, extra: f32) -> Rect {
    match align {
        Align::Left | Align::Justify => Rect::new(rect.x0, rect.y0, rect.x1 + extra, rect.y1),
        Align::Right => Rect::new(rect.x0 - extra, rect.y0, rect.x1, rect.y1),
        Align::Center => Rect::new(
            rect.x0 - extra / 2.0,
            rect.y0,
            rect.x1 + extra / 2.0,
            rect.y1,
        ),
    }
}

// ---------------------------------------------------------------------------
// Каскад
// ---------------------------------------------------------------------------

/// Итераций двоичного поиска хватает с большим запасом: интервал сжатия
/// шириной в треть единицы делится до десятитысячной за пятнадцать шагов.
const SEARCH_STEPS: usize = 30;

/// Наименьшее сжатие, при котором текст влезает, — или `None`, если не
/// влезает и при предельном.
fn least_compression(
    measured: &Measured,
    base_size: f32,
    width: f32,
    lines: usize,
    limits: &FitLimits,
) -> Option<Split> {
    let fits = |k: f32| {
        let split = Split::of(k, limits);
        measured.fits(split.setting(base_size, measured), width, lines)
    };

    if fits(1.0) {
        return Some(Split::NONE);
    }
    let floor = limits.floor();
    if !fits(floor) {
        return None;
    }

    // `low` влезает всегда, `high` — никогда.
    let (mut low, mut high) = (floor, 1.0f32);
    for _ in 0..SEARCH_STEPS {
        if high - low < 1e-4 {
            break;
        }
        let middle = (low + high) / 2.0;
        if fits(middle) {
            low = middle;
        } else {
            high = middle;
        }
    }
    Some(Split::of(low, limits))
}

/// Наименьшее расширение, при котором текст влезает при данном наборе.
fn least_expansion(
    measured: &Measured,
    setting: Setting,
    width: f32,
    lines: usize,
    most: f32,
) -> Option<f32> {
    if most <= EPSILON || !measured.fits(setting, width + most, lines) {
        return None;
    }
    // `low` не влезает, `high` влезает.
    let (mut low, mut high) = (0.0f32, most);
    for _ in 0..SEARCH_STEPS {
        if high - low < 0.05 {
            break;
        }
        let middle = (low + high) / 2.0;
        if measured.fits(setting, width + middle, lines) {
            high = middle;
        } else {
            low = middle;
        }
    }
    Some(high)
}

/// Подбирает набор абзаца: каскад уступок и, если не хватило, выход в поля.
///
/// `room` — свободное место по сторонам, обычно из [`free_space`]. Передаётся
/// готовым, а не считается здесь, чтобы вызывающий мог после каждого абзаца
/// отметить занятое ([`PageObstacles::claim`]) и следующий абзац увидел уже
/// новую картину.
pub fn plan(
    text: &str,
    frame: &Frame,
    metrics: &impl GlyphMetrics,
    limits: &FitLimits,
    room: FreeSpace,
) -> FitPlan {
    let mut limits = limits.sanitized();
    // У арабского буквы слова соединены, и трекинг рвёт соединения: слово
    // рассыпается на куски. Уступку берут масштаб и кегль.
    if textfont::joins_letters(text) {
        limits.min_tracking = 1.0;
    }
    let base_size = frame.font_size.max(1.0);
    let width = frame.rect.width().max(1.0);
    let measured = Measured::new(text, metrics);

    let mut lines = frame.line_count.max(1) as usize;
    // У однострочного абзаца разбор вёрстки интерлиньяжа не знает и отдаёт
    // ноль или кегль; для раскладки строк нужна правдоподобная величина.
    let mut leading = if frame.leading > base_size * 0.5 {
        frame.leading
    } else {
        base_size * 1.2
    };
    let mut floor_stage = FitStage::Natural;

    // Центрирование в многоколоночной полосе — ошибка распознавания: у
    // абзаца в узкой колонке центры строк совпадают и без всякого центрирования.
    // Переведённый блок держится левого края своей колонки и переносится
    // строго в её ширине, иначе текст встаёт поверх коридора.
    let align = if frame.align == Align::Center && frame.column.is_some() {
        Align::Left
    } else {
        frame.align
    };

    let assemble = |split: Split, rect: Rect, leading: f32, stage: FitStage| {
        let setting = split.setting(base_size, &measured);
        let wrapped = measured.wrap(setting, rect.width());
        layout(
            &measured,
            wrapped,
            setting,
            split,
            rect,
            frame,
            align,
            leading,
            stage,
        )
    };

    // --- 0. Интерлиньяж: лишняя строка в ту же высоту ---
    //
    // Граница — исходная последняя базовая линия, а не низ рамки. Рамка
    // включает выносные элементы, и счёт «от верха прописных до низа рамки»
    // сажал последнюю строку ниже, чем стояла последняя строка оригинала, —
    // то есть абзац всё-таки вырастал. У однострочного абзаца запаса нет
    // вовсе: две строки в высоту одной без наложения не встанут.
    if limits.extra_lines > 0 && lines > 1 {
        let span = (lines - 1) as f32 * leading;
        let tightest = base_size * limits.min_leading_factor;
        let room_lines = (span / tightest).floor() as usize + 1;
        let target = (lines + limits.extra_lines as usize).min(room_lines);
        if target > lines {
            leading = (span / (target - 1) as f32).min(leading).max(tightest);
            lines = target;
            floor_stage = FitStage::Leading;
        }
    }

    // --- 1–3. Трекинг, масштаб, кегль ---
    if let Some(split) = least_compression(&measured, base_size, width, lines, &limits) {
        let stage = split.stage().max(floor_stage);
        return assemble(split, frame.rect, leading, stage);
    }

    // --- 4. Поля ---
    // Сжатие исчерпано полностью — иначе мы бы сюда не попали, — и
    // расширение берётся наименьшее достаточное при нём.
    let floor = Split::of(limits.floor(), &limits);
    let floor_setting = floor.setting(base_size, &measured);
    // Межколонник — не поле страницы: расширяться в него нельзя ни при каком
    // выравнивании, даже если соседняя колонка на этой строке пуста.
    let room = match frame.column {
        Some(column) => FreeSpace {
            left: room.left.min((frame.rect.x0 - column.min_x).max(0.0)),
            right: room.right.min((column.max_x - frame.rect.x1).max(0.0)),
        },
        None => room,
    };
    let most = if limits.allow_overflow {
        available_extra(align, room, width * limits.max_overflow_ratio)
    } else {
        0.0
    };

    if let Some(extra) = least_expansion(&measured, floor_setting, width, lines, most) {
        let rect = widen(frame.rect, align, extra);
        return assemble(floor, rect, leading, FitStage::Overflow);
    }

    // --- Не влезло ---
    // Рисуем всё равно: потерянный абзац хуже вылезшего. Ширину берём
    // наибольшую доступную — так лишних строк под рамкой будет меньше всего.
    let rect = widen(frame.rect, align, most);
    assemble(floor, rect, leading, FitStage::Failed)
}

/// Раскладывает строки по местам.
#[allow(clippy::too_many_arguments)]
fn layout(
    measured: &Measured,
    wrapped: Vec<(usize, usize)>,
    setting: Setting,
    split: Split,
    rect: Rect,
    frame: &Frame,
    align: Align,
    leading: f32,
    stage: FitStage,
) -> FitPlan {
    let lines = wrapped
        .into_iter()
        .enumerate()
        .map(|(index, range)| {
            let width = measured.width(range, setting);
            // `Tz` растягивает смещения от начала строки, поэтому правый и
            // центральный край считаются по уже сжатой ширине — и попадают
            // точно.
            let x = match align {
                Align::Left | Align::Justify => rect.x0,
                Align::Right => rect.x1 - width,
                Align::Center => rect.x0 + (rect.width() - width) / 2.0,
            };
            FitLine {
                text: measured.text(range),
                x,
                baseline: frame.first_baseline - index as f32 * leading,
                width,
            }
        })
        .collect();

    FitPlan {
        lines,
        font_size: setting.size,
        font_scale: split.size,
        leading,
        horizontal: setting.horizontal,
        tracking: setting.tracking,
        rect,
        expanded_by: (rect.width() - frame.rect.width()).max(0.0),
        stage,
    }
}

// ---------------------------------------------------------------------------
// Абзацные рамки редактора
// ---------------------------------------------------------------------------
//
// «Редактировать текст» правит абзац целиком: рамку тянут за края, а текст
// внутри сам переносится по её ширине. Здесь — запись такой правки в
// документ: снять старые показы, сверстать новый текст в новую рамку и
// сдвинуть блоки ниже на разницу высот.
//
// Вёрстка идёт в **системе строки** ([Direction::to_line_space]): текст вдоль
// +X, верх букв в +Y. В координаты страницы её переводит одна матрица cm
// перед BT, поэтому один и тот же код верстает и прямой абзац, и подпись на
// полях, идущую снизу вверх.
//
// Выключка по формату — прогонами с собственным Td, а не оператором Tw: Tw
// действует только на однобайтовый код 32, а наш шрифт — Type0 с
// двухбайтовыми кодами (см. шапку модуля). Растягиваются все строки абзаца,
// кроме последней и строк перед принудительным переводом строки.
//
// Слово, которое не влезло в остаток строки, переносится по слогам
// (hyphenation); слово шире всей рамки режется по слогам, а если слогов не
// нашлось — по знакам. Кегль при этом не сжимается: размер рамки и шрифта
// задал человек.

/// Сотая пункта: меньше, чем различает любое устройство вывода.
const FRAME_EPSILON: f32 = 0.01;

/// На сколько пробел растёт и ужимается при выключке по формату.
///
/// TeX ужимает пробел до трети ширины и растягивает в полтора раза, Word —
/// примерно так же. Наша ширина строки считается без кернинга, поэтому
/// недостающее место выходит больше, чем у TeX, и границу берём с запасом.
const SPACE_STRETCH: f32 = 1.0;
const SPACE_SHRINK: f32 = 0.4;

/// Доля ширины рамки, ниже которой строка исходной вёрстки не растягивается.
///
/// Строка выключенного абзаца заполняет колонку; строка, поставленная
/// человеком, обычно короче. Растянутая короткая строка выглядела бы
/// разорванной.
const FULL_LINE: f32 = 0.8;

/// Правка рамки текста.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFrameEdit {
    /// Страница (с единицы).
    pub page: u32,
    /// Идентификатор рамки из editor_list_frames. Пусто — новая рамка
    /// («Добавить текст»): старого текста под ней нет.
    #[serde(default)]
    pub frame: String,
    /// Новый текст рамки с оформлением.
    pub spans: Vec<InlineSpan>,
    /// Новая рамка в координатах интерфейса.
    pub bbox: ViewRect,
    #[serde(default)]
    pub alignment: TextAlign,
    /// Кегль основного текста, пункты: им набираются прогоны без своего кегля.
    #[serde(default)]
    pub font_size: Option<f32>,
    /// Цвет #rrggbb для прогонов без своего цвета.
    #[serde(default)]
    pub color: Option<String>,
    /// Шаг строк в пунктах. По умолчанию — 1,2 кегля.
    #[serde(default)]
    pub line_height: Option<f32>,
    /// На сколько первая базовая линия отстоит от верхнего края рамки.
    #[serde(default)]
    pub first_baseline: Option<f32>,
    /// Сдвигать ли блоки ниже на разницу высот.
    #[serde(default)]
    pub shift_following: bool,
}

/// Итог записи рамки.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameCommitted {
    /// Сколько строк получилось.
    pub lines: u32,
    /// Сколько показов старого текста снято.
    pub removed: u32,
    /// Сколько показов блоков ниже сдвинуто.
    pub shifted: u32,
    /// На сколько сдвинуты блоки ниже, пункты: вниз — плюс.
    pub shift: f32,
    /// Текст не уместился в рамку по высоте.
    pub overflow: bool,
    /// Сколько фрагментов текста осталось в исходном шрифте страницы.
    pub kept_spans: u32,
    /// Сколько фрагментов текста пришлось набрать системным шрифтом.
    pub replaced_spans: u32,
    /// Символы, которых нет в исходном шрифте страницы.
    pub missing_glyphs: Vec<String>,
    /// Шрифт блока прочесть нельзя — текст набран системным шрифтом.
    pub font_unreadable: bool,
}

/// Отчёт о записи рамки.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFrameReport {
    pub outcome: OpOutcome,
    pub lines: u32,
    pub removed: u32,
    pub shifted: u32,
    pub shift: f32,
    pub overflow: bool,
    /// Сколько фрагментов текста осталось в исходном шрифте страницы.
    pub kept_spans: u32,
    /// Сколько фрагментов текста набрано системным шрифтом.
    pub replaced_spans: u32,
    /// Символы, которых нет в исходном шрифте страницы.
    pub missing_glyphs: Vec<String>,
    /// Шрифт блока прочесть нельзя — текст набран системным шрифтом.
    pub font_unreadable: bool,
}

fn real(value: f32) -> Object {
    Object::Real(value)
}

/// Имя шрифта для ядра по прогону: установленный (Times New Roman|bold) или
/// обобщённая гарнитура (serif-bold) с признаками прогона.
fn family_of(span: &InlineSpan) -> String {
    let name = span.font.trim();
    if name.contains('|') {
        let mut parts = name.split('|');
        let base = parts.next().unwrap_or("sans").trim();
        let mut bold = span.bold;
        let mut italic = span.italic;
        for flag in parts {
            match flag.trim().to_ascii_lowercase().as_str() {
                "bold" => bold = true,
                "italic" => italic = true,
                _ => {}
            }
        }
        return match (bold, italic) {
            (true, true) => format!("{base}|bold|italic"),
            (true, false) => format!("{base}|bold"),
            (false, true) => format!("{base}|italic"),
            // Без черты имя потеряет установленный шрифт.
            (false, false) => format!("{base}|regular"),
        };
    }
    FontFamily::parse(name)
        .with_flags(span.bold, span.italic)
        .name()
        .to_string()
}

/// Шрифт прогона рамки: исходный шрифт страницы или свой системный.
///
/// Уровень А — original: текст пишется именем исходного ресурса и его же
/// кодами, дубликат шрифта в документ не попадает, а Tz, Tc и Tw исходного
/// показа сохраняются. Уровень Б — font: встроенный системный шрифт, ближайший
/// к исходному, с калиброванным Tz.
struct FrameFace {
    /// Имя ресурса на странице: исходное (F1) или новое (MPED0).
    resource: String,
    /// Tz прогона, проценты.
    horizontal: f32,
    /// Tc и Tw исходного показа. У уровня Б — нули: наш шрифт двухбайтовый, и
    /// Tw на нём не действует (9.3.3).
    char_spacing: f32,
    word_spacing: f32,
    /// Системный шрифт, встроенный в документ.
    font: Option<TextFont>,
    /// Исходный шрифт страницы.
    original: Option<fontkeep::OriginalFont>,
    /// Ключ для повторного использования одного файла на несколько прогонов.
    key: String,
}

impl FrameFace {
    /// Шрифт без файла и без исходного словаря — моноширинная оценка для
    /// проверок вёрстки.
    #[cfg(test)]
    fn plain() -> FrameFace {
        FrameFace {
            resource: String::new(),
            horizontal: 100.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            font: None,
            original: None,
            key: String::new(),
        }
    }

    /// Может ли шрифт нарисовать «-» переноса.
    ///
    /// Уровень А держит текст в исходном шрифте страницы, а в его подмножестве
    /// дефиса может не быть вовсе — тогда перенос по слогам не ставится, и
    /// слово уходит на новую строку целиком. Свой шрифт (уровень Б) готовится
    /// вместе с дефисом, поэтому отказывается только исходный.
    fn can_hyphen(&self) -> bool {
        match &self.original {
            Some(original) => original.covers("-"),
            None => true,
        }
    }

    /// Ширина текста в пунктах — ровно то, что нарисует поток.
    fn width(&self, text: &str, size: f32) -> f32 {
        match (&self.original, &self.font) {
            (Some(original), _) => original.width(text, size, self.horizontal, self.char_spacing, self.word_spacing),
            (None, Some(font)) => font.width(text, size) * self.horizontal / 100.0,
            // Шрифта нет вовсе — грубая, но предсказуемая оценка.
            (None, None) => text.chars().count() as f32 * size * 0.5,
        }
    }

    fn ascent(&self, size: f32) -> f32 {
        match (&self.original, &self.font) {
            (Some(original), _) => original.ascent(size),
            (None, Some(font)) => font.ascent(size),
            (None, None) => size * 0.75,
        }
    }

    fn descent(&self, size: f32) -> f32 {
        match (&self.original, &self.font) {
            (Some(original), _) => original.descent(size),
            (None, Some(font)) => font.descent(size),
            (None, None) => -size * 0.25,
        }
    }

    /// Операторы показа: у исходного шрифта — одна строка его кодами, у
    /// системного — шейпинг TextFont.
    fn show(&self, text: &str, size: f32, rtl: bool) -> Vec<Operation> {
        if let Some(original) = &self.original {
            if let Some(bytes) = original.encode(text) {
                return vec![Operation::new("Tj", vec![original.operand(bytes)])];
            }
        }
        if let Some(font) = &self.font {
            return font.show_in(text, size, Some(rtl));
        }
        vec![Operation::new("Tj", vec![Object::String(text.as_bytes().to_vec(), StringFormat::Literal)])]
    }
}

/// Шрифты прогонов рамки.
struct Faces {
    /// Шрифт каждого прогона.
    faces: Vec<FrameFace>,
    /// Номер шрифта для каждого прогона.
    face_of: Vec<usize>,
    /// Прогоны после разбиения по словам.
    spans: Vec<InlineSpan>,
    /// Символы, которых нет в исходном шрифте страницы.
    missing: Vec<char>,
}

/// Куски прогона: слово вместе с пробелами за ним.
///
/// Разбивка нужна, чтобы исходный шрифт страницы сохранился там, где он
/// покрывает слово целиком. Раньше прогон уходил в системный шрифт из-за одной
/// недостающей буквы, и вид страницы менялся целиком.
fn word_chunks(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut start = 0usize;
    let mut seen_word = false;
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if !ch.is_whitespace() {
            seen_word = true;
            continue;
        }
        // Пробелы после слова относятся к нему же: разрядка и перенос слова
        // остаются внутри одного куска.
        let mut stop = at + ch.len_utf8();
        while let Some(&(next, nch)) = chars.peek() {
            if !nch.is_whitespace() {
                break;
            }
            stop = next + nch.len_utf8();
            chars.next();
        }
        if seen_word {
            out.push(&text[start..stop]);
            start = stop;
            seen_word = false;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Покрывает ли исходный шрифт весь кусок текста.
///
/// Перевод строки — не знак шрифта, а разрыв абзаца: он ничего не требует.
fn covered_by(font: &fontkeep::OriginalFont, chunk: &str) -> bool {
    chunk
        .chars()
        .all(|ch| ch == '\n' || ch == '\r' || font.has_char(ch))
}

/// Шрифты прогонов и номер шрифта для каждого прогона.
///
/// Уровень А срабатывает, когда все символы прогона есть в исходном шрифте
/// страницы. Иначе — уровень Б: ближайший системный шрифт с калиброванным Tz.
///
/// Прогон режется по словам: одно слово, которого нет в подмножестве, уводит
/// в системный шрифт только себя, а не весь абзац.
fn faces_of(
    doc: &mut Document,
    page_id: ObjectId,
    spans: &[InlineSpan],
    system_only: bool,
) -> AppResult<Faces> {
    let mut faces: Vec<FrameFace> = Vec::new();
    let mut face_of: Vec<usize> = Vec::with_capacity(spans.len());
    let mut out_spans: Vec<InlineSpan> = Vec::with_capacity(spans.len());
    // Шрифты, которым предстоит попасть в документ: подмножество пишется
    // после набора, иначе глифы второго прогона в него не попадут.
    let mut pending: Vec<usize> = Vec::new();
    // Символы, которых нет в исходном шрифте страницы: о них человек должен
    // узнать, иначе подмена шрифта остаётся незаметной.
    let mut missing: Vec<char> = Vec::new();

    for span in spans {
        let original = match span.font_object_id {
            Some(id) if !span.font_resource_name.is_empty() => fontkeep::OriginalFont::load(doc, id),
            _ => None,
        };
        // Куски прогона и признак «исходный шрифт его покрывает».
        let mut groups: Vec<(String, bool)> = Vec::new();
        for chunk in word_chunks(&span.text) {
            // Блок с непрочитанным шрифтом идёт сразу системным: его исходный
            // шрифт не даст читаемого текста — ни сейчас, ни после правки.
            let covered = !system_only
                && original
                    .as_ref()
                    .is_some_and(|font| covered_by(font, chunk));
            if !covered && !system_only {
                if let Some(font) = &original {
                    for ch in chunk.chars() {
                        if !matches!(ch, '\n' | '\r') && !font.has_char(ch) && !missing.contains(&ch) {
                            missing.push(ch);
                        }
                    }
                }
            }
            match groups.last_mut() {
                Some((text, flag)) if *flag == covered => text.push_str(chunk),
                _ => groups.push((chunk.to_string(), covered)),
            }
        }
        for (text, covered) in groups {
            let piece = InlineSpan {
                text,
                ..span.clone()
            };
            let index = face_for(
                doc,
                &piece,
                original.as_ref(),
                covered,
                &mut faces,
                &mut pending,
            )?;
            face_of.push(index);
            out_spans.push(piece);
        }
    }

    // Вторая фаза набора: подмножество пишется в документ, когда набор
    // закончен. Раньше install звался внутри цикла, и в документ попадало
    // подмножество первого прогона, а не собранное множество.
    for index in pending {
        let Some(font) = faces[index].font.as_ref() else {
            continue;
        };
        let id = font.install(doc)?;
        let resource = pdfdoc::free_resource_name(doc, page_id, "Font", "MPED");
        pdfdoc::add_page_resource(doc, page_id, "Font", &resource, id)?;
        faces[index].resource = resource;
    }
    Ok(Faces {
        faces,
        face_of,
        spans: out_spans,
        missing,
    })
}

/// Шрифт прогона: исходный шрифт страницы или свой системный.
///
/// «covered» — покрывает ли исходный шрифт текст прогона целиком.
fn face_for(
    doc: &mut Document,
    span: &InlineSpan,
    original: Option<&fontkeep::OriginalFont>,
    covered: bool,
    faces: &mut Vec<FrameFace>,
    pending: &mut Vec<usize>,
) -> AppResult<usize> {
    // Перенос по слогам дописывает «-»: свой шрифт готовим вместе с ним.
    let text = format!("{} -", span.text);
    let size = if span.size.is_finite() && span.size > 0.0 {
        span.size
    } else {
        11.0
    };
    let original_horizontal = span
        .original_horizontal_scale
        .clamp(fontkeep::TZ_MIN, fontkeep::TZ_MAX);

    // --- Уровень А: исходный шрифт страницы ---
    //
    // Проверяем сам текст прогона, а не текст с дефисом: дефиса в подмножестве
    // может не быть, и тогда правка ушла бы чужим шрифтом из-за знака, который
    // вёрстка и не поставит.
    if covered {
        if let Some(original) = original {
            faces.push(FrameFace {
                resource: String::from_utf8_lossy(&span.font_resource_name).to_string(),
                horizontal: original_horizontal,
                char_spacing: span.original_char_spacing,
                word_spacing: span.original_word_spacing,
                font: None,
                original: Some(original.clone()),
                // Ключ — по самому имени ресурса: два разных исходных шрифта с
                // именами одинаковой длины («F1» и «F2») схлопывались в один, и
                // второй прогон печатался чужим шрифтом.
                key: format!("orig:{}", String::from_utf8_lossy(&span.font_resource_name)),
            });
            return Ok(faces.len() - 1);
        }
    }

    // --- Уровень Б: ближайший системный шрифт и калибровка Tz ---
    let family = family_of(span);
    let mut font = flow::font_for(&family, &text);
    let mut horizontal = original_horizontal;
    if let Some(id) = span.font_object_id {
        let metrics = fontkeep::source_metrics(doc, id);
        if let Some(pick) = fontkeep::pick_system_font(&metrics, &text) {
            font = TextFont::load_file(&pick.path, pick.index, FontFamily::parse(&pick.family));
        }
        if let Some(original) = original {
            let sample = fontkeep::reference_sample(original, &font, &span.text);
            horizontal = fontkeep::calibrate_horizontal(
                original,
                &font,
                &sample,
                span.original_horizontal_scale,
                size,
            );
        }
    }

    // Один файл на несколько прогонов одного начертания.
    //
    // Ключ включает выбранный системный шрифт: одно и то же семейство для
    // латиницы и для кириллицы — это два разных файла, а глифы одного файла в
    // подмножество другого не попадают.
    let key = format!("{family}|{horizontal:.2}|{}", font.identity());
    if let Some(known) = faces.iter().position(|face| face.key == key && face.font.is_some()) {
        // Тот же шрифт и то же начертание: глифы дописываем в его же
        // подмножество. Раньше здесь был continue, и второй прогон оставался
        // без своих букв — они выходили пустыми прямоугольниками.
        if let Some(known_font) = faces[known].font.as_mut() {
            known_font.prepare(&text);
        }
        return Ok(known);
    }
    font.prepare(&text);
    let index = faces.len();
    pending.push(index);
    faces.push(FrameFace {
        // Имя ресурса появится во второй фазе, когда шрифт встанет в документ.
        resource: String::new(),
        horizontal,
        char_spacing: 0.0,
        word_spacing: 0.0,
        font: Some(font),
        original: None,
        key,
    });
    Ok(index)
}


/// Текст рамки и всё, что нужно, чтобы его сверстать и нарисовать.
struct FrameStyled<'a> {
    spans: &'a [InlineSpan],
    faces: &'a [FrameFace],
    /// Номер шрифта для каждого прогона.
    face_of: Vec<usize>,
    base_size: f32,
    base_color: Rgb,
}

impl FrameStyled<'_> {
    fn size(&self, span: usize) -> f32 {
        let size = self.spans[span].size;
        if size.is_finite() && size > 0.0 {
            size
        } else {
            self.base_size
        }
    }

    fn width(&self, span: usize, text: &str) -> f32 {
        self.face(span).map_or(0.0, |face| face.width(text, self.size(span)))
    }

    fn face(&self, span: usize) -> Option<&FrameFace> {
        self.faces.get(*self.face_of.get(span)?)
    }

    /// Есть ли в шрифте прогона дефис для переноса по слогам.
    fn can_hyphen(&self, span: usize) -> bool {
        self.face(span).map_or(true, |face| face.can_hyphen())
    }

    fn color(&self, span: usize) -> Rgb {
        let color = self.spans[span].color.trim();
        if color.is_empty() {
            self.base_color
        } else {
            Rgb::parse(color)
        }
    }
}

/// Кусок текста внутри прогона: слово и пробелы за ним.
#[derive(Debug, Clone, PartialEq)]
struct FramePiece {
    span: usize,
    start: usize,
    end: usize,
    gap_end: usize,
    width: f32,
    gap: f32,
    /// Кусок кончается переносом: к тексту приписан «-».
    hyphen: bool,
    /// После куска — принудительный перевод строки.
    brk: bool,
}

/// Строки текста по переводам \n (и \r\n): байтовые диапазоны.
fn hard_lines(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for (at, ch) in text.char_indices() {
        if ch == '\n' {
            let mut end = at;
            if end > start && text.as_bytes()[end - 1] == b'\r' {
                end -= 1;
            }
            out.push((start, end));
            start = at + 1;
        }
    }
    let mut end = text.len();
    if end > start && text.as_bytes()[end - 1] == b'\r' {
        end -= 1;
    }
    out.push((start, end));
    out
}

/// Куски текста рамки: слова с пробелами за ними, у иероглифов — по знаку.
fn pieces_of(styled: &FrameStyled) -> Vec<FramePiece> {
    let mut out = Vec::new();
    for (index, span) in styled.spans.iter().enumerate() {
        if span.text.is_empty() {
            continue;
        }
        let lines = hard_lines(&span.text);
        for (number, (start, end)) in lines.iter().enumerate() {
            // Пустая строка в самом конце прогона — следствие перевода строки
            // в его конце: перенос уже несёт кусок перед собой, а пустая строка
            // сверху добавила бы лишнюю. Так выходило, когда строку начинал
            // другой шрифт (формула): абзац становился на строку выше рамки,
            // и текст вылезал из неё.
            if number + 1 == lines.len() && end == start && span.text.ends_with('\n') {
                continue;
            }
            let line = &span.text[*start..*end];
            let wraps = textfont::wrap_pieces(line, |piece| styled.width(index, piece));
            if wraps.is_empty() {
                // Пустая строка — тоже строка: отступ между абзацами.
                out.push(FramePiece {
                    span: index,
                    start: *start,
                    end: *end,
                    gap_end: *end,
                    width: 0.0,
                    gap: 0.0,
                    hyphen: false,
                    brk: true,
                });
                continue;
            }
            let last = wraps.len() - 1;
            for (at, piece) in wraps.into_iter().enumerate() {
                out.push(FramePiece {
                    span: index,
                    start: start + piece.start,
                    end: start + piece.end,
                    gap_end: start + piece.gap_end,
                    width: piece.width,
                    gap: piece.gap,
                    hyphen: false,
                    // Перевод строки внутри прогона — граница абзаца; в конце
                    // последнего прогона — тоже, чтобы строка закрылась.
                    brk: at == last && (number + 1 < lines.len() || index + 1 == styled.spans.len()),
                });
            }
        }
    }
    out
}

thread_local! {
    /// Словари переносов: разбор встроенного словаря — дело небыстрое, а
    /// рамка переносит слова по многу раз за одну правку.
    static RUSSIAN: RefCell<Option<Standard>> = const { RefCell::new(None) };
    static ENGLISH: RefCell<Option<Standard>> = const { RefCell::new(None) };
}

/// Слоги слова — байтовые позиции, где его можно разорвать переносом.
fn syllable_breaks(word: &str) -> Vec<usize> {
    if word.chars().count() < 5 || !word.chars().all(char::is_alphabetic) {
        return Vec::new();
    }
    let cyrillic = word.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let latin = word.chars().any(|c| c.is_ascii_alphabetic());
    match (cyrillic, latin) {
        (true, false) => RUSSIAN.with(|slot| hyphenate(slot, Language::Russian, word)),
        (false, true) => ENGLISH.with(|slot| hyphenate(slot, Language::EnglishUS, word)),
        _ => Vec::new(),
    }
}

fn hyphenate(slot: &RefCell<Option<Standard>>, language: Language, word: &str) -> Vec<usize> {
    let mut dictionary = slot.borrow_mut();
    if dictionary.is_none() {
        *dictionary = Standard::from_embedded(language).ok();
    }
    dictionary
        .as_ref()
        .map(|dictionary| dictionary.hyphenate(word).breaks)
        .unwrap_or_default()
}

/// Отрезает от слова столько, сколько влезет в room, — по слогам. С двух
/// сторон от переноса остаётся не меньше двух букв.
fn split_to_fit(piece: &FramePiece, text: &str, room: f32, styled: &FrameStyled) -> Option<(FramePiece, FramePiece)> {
    // Дефиса в шрифте нет — переносить нечем: слово уйдёт на новую строку.
    if !styled.can_hyphen(piece.span) {
        return None;
    }
    let word = &text[piece.start..piece.end];
    let hyphen = styled.width(piece.span, "-");
    let mut best = None;
    for at in syllable_breaks(word) {
        let (head, tail) = (&word[..at], &word[at..]);
        if head.chars().count() < 2 || tail.chars().count() < 2 {
            continue;
        }
        if styled.width(piece.span, head) + hyphen > room + FRAME_EPSILON {
            break;
        }
        best = Some(at);
    }
    let at = best?;
    let head_width = styled.width(piece.span, &word[..at]) + hyphen;
    Some((
        FramePiece {
            span: piece.span,
            start: piece.start,
            end: piece.start + at,
            gap_end: piece.start + at,
            width: head_width,
            gap: 0.0,
            hyphen: true,
            brk: false,
        },
        FramePiece {
            span: piece.span,
            start: piece.start + at,
            end: piece.end,
            gap_end: piece.gap_end,
            width: styled.width(piece.span, &word[at..]),
            gap: piece.gap,
            hyphen: false,
            brk: piece.brk,
        },
    ))
}

/// Слово шире строки: режется по слогам, а если слогов не нашлось — по
/// знакам, как это делает Word.
fn split_overlong(piece: &FramePiece, text: &str, width: f32, styled: &FrameStyled) -> Vec<FramePiece> {
    // Без дефиса в шрифте слово режется по знакам, как это делает Word.
    let hyphen_ok = styled.can_hyphen(piece.span);
    let hyphen = styled.width(piece.span, "-");
    let mut out = Vec::new();
    let mut start = piece.start;
    loop {
        let rest = &text[start..piece.end];
        if styled.width(piece.span, rest) <= width + FRAME_EPSILON {
            break;
        }
        let mut cut: Option<(usize, bool)> = None;
        for at in if hyphen_ok { syllable_breaks(rest) } else { Vec::new() } {
            let (head, tail) = (&rest[..at], &rest[at..]);
            if head.chars().count() < 2 || tail.chars().count() < 2 {
                continue;
            }
            if styled.width(piece.span, head) + hyphen > width + FRAME_EPSILON {
                break;
            }
            cut = Some((at, true));
        }
        let (at, with_hyphen) = cut.unwrap_or_else(|| {
            // Ни одного слога не влезло: режем по знакам, без переноса. В
            // строке всегда остаётся хотя бы один знак.
            let mut at = 0;
            for (offset, ch) in rest.char_indices() {
                let next = offset + ch.len_utf8();
                if offset > 0 && styled.width(piece.span, &rest[..next]) > width + FRAME_EPSILON {
                    break;
                }
                at = next;
            }
            (at, false)
        });
        let head_end = start + at;
        let head_width = styled.width(piece.span, &text[start..head_end]) + if with_hyphen { hyphen } else { 0.0 };
        out.push(FramePiece {
            span: piece.span,
            start,
            end: head_end,
            gap_end: head_end,
            width: head_width,
            gap: 0.0,
            hyphen: with_hyphen,
            brk: false,
        });
        start = head_end;
    }
    out.push(FramePiece {
        span: piece.span,
        start,
        end: piece.end,
        gap_end: piece.gap_end,
        width: styled.width(piece.span, &text[start..piece.end]),
        gap: piece.gap,
        hyphen: false,
        brk: piece.brk,
    });
    out
}

/// Кладёт кусок на пустую строку: целиком, а если он шире строки — по
/// частям, каждая из которых закрывает свою строку.
fn place_alone(
    piece: FramePiece,
    text: &str,
    width: f32,
    styled: &FrameStyled,
    lines: &mut Vec<Vec<FramePiece>>,
    current: &mut Vec<FramePiece>,
    filled: &mut f32,
) {
    if piece.width <= width + FRAME_EPSILON {
        *filled = piece.width;
        current.push(piece);
        return;
    }
    let mut chunks = split_overlong(&piece, text, width, styled).into_iter().peekable();
    while let Some(chunk) = chunks.next() {
        if chunks.peek().is_some() {
            lines.push(vec![chunk]);
        } else {
            *filled = chunk.width;
            current.push(chunk);
        }
    }
}

/// Строки рамки в том виде, в каком их набрал документ.
///
/// Документ ужимал строки под свою колонку, и по метрикам ядра такая строка
/// выходит шире на пару процентов. Набор берёт ширину из документа: строка
/// остаётся строкой, а её пробелы встают так, как стояли в документе.
struct OriginalLines<'a> {
    /// Текст рамки: его строки разделены переводом строки.
    text: &'a str,
    /// Ширина каждой строки текста, в том же порядке.
    widths: &'a [f32],
    /// С какой строки искать следующую: строки идут по порядку.
    taken: usize,
}

impl OriginalLines<'_> {
    /// Ширина строки документа с таким текстом.
    ///
    /// `None` — такой строки в документе нет: человек её переписал, и набор
    /// ведёт её по-своему.
    fn width_of(&mut self, line: &str) -> Option<f32> {
        for (index, original) in self.text.split('\n').enumerate() {
            if index < self.taken {
                continue;
            }
            if original.trim_end_matches('\r') == line {
                self.taken = index + 1;
                return self.widths.get(index).copied();
            }
        }
        None
    }
}

/// Текст строки по её кускам: слово, пробелы за ним, слово, пробелы…
fn group_text(group: &[FramePiece], styled: &FrameStyled) -> String {
    let mut out = String::new();
    for piece in group {
        let text = styled.spans[piece.span].text.as_str();
        out.push_str(&text[piece.start..piece.end]);
        if piece.gap_end > piece.end {
            out.push_str(&text[piece.end..piece.gap_end]);
        }
    }
    out
}

/// Пробелы строки так, чтобы строка стала шириной `target`.
///
/// Пробелы в строке документа ужаты под его колонку; набор ужимает их так
/// же — и строка встаёт на те же места, что и в документе.
fn set_gaps(group: &mut [FramePiece], target: f32) {
    let gaps = group.len().saturating_sub(1);
    if gaps == 0 {
        return;
    }
    let words: f32 = group.iter().map(|piece| piece.width).sum();
    let gap = ((target - words) / gaps as f32).max(0.0);
    for piece in group.iter_mut().take(gaps) {
        piece.gap = gap;
    }
}

/// Набор кусков по строкам.
///
/// Строка исходной вёрстки — не перенос набора, а строка документа: её ширину
/// задал сам документ, и набор не вправе её переставлять. Такая строка
/// остаётся строкой: берёт свою ширину из документа и ужимает пробелы так же,
/// как это сделал документ. Не помещается — набирается заново, по словам, как
/// любой набор.
///
/// `original` — строки рамки в том виде, в каком их набрал документ. Без них
/// набор меряет строку своими метриками, и строка документа — шире их на пару
/// процентов — переносится заново, а абзац вырастает на строку.
///
/// `first_width` — ширина первой строки: у неё отступ первой строки, и места
/// под текст остаётся меньше, чем под остальные строки.
fn fill(
    pieces: Vec<FramePiece>,
    styled: &FrameStyled,
    width: f32,
    first_width: f32,
    mut original: Option<OriginalLines<'_>>,
) -> Vec<Vec<FramePiece>> {
    let mut lines: Vec<Vec<FramePiece>> = Vec::new();
    // Строка исходной вёрстки — куски, кончающиеся переводом строки.
    let mut group: Vec<FramePiece> = Vec::new();
    for piece in pieces {
        let brk = piece.brk;
        group.push(piece);
        if !brk {
            continue;
        }
        // Первая строка абзаца уже остальных: у неё отступ первой строки.
        let limit = if lines.is_empty() { first_width } else { width };
        // Строка документа: её ширина известна, и набор не переносит её
        // заново — пробелы встают так, как стояли в документе.
        if let Some(original) = original.as_mut() {
            let text = group_text(&group, styled);
            if let Some(target) = original.width_of(&text) {
                if target <= limit + FRAME_EPSILON {
                    set_gaps(&mut group, target);
                    let (natural, _) = line_measure(&group);
                    if natural <= limit + FRAME_EPSILON {
                        lines.push(std::mem::take(&mut group));
                        continue;
                    }
                }
            }
        }
        let (natural, shrink) = line_measure(&group);
        if natural <= limit + shrink + FRAME_EPSILON {
            lines.push(std::mem::take(&mut group));
            continue;
        }
        // Строка не помещается даже с ужимом пробелов: набираем её заново.
        wrap_group(std::mem::take(&mut group), styled, width, first_width, &mut lines);
    }
    // Хвост без перевода строки — обычный набор: его слова переносятся.
    if !group.is_empty() {
        wrap_group(group, styled, width, first_width, &mut lines);
    }
    lines
}

/// Ширина строки и на сколько её можно ужать пробелами.
///
/// Промежуток ужимается только после настоящего слова: ведущий отступ
/// абзаца ужимать незачем.
fn line_measure(line: &[FramePiece]) -> (f32, f32) {
    let mut width: f32 = line.iter().map(|piece| piece.width).sum();
    let mut shrink = 0.0f32;
    for pair in line.windows(2) {
        let gap = pair[0].gap;
        width += gap;
        if gap > 0.0 && pair[0].end > pair[0].start {
            shrink += gap * SPACE_SHRINK;
        }
    }
    (width, shrink)
}

/// Жадный перенос кусков по строкам: следующий кусок идёт в строку, пока
/// влезает; не влез — переносится по слокам или уходит на новую строку.
fn wrap_group(
    group: Vec<FramePiece>,
    styled: &FrameStyled,
    width: f32,
    first_width: f32,
    lines: &mut Vec<Vec<FramePiece>>,
) {
    let mut current: Vec<FramePiece> = Vec::new();
    let mut filled = 0.0f32;
    // На сколько строка может ужаться промежутками: строка, которая чуть шире
    // рамки, иначе распалась бы на две, и абзац вырос бы высоты.
    let mut shrinkable = 0.0f32;
    for piece in group {
        // Первая строка абзаца уже остальных: у неё отступ первой строки.
        let limit = if lines.is_empty() { first_width } else { width };
        let text = styled.spans[piece.span].text.as_str();
        let gap = current.last().map_or(0.0, |last| last.gap);
        // Промежуток ужимается только после настоящего слова.
        let gap_shrink = current.last().map_or(0.0, |last| {
            if last.end > last.start {
                last.gap * SPACE_SHRINK
            } else {
                0.0
            }
        });
        let natural = filled + gap + piece.width;
        // Строка исходной вёрстки шире рамки на пару пунктов: её пробелы
        // ужимаются, и строка остаётся на месте. Строку, которую переносили
        // мы, ужимать нельзя — её перенос правильный.
        let fits = natural <= limit + FRAME_EPSILON
            || (piece.brk && natural <= limit + shrinkable + gap_shrink + FRAME_EPSILON);
        if fits {
            filled = natural;
            shrinkable += gap_shrink;
            let brk = piece.brk;
            current.push(piece);
            if brk {
                lines.push(std::mem::take(&mut current));
                filled = 0.0;
                shrinkable = 0.0;
            }
            continue;
        }
        if !current.is_empty() {
            if let Some((head, tail)) = split_to_fit(&piece, text, limit - filled - gap, styled) {
                let brk = tail.brk;
                current.push(head);
                lines.push(std::mem::take(&mut current));
                filled = tail.width;
                shrinkable = 0.0;
                current.push(tail);
                if brk {
                    lines.push(std::mem::take(&mut current));
                    filled = 0.0;
                }
                continue;
            }
            lines.push(std::mem::take(&mut current));
            filled = 0.0;
        }
        let brk = piece.brk;
        place_alone(piece, text, limit, styled, &mut *lines, &mut current, &mut filled);
        shrinkable = 0.0;
        if brk && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            filled = 0.0;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
}
/// Прогон строки: текст одного оформления и его место.
#[derive(Debug, Clone, PartialEq)]
struct FrameRun {
    span: usize,
    text: String,
    /// Начало прогона по горизонтали; у строки справа налево — правый край.
    x: f32,
    width: f32,
}

/// Свёрстанная строка рамки.
#[derive(Debug, Clone, PartialEq)]
struct FrameLaidLine {
    runs: Vec<FrameRun>,
    baseline: f32,
    rtl: bool,
}

/// Пробелы строки, как они будут нарисованы.
fn spaces(text: &str) -> String {
    " ".repeat(text.chars().count())
}

/// Верстает текст рамки в прямоугольник frame (система строки, ось Y вверх).
///
/// `indent` — отступ первой строки, «красная строка»: первая строка абзаца
/// начинается на него правее остальных, и места под текст у неё меньше.
fn lay_out(
    styled: &FrameStyled,
    frame: Rect,
    line_height: f32,
    first_baseline: f32,
    align: TextAlign,
    indent: f32,
    original: Option<OriginalLines<'_>>,
) -> Vec<FrameLaidLine> {
    let width = frame.width();
    let indent = indent.max(0.0).min(width.max(0.0));
    let lines = fill(
        pieces_of(styled),
        styled,
        width,
        (width - indent).max(0.0),
        original,
    );
    let whole: String = styled.spans.iter().map(|span| span.text.as_str()).collect();
    let rtl = textfont::is_rtl(&whole);
    let count = lines.len();
    lines
        .into_iter()
        .enumerate()
        .map(|(index, line)| {
            // Отступ есть только у первой строки абзаца.
            let shift = if index == 0 { indent } else { 0.0 };
            let avail = width - shift;
            // Последняя строка абзаца в выключку не идёт: она короткая.
            let last_line = index + 1 == count;
            let natural: f32 = line.iter().map(|piece| piece.width).sum::<f32>()
                + line.windows(2).map(|pair| pair[0].gap).sum::<f32>();
            // Растяжимый промежуток — только после настоящего слова: ведущий
            // отступ абзаца растягивать незачем.
            let gaps: Vec<f32> = line
                .windows(2)
                .filter(|pair| pair[0].gap > 0.0 && pair[0].end > pair[0].start)
                .map(|pair| pair[0].gap)
                .collect();
            let gap_total: f32 = gaps.iter().sum();
            let stretchable = gaps.len();
            // Строка, кончающаяся переносом, — строка исходной вёрстки: её
            // ширину задал документ. Короткую такую строку растягивать нельзя:
            // перенос поставил человек, и слова разъехались бы.
            let hard = line.last().is_some_and(|piece| piece.brk);
            let full = natural >= avail * FULL_LINE;
            let justify = align == TextAlign::Justify
                && !last_line
                && stretchable > 0
                && !rtl
                && (!hard || full);
            // Не хватает места — пробелы ужимаются: строка исходной вёрстки
            // шире рамки на пару пунктов, и без ужима она распалась бы на две.
            let deficit = natural - avail;
            let stretch = if justify && deficit < 0.0 {
                (-deficit / gap_total).min(SPACE_STRETCH)
            } else {
                0.0
            };
            let shrink = if deficit > 0.0 && hard && stretchable > 0 && !rtl {
                (deficit / gap_total).min(SPACE_SHRINK)
            } else {
                0.0
            };
            // Ширина строки после растяжения и ужима.
            let placed = natural + gap_total * (stretch - shrink);
            let align = match (align, rtl) {
                (TextAlign::Left | TextAlign::Justify, true) => TextAlign::Right,
                (other, _) => other,
            };
            let start = match align {
                TextAlign::Left | TextAlign::Justify => frame.x0 + shift,
                TextAlign::Center => frame.x0 + shift + (avail - placed).max(0.0) / 2.0,
                TextAlign::Right => frame.x1 - placed,
            };
            let mut runs: Vec<FrameRun> = Vec::new();
            let mut x = start;
            for (at, piece) in line.iter().enumerate() {
                let text = &styled.spans[piece.span].text;
                let word = &text[piece.start..piece.end];
                let body = if piece.hyphen {
                    format!("{word}-")
                } else {
                    word.to_string()
                };
                let (gap, between) = if at == 0 {
                    (0.0, String::new())
                } else {
                    let previous = &line[at - 1];
                    // Промежуток тянется или ужимается вместе со строкой.
                    let elastic = previous.gap > 0.0 && previous.end > previous.start;
                    let gap = if elastic {
                        previous.gap * (1.0 + stretch - shrink)
                    } else {
                        previous.gap
                    };
                    // Пробелы за предыдущим словом лежат в его же прогоне: на
                    // границе прогонов `piece.start` — смещение в другом тексте.
                    let between = spaces(&styled.spans[previous.span].text[previous.end..previous.gap_end]);
                    (gap, between)
                };
                x += gap;
                match runs.last_mut() {
                    Some(run) if run.span == piece.span && !justify && shrink <= 0.0 => {
                        run.text.push_str(&between);
                        run.text.push_str(&body);
                        run.width += gap + piece.width;
                    }
                    Some(run) => {
                        // Пробел дорисовывается прежним прогоном, а следующий
                        // начинается с отступом.
                        run.text.push_str(&between);
                        run.width += gap;
                        runs.push(FrameRun {
                            span: piece.span,
                            text: body,
                            x,
                            width: piece.width,
                        });
                    }
                    None => runs.push(FrameRun {
                        span: piece.span,
                        text: body,
                        x,
                        width: piece.width,
                    }),
                }
                x += piece.width;
            }
            if rtl {
                // Строка справа налево начинается от правого края: прогоны идут
                // в порядке чтения, каждый — от своего правого края. Отступ первой
                // строки отсчитывается от правого края же.
                let right = match align {
                    TextAlign::Right | TextAlign::Justify => frame.x1 - shift,
                    TextAlign::Left => frame.x0 + shift + placed,
                    TextAlign::Center => frame.x0 + (avail + natural) / 2.0,
                };
                let mut cursor = right;
                for run in runs.iter_mut() {
                    cursor -= run.width;
                    run.x = cursor;
                }
            }
            FrameLaidLine {
                runs,
                baseline: frame.y1 - first_baseline - index as f32 * line_height,
                rtl,
            }
        })
        .collect()
}

/// Операторы рамки: матрица системы строки, при нужде клип по ячейке, текст и
/// подчёркивания.
fn frame_content(
    lines: &[FrameLaidLine],
    styled: &FrameStyled,
    matrix: [f32; 6],
    clip: Option<Rect>,
) -> Vec<Operation> {
    let mut ops = vec![
        Operation::new("q", vec![]),
        Operation::new("cm", matrix.iter().map(|value| real(*value)).collect()),
    ];
    if let Some(clip) = clip {
        ops.push(Operation::new(
            "re",
            vec![real(clip.x0), real(clip.y0), real(clip.width()), real(clip.height())],
        ));
        ops.push(Operation::new("W", vec![]));
        ops.push(Operation::new("n", vec![]));
    }
    ops.push(Operation::new("BT", vec![]));
    let mut pen: Option<(f32, f32)> = None;
    let mut current: Option<(String, f32, [u8; 3])> = None;
    // Tz, Tc и Tw текущего прогона: текстовое состояние меняется вместе с
    // шрифтом, иначе разрядка исходного показа уехала бы на соседний прогон.
    let mut spacing: Option<(f32, f32, f32)> = None;
    let mut rise = 0.0f32;
    let mut underlines: Vec<(f32, f32, f32, f32, Rgb)> = Vec::new();
    for line in lines {
        for run in &line.runs {
            let Some(face) = styled.face(run.span) else {
                continue;
            };
            let span = &styled.spans[run.span];
            let size = styled.size(run.span);
            let color = styled.color(run.span);
            let (dx, dy) = match pen {
                None => (run.x, line.baseline),
                Some((px, py)) => (run.x - px, line.baseline - py),
            };
            ops.push(Operation::new("Td", vec![real(dx), real(dy)]));
            pen = Some((run.x, line.baseline));
            let key = (
                face.resource.clone(),
                size,
                [
                    (color.r * 255.0).round() as u8,
                    (color.g * 255.0).round() as u8,
                    (color.b * 255.0).round() as u8,
                ],
            );
            if current.as_ref() != Some(&key) {
                ops.push(Operation::new(
                    "Tf",
                    vec![Object::Name(face.resource.as_bytes().to_vec()), real(size)],
                ));
                ops.push(Operation::new("rg", vec![real(color.r), real(color.g), real(color.b)]));
                current = Some(key);
            }
            let wanted = (face.horizontal, face.char_spacing, face.word_spacing);
            if spacing != Some(wanted) {
                ops.push(Operation::new("Tz", vec![real(wanted.0)]));
                ops.push(Operation::new("Tc", vec![real(wanted.1)]));
                ops.push(Operation::new("Tw", vec![real(wanted.2)]));
                spacing = Some(wanted);
            }
            if span.rise != 0.0 || rise != 0.0 {
                ops.push(Operation::new("Ts", vec![real(span.rise)]));
                rise = span.rise;
            }
            let shown = face.show(&run.text, size, line.rtl);
            // show_in ставит подъём диакритики и сам возвращает его к нулю.
            if let Some(last) = shown.iter().rev().find(|op| op.operator == "Ts") {
                rise = last
                    .operands
                    .first()
                    .and_then(|operand| operand.as_f32().ok())
                    .unwrap_or(0.0);
            }
            ops.extend(shown);
            if span.underline {
                let x = if line.rtl { run.x - run.width } else { run.x };
                underlines.push((
                    x,
                    line.baseline + span.rise - size * 0.12,
                    run.width,
                    (size * 0.05).max(0.3),
                    color,
                ));
            }
        }
    }
    ops.push(Operation::new("ET", vec![]));
    for (x, y, w, h, color) in underlines {
        ops.push(Operation::new("rg", vec![real(color.r), real(color.g), real(color.b)]));
        ops.push(Operation::new("re", vec![real(x), real(y), real(w), real(h)]));
        ops.push(Operation::new("f", vec![]));
    }
    ops.push(Operation::new("Q", vec![]));
    ops
}

/// Показ, который снимается, и всё, что для этого нужно знать.
fn target_of(built: &lines::FramePage, show: &text::Show) -> text::Target {
    text::Target {
        primary: false,
        span: show.span.clone(),
        operator: show.operator.clone(),
        operands: built
            .ops
            .get(show.op)
            .map(|op| op.operands.clone())
            .unwrap_or_default(),
        font: show.font.clone(),
        size: show.size,
        rise: show.rise,
        horizontal: show.horizontal,
        advance: show.advance,
        plan: text::Plan::Erase,
    }
}

/// Показ, сдвинутый по вертикали: подъёмом текста Ts там, где верх букв
/// смотрит вдоль сдвига, и парой cm в остальных случаях. Внутри BT нет q/Q,
/// поэтому сдвиг возвращается обратной матрицей сразу после показа.
fn moved_show(built: &lines::FramePage, show: &text::Show, shift: f32, upright: Direction) -> Vec<u8> {
    let down = upright.from_line_space(Rect::new(0.0, -1.0, 0.0, -1.0));
    let (dx, dy) = (down.x0 * shift, down.y0 * shift);
    let original = &built.raw[show.span.clone()];
    let (up_x, up_y) = (show.matrix[2], show.matrix[3]);
    let len2 = up_x * up_x + up_y * up_y;
    let parallel = len2 > 1e-9
        && (up_x * dy - up_y * dx).abs() <= 1e-3 * len2.sqrt() * (dx * dx + dy * dy).sqrt();
    if parallel {
        let rise = show.rise + (dx * up_x + dy * up_y) / len2;
        let mut out = text::number_bytes(rise);
        out.push(b' ');
        out.extend_from_slice(b"Ts ");
        out.extend_from_slice(original);
        out.push(b' ');
        out.extend(text::number_bytes(show.rise));
        out.extend_from_slice(b" Ts");
        out
    } else {
        let mut out = b"1 0 0 1 ".to_vec();
        out.extend(text::number_bytes(dx));
        out.push(b' ');
        out.extend(text::number_bytes(dy));
        out.extend_from_slice(b" cm ");
        out.extend_from_slice(original);
        out.extend_from_slice(b" 1 0 0 1 ");
        out.extend(text::number_bytes(-dx));
        out.push(b' ');
        out.extend(text::number_bytes(-dy));
        out.extend_from_slice(b" cm");
        out
    }
}

/// Матрица a после b: точку сначала переводит b, потом a.
fn multiply(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

/// Габарит точек пути в координатах страницы.
fn device_box(points: &[(f32, f32)], ctm: [f32; 6]) -> Option<Rect> {
    let mut out: Option<Rect> = None;
    for &(x, y) in points {
        let (px, py) = (ctm[0] * x + ctm[2] * y + ctm[4], ctm[1] * x + ctm[3] * y + ctm[5]);
        out = Some(match out {
            None => Rect::new(px, py, px, py),
            Some(rect) => Rect::new(rect.x0.min(px), rect.y0.min(py), rect.x1.max(px), rect.y1.max(py)),
        });
    }
    out
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::new(a.x0.min(b.x0), a.y0.min(b.y0), a.x1.max(b.x1), a.y1.max(b.y1))
}

/// Подчёркивания блоков ниже: тонкие линии в их полосе сдвигаются вместе с
/// текстом. Путь строится в старой системе, а рисуется уже под сдвигом —
/// поэтому достаточно обернуть оператор заливки или штриховки.
fn moved_underlines(
    built: &lines::FramePage,
    next: &HashSet<usize>,
    shift: f32,
    upright: Direction,
    out: &mut Vec<(Range<usize>, Vec<u8>)>,
) -> u32 {
    let mut region: Option<Rect> = None;
    for &index in next {
        if let Some(bbox) = built.shows[index].bbox {
            region = Some(region.map_or(bbox, |rect| union(rect, bbox)));
        }
    }
    let Some(region) = region else {
        return 0;
    };
    let down = upright.from_line_space(Rect::new(0.0, -1.0, 0.0, -1.0));
    let (dx, dy) = (down.x0 * shift, down.y0 * shift);
    let mut ctm = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut stack: Vec<[f32; 6]> = Vec::new();
    let mut path: Vec<(f32, f32)> = Vec::new();
    let mut moved = 0u32;
    for op in &built.ops {
        let numbers = |count: usize| -> Vec<f32> {
            op.operands.iter().filter_map(|operand| operand.number()).take(count).collect()
        };
        match op.operator.as_str() {
            "q" => stack.push(ctm),
            "Q" => {
                if let Some(saved) = stack.pop() {
                    ctm = saved;
                }
            }
            "cm" => {
                let values = numbers(6);
                if let [a, b, c, d, e, f] = values[..] {
                    ctm = multiply([a, b, c, d, e, f], ctm);
                }
            }
            "m" | "l" => {
                let values = numbers(2);
                if values.len() == 2 {
                    path.push((values[0], values[1]));
                }
            }
            "c" => {
                let values = numbers(6);
                if values.len() == 6 {
                    path.extend([(values[0], values[1]), (values[2], values[3]), (values[4], values[5])]);
                }
            }
            "v" | "y" => {
                let values = numbers(4);
                if values.len() == 4 {
                    path.extend([(values[0], values[1]), (values[2], values[3])]);
                }
            }
            "re" => {
                let values = numbers(4);
                if values.len() == 4 {
                    path.extend([
                        (values[0], values[1]),
                        (values[0] + values[2], values[1]),
                        (values[0] + values[2], values[1] + values[3]),
                        (values[0], values[1] + values[3]),
                    ]);
                }
            }
            "S" | "s" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" => {
                if let Some(bbox) = device_box(&path, ctm) {
                    // Тонкая линия поперёк строки: у прямой страницы — низкая,
                    // у повёрнутой — узкая.
                    let thin = match upright {
                        Direction::Right | Direction::Left => bbox.height() <= 3.0,
                        _ => bbox.width() <= 3.0,
                    };
                    let inside = bbox.x0 >= region.x0 - 1.0
                        && bbox.x1 <= region.x1 + 1.0
                        && bbox.y0 >= region.y0 - 1.0
                        && bbox.y1 <= region.y1 + 1.0;
                    if thin && inside {
                        let mut bytes = b"q 1 0 0 1 ".to_vec();
                        bytes.extend(text::number_bytes(dx));
                        bytes.push(b' ');
                        bytes.extend(text::number_bytes(dy));
                        bytes.extend_from_slice(b" cm ");
                        bytes.extend_from_slice(&built.raw[op.span.clone()]);
                        bytes.extend_from_slice(b" Q");
                        out.push((op.span.clone(), bytes));
                        moved += 1;
                    }
                }
                path.clear();
            }
            "n" => path.clear(),
            _ => {}
        }
    }
    moved
}

/// Новый поток страницы: показы рамки сняты, показы блоков ниже сдвинуты.
/// Возвращает поток и счётчики снятых и сдвинутых показов.
fn rewrite_stream(
    built: &lines::FramePage,
    target: Option<&lines::FrameTarget>,
    shift: f32,
    upright: Direction,
) -> AppResult<(Vec<u8>, u32, u32)> {
    let mut replacements: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    let mut removed = 0u32;
    let mut shifted = 0u32;
    if let Some(target) = target {
        let own: HashSet<usize> = target.shows.iter().copied().collect();
        let next: HashSet<usize> = target.next_shows.iter().copied().collect();
        // «Ложный полужирный» и слой распознавания ходят вместе со своей
        // строкой: копия снимается, копия блока ниже сдвигается.
        let host = |show: usize| match built.kinds[show] {
            lines::Kind::CopyOf(host) | lines::Kind::ShadowOf(host) => Some(host),
            lines::Kind::Own => None,
        };
        for (index, show) in built.shows.iter().enumerate() {
            let relative = host(index);
            if own.contains(&index) || relative.is_some_and(|host| own.contains(&host)) {
                replacements.push((show.span.clone(), text::erase(&target_of(built, show))));
                removed += 1;
            } else if shift.abs() > FRAME_EPSILON
                && (next.contains(&index) || relative.is_some_and(|host| next.contains(&host)))
            {
                replacements.push((show.span.clone(), moved_show(built, show, shift, upright)));
                shifted += 1;
            }
        }
        if shift.abs() > FRAME_EPSILON && !next.is_empty() {
            shifted += moved_underlines(built, &next, shift, upright, &mut replacements);
        }
    }
    // С конца потока к началу: замена не сдвигает тех, что раньше.
    replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut updated = built.raw.clone();
    for (span, bytes) in replacements {
        updated.splice(span, bytes).for_each(drop);
    }
    // Своя запись обязана разбираться тем же разбором, что и чужая.
    tokens::parse_ops(&updated)?;
    Ok((updated, removed, shifted))
}

/// Первая базовая линия по умолчанию: содержимое шрифта стоит посередине
/// полосы строки.
fn default_first_baseline(styled: &FrameStyled, line_height: f32) -> f32 {
    let Some(face) = styled.face(0) else {
        return line_height * 0.8;
    };
    let size = styled.size(0);
    let (ascent, descent) = (face.ascent(size), face.descent(size));
    ((line_height - (ascent - descent)) / 2.0 + ascent).max(0.1)
}

/// Записывает правку рамки в документ: снимает старый текст, верстает новый
/// в новую рамку и сдвигает блоки ниже на разницу высот.
pub fn commit_text_frame(doc: &mut Document, page_id: ObjectId, edit: &TextFrameEdit) -> AppResult<FrameCommitted> {
    commit_text_frame_with(doc, page_id, edit, &[])
}

/// Та же запись, но с областями нейросети: рамки страницы собираются так же,
/// как их показал интерфейс, — иначе правка не нашла бы свою рамку.
pub fn commit_text_frame_with(
    doc: &mut Document,
    page_id: ObjectId,
    edit: &TextFrameEdit,
    ai: &[crate::ops::layout_ai::AiRegion],
) -> AppResult<FrameCommitted> {
    editor::check_view_rect(edit.bbox, "Рамка текста")?;
    let built = lines::frame_page_with(doc, page_id, edit.page, ai)?;
    let target = if edit.frame.is_empty() {
        None
    } else {
        Some(
            built
                .frames
                .iter()
                .find(|frame| frame.info.id == edit.frame)
                .ok_or_else(|| {
                    AppError::msg("Рамка не найдена: страница изменилась — обновите её и повторите правку")
                })?,
        )
    };
    let upright = Direction::upright(pdfdoc::page_rotation(doc, page_id));
    let direction = target.map_or(upright, |frame| frame.direction);
    let base_size = edit
        .font_size
        .filter(|size| size.is_finite() && *size > 0.0)
        .unwrap_or(11.0);
    let line_height = edit
        .line_height
        .filter(|height| height.is_finite() && *height > 0.0)
        .unwrap_or(base_size * 1.2);

    let pdf_rect = editor::transform_rect(built.space.to_pdf, built.space.from_view(edit.bbox));
    let mut frame = direction.to_line_space(pdf_rect);
    let clip = target
        .and_then(|frame| frame.clip)
        .map(|rect| direction.to_line_space(rect));
    if let Some(cell) = clip {
        // Ячейка таблицы: текст не выходит за её границы.
        frame.x0 = frame.x0.max(cell.x0);
        frame.x1 = frame.x1.min(cell.x1);
        if frame.width() <= 0.0 {
            return Err(AppError::msg("Рамка вышла за границы ячейки таблицы"));
        }
    }

    // Блок с непрочитанным шрифтом пишем системным шрифтом: написанное его
    // шрифтом снова оказалось бы нечитаемым.
    let font_unreadable = target.is_some_and(|frame| !frame.info.editable);
    let Faces {
        faces,
        face_of,
        spans,
        missing,
    } = faces_of(doc, page_id, &edit.spans, font_unreadable)?;
    let styled = FrameStyled {
        spans: &spans,
        faces: &faces,
        face_of,
        base_size,
        base_color: edit.color.as_deref().map(Rgb::parse).unwrap_or_default(),
    };
    // Счёт по фрагментам текста, а не по шрифтам: человеку важно, сколько
    // текста ушло в чужой шрифт, а не сколько файлов шрифтов в документе.
    let kept_spans = spans
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            styled
                .face(*index)
                .is_some_and(|face| face.original.is_some())
        })
        .count() as u32;
    let replaced_spans = spans
        .iter()
        .enumerate()
        .filter(|(index, _)| styled.face(*index).is_some_and(|face| face.font.is_some()))
        .count() as u32;
    let first_baseline = edit
        .first_baseline
        .filter(|offset| offset.is_finite() && *offset > 0.0)
        .or_else(|| target.map(|frame| frame.info.first_baseline))
        .unwrap_or_else(|| default_first_baseline(&styled, line_height));
    // Отступ первой строки («красная строка») — свойство абзаца: он держится
    // и после правки, иначе первая строка встала бы вровень с остальными.
    let indent = target.map_or(0.0, |frame| frame.info.indent.max(0.0));
    // Строки рамки в том виде, в каком их набрал документ: их ширина нужна
    // набору, чтобы он не переносил строку заново.
    let original = target.map(|frame| OriginalLines {
        text: frame.info.text.as_str(),
        widths: frame.info.line_widths.as_slice(),
        taken: 0,
    });
    let laid = lay_out(
        &styled,
        frame,
        line_height,
        first_baseline,
        edit.alignment,
        indent,
        original,
    );
    // Высота текста — по базовым линиям.
    //
    // Высота рамки у готового абзаца — по чернилам, а последняя строка
    // заканчивается выше спуска шрифта. Сравнивать высоту текста с высотой
    // рамки напрямую — значит видеть переполнение там, где его нет: рамка
    // всегда на спуск шрифта короче текста.
    let text_height = if laid.is_empty() {
        0.0
    } else {
        first_baseline + (laid.len() - 1) as f32 * line_height
    };
    let overflow = text_height > frame.height() + FRAME_EPSILON;

    // Блоки ниже сдвигаются на разницу высот; вниз — не дальше нижнего поля.
    let mut shift = 0.0;
    if edit.shift_following {
        if let Some(target) = target {
            if !target.next_shows.is_empty() {
                shift = frame.height().max(text_height) - target.rect.height();
                if shift > 0.0 {
                    let page = pdfdoc::visible_box(doc, page_id);
                    let lowest = built
                        .frames
                        .iter()
                        .map(|frame| frame.rect.y0)
                        .fold(f32::MAX, f32::min);
                    let margin = (lowest - page.y0).clamp(0.0, 18.0);
                    shift = shift.min((target.next_bottom - (page.y0 + margin)).max(0.0));
                }
            }
        }
    }

    let (updated, removed, shifted) = rewrite_stream(&built, target, shift, upright)?;
    content::replace_page_content(doc, page_id, updated)?;
    if !laid.is_empty() {
        let matrix = line_to_page(direction);
        let ops = frame_content(
            &laid,
            &styled,
            [matrix[0], matrix[1], matrix[2], matrix[3], 0.0, 0.0],
            clip,
        );
        let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
        pdfdoc::overlay(doc, page_id, bytes)?;
    }
    Ok(FrameCommitted {
        lines: laid.len() as u32,
        removed,
        shifted,
        shift,
        overflow,
        kept_spans,
        replaced_spans,
        missing_glyphs: missing.iter().map(|ch| ch.to_string()).collect(),
        font_unreadable,
    })
}

/// Записывает правку рамки в новый файл.
pub fn commit(source: &SourceRef, edit: &TextFrameEdit, output: &Path) -> AppResult<TextFrameReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = editor::page_id(&doc, edit.page)?;
    // Те же области, что и при показе рамок: без них номера рамок разошлись бы.
    let ai = crate::ops::layout_ai::regions_of_page(&source.as_path(), source.password(), edit.page)
        .unwrap_or_default();
    let done = commit_text_frame_with(&mut doc, page_id, edit, &ai)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    if done.overflow {
        outcome = outcome.note("Текст не уместился в рамку по высоте — рамка меньше текста");
    }
    if done.shift.abs() > FRAME_EPSILON && done.shifted == 0 {
        outcome = outcome.note("Блоки ниже не сдвинуты: до нижнего поля им не хватает места");
    }
    if done.font_unreadable {
        outcome = outcome.note(
            "Шрифт блока прочесть нельзя — текст набран похожим системным шрифтом с подгонкой ширины",
        );
    } else if done.replaced_spans > 0 {
        let letters = done.missing_glyphs.join(" ");
        outcome = outcome.note(if letters.is_empty() {
            format!(
                "В исходном шрифте страницы не хватило букв — часть текста набрана похожим системным шрифтом с подгонкой ширины: {}",
                done.replaced_spans
            )
        } else {
            format!(
                "В исходном шрифте страницы не хватило букв ({letters}) — часть текста набрана похожим системным шрифтом с подгонкой ширины"
            )
        });
    }
    Ok(TextFrameReport {
        outcome,
        lines: done.lines,
        removed: done.removed,
        shifted: done.shifted,
        shift: done.shift,
        overflow: done.overflow,
        kept_spans: done.kept_spans,
        replaced_spans: done.replaced_spans,
        missing_glyphs: done.missing_glyphs,
        font_unreadable: done.font_unreadable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Моноширинные метрики: каждый знак, включая пробел, — полкегля.
    /// Все ожидаемые ширины считаются в уме.
    struct Mono;

    impl GlyphMetrics for Mono {
        fn advance_em(&self, text: &str) -> f32 {
            text.chars().count() as f32 * 0.5
        }
    }

    const SIZE: f32 = 10.0;

    /// Однострочная рамка шириной `width` на странице A4, слева на 72 пт.
    fn frame(width: f32, lines: u32, align: Align) -> Frame {
        let top = 700.0;
        let leading = 12.0;
        let height = (lines.max(1) - 1) as f32 * leading + SIZE;
        Frame {
            rect: Rect::new(72.0, top - height, 72.0 + width, top),
            first_baseline: top - SIZE * 0.8,
            font_size: SIZE,
            leading,
            line_count: lines,
            align,
            column: None,
        }
    }

    /// Строка из `n` знаков без пробелов — одно слово, ширина `n · 5` пт.
    fn word(n: usize) -> String {
        "ж".repeat(n)
    }

    fn a4() -> Rect {
        Rect::new(0.0, 0.0, 595.0, 842.0)
    }

    fn plan_alone(text: &str, frame: &Frame, limits: &FitLimits) -> FitPlan {
        plan(text, frame, &Mono, limits, FreeSpace::NONE)
    }

    // --- Ширина строки ---

    #[test]
    fn tracking_is_scaled_together_with_the_glyphs() {
        // Две буквы по 5 пт, трекинг −1 пт, масштаб 50 %.
        // По спецификации: (10 − 1) · 0,5 = 4,5.
        // Наивный подсчёт «масштаб только глифам»: 10 · 0,5 − 1 = 4,0.
        let width = width_with(&Mono, "аб", SIZE, -1.0, 0.5);
        assert!((width - 4.5).abs() < 1e-5, "ширина {width}, ожидалось 4,5");
    }

    #[test]
    fn tracking_does_not_follow_the_last_glyph() {
        // Трекинг после последнего знака сдвигает позицию, но ничего не
        // рисует: у строки из трёх знаков интервалов два.
        let plain = width_with(&Mono, "абв", SIZE, 0.0, 1.0);
        let tracked = width_with(&Mono, "абв", SIZE, 2.0, 1.0);
        assert!((tracked - plain - 4.0).abs() < 1e-5);
    }

    #[test]
    fn spaces_are_tracked_like_letters() {
        // `Tw` на двухбайтовых кодах не работает, и пробел сжимается тем же
        // `Tc`, что и буквы. «а б» — три знака, два интервала.
        let width = width_with(&Mono, "а б", SIZE, -1.0, 1.0);
        assert!((width - (15.0 - 2.0)).abs() < 1e-5);
    }

    #[test]
    fn an_empty_line_has_no_width() {
        assert_eq!(width_with(&Mono, "", SIZE, -3.0, 0.5), 0.0);
    }

    /// Ширина строки — сумма кусков, и считать её надо быстро.
    ///
    /// Перенос спрашивает ширину каждой строки-кандидата, а кандидатов
    /// столько же, сколько кусков: прямой счёт по кускам даёт квадрат.
    /// Проверяем, что префиксные суммы дают ровно ту же ширину, что и прямой
    /// счёт, — на всех диапазонах кусков.
    #[test]
    fn ширина_строки_совпадает_с_прямым_счётом() {
        let measured = Measured::new("раз два три четыре пять шесть семь", &Mono);
        let setting = Setting {
            size: SIZE,
            tracking: -0.5,
            horizontal: 0.9,
        };
        for start in 0..measured.pieces.len() {
            for end in start + 1..=measured.pieces.len() {
                let (advance, glyphs) = measured.pieces[start..end]
                    .iter()
                    .enumerate()
                    .fold((0.0f32, 0usize), |(a, g), (index, piece)| {
                        let last = index + 1 == end - start;
                        let gap_a = if last { 0.0 } else { piece.gap_advance };
                        let gap_g = if last { 0 } else { piece.gap_glyphs };
                        (a + piece.advance + gap_a, g + piece.glyphs + gap_g)
                    });
                let expected = line_width(
                    advance,
                    glyphs,
                    setting.size,
                    setting.tracking,
                    setting.horizontal,
                );
                let actual = measured.width((start, end), setting);
                assert!(
                    (expected - actual).abs() < 1e-4,
                    "диапазон {start}..{end}: {actual} ≠ {expected}"
                );
            }
        }
    }

    /// Подгонка длинного абзаца не должна расти квадратом.
    ///
    /// Каскад сжатия перебирает тридцать вариантов, и каждый перенос спрашивает
    /// ширину всех строк-кандидатов. Ширина строки, посчитанная по кускам,
    /// делает это квадратом: абзац в полторы тысячи слов считался десятки
    /// секунд, а на книге это минуты молчания.
    #[test]
    fn длинный_абзац_набирается_быстро() {
        let text = vec!["слово"; 1500].join(" ");
        let started = std::time::Instant::now();
        let plan = plan_alone(&text, &frame(150.0, 5, Align::Left), &FitLimits::default());
        let elapsed = started.elapsed();
        eprintln!("подгонка абзаца из 1500 слов: {} мс", elapsed.as_millis());
        assert!(!plan.lines.is_empty(), "абзац не набран");
        assert!(
            elapsed.as_millis() < 120,
            "подгонка заняла {} мс — ширина снова считается по кускам",
            elapsed.as_millis()
        );
    }

    /// Ширина строки не должна считаться сложением кусков.
    ///
    /// Проверяется не время, а сравнение с прямым счётом на тех же данных и в
    /// том же процессе: что бы ни было с машиной, отношение одно и то же.
    /// Перенос обязан совпасть с прямым счётом до последнего куска — иначе
    /// сжатый текст встал бы иначе, чем проверяли.
    #[test]
    fn ширина_строки_считается_не_по_кускам() {
        let measured = Measured::new(&vec!["слово"; 12000].join(" "), &Mono);
        let setting = Setting {
            size: SIZE,
            tracking: 0.0,
            horizontal: 1.0,
        };
        // Широкая рамка: в строке много кусков, и прямой счёт по ним дороже
        // всего.
        let width = 600.0;

        let started = std::time::Instant::now();
        let fast = measured.wrap(setting, width);
        let fast_time = started.elapsed();

        let started = std::time::Instant::now();
        let slow = naive_wrap(&measured, setting, width);
        let slow_time = started.elapsed();

        assert_eq!(fast, slow, "перенос обязан совпасть с прямым счётом");
        eprintln!(
            "перенос: {} мкс против {} мкс прямым счётом",
            fast_time.as_micros(),
            slow_time.as_micros()
        );
        // Отношение, а не время: на загруженной машине быстрый путь
        // удлиняется сильнее прямого (он короткий, и накладные расходы
        // съедают его целиком). Втрое требовало запас в полтора раза, и тест
        // падал на загруженной машине без всякой ошибки в алгоритме. Вдвое
        // хватает: при возврате к прямому счёту отношение было бы единицей.
        assert!(
            fast_time * 2 < slow_time,
            "прямой счёт не медленнее вдвое: {} мкс против {} мкс",
            fast_time.as_micros(),
            slow_time.as_micros()
        );
    }

    /// Перенос прямым счётом по кускам — как было до префиксных сумм.
    fn naive_wrap(measured: &Measured, setting: Setting, width: f32) -> Vec<(usize, usize)> {
        let naive = |range: (usize, usize)| -> f32 {
            let (start, end) = range;
            let mut advance = 0.0f32;
            let mut glyphs = 0usize;
            for (index, piece) in measured.pieces[start..end].iter().enumerate() {
                advance += piece.advance;
                glyphs += piece.glyphs;
                if start + index + 1 < end {
                    advance += piece.gap_advance;
                    glyphs += piece.gap_glyphs;
                }
            }
            line_width(
                advance,
                glyphs,
                setting.size,
                setting.tracking,
                setting.horizontal,
            )
        };
        textfont::first_fit(measured.pieces.len(), |line| {
            naive((line.start, line.end)) <= width + EPSILON
        })
        .into_iter()
        .map(|line| (line.start, line.end))
        .collect()
    }

    #[test]
    fn a_wrapped_line_is_as_wide_as_the_same_text_measured_whole() {
        // Перенос собирает ширину из слов; отрисовка меряет строку целиком.
        // Если они разойдутся, строка, признанная влезающей, вылезет.
        let text = "первое второе третье";
        let measured = Measured::new(text, &Mono);
        let setting = Setting {
            size: 11.0,
            tracking: -0.4,
            horizontal: 0.9,
        };
        let assembled = measured.width((0, 3), setting);
        let whole = width_with(&Mono, text, 11.0, -0.4, 0.9);
        assert!((assembled - whole).abs() < 1e-4, "{assembled} ≠ {whole}");
    }

    #[test]
    fn chinese_wraps_between_characters_without_inventing_spaces() {
        // Девять знаков по 5 пт в строку шириной 20: по четыре в строке.
        // Прежний перенос по пробелам видел здесь одно слово в 45 пт.
        let plan = plan_alone("人工智能翻译的结果", &frame(20.0, 3, Align::Left), &FitLimits::default());
        let lines: Vec<&str> = plan.lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(lines, vec!["人工智能", "翻译的结", "果"]);
        assert_eq!(plan.stage, FitStage::Natural);
    }

    #[test]
    fn a_closing_mark_never_starts_a_chinese_line() {
        // «。» в начале строки — ошибка набора, и он уходит в предыдущую, даже
        // если та становится шире: перенос отдаёт его вместе со знаком перед ним.
        let plan = plan_alone("人工智能。表格", &frame(20.0, 3, Align::Left), &FitLimits::default());
        assert!(plan.lines.iter().all(|line| !line.text.starts_with('。')), "{:?}", plan.lines);
    }

    #[test]
    fn arabic_gives_its_compression_to_scaling_not_to_tracking() {
        // 21 знак в рамке на 20: латиницу поджал бы один трекинг, а арабскому
        // трекинг рвёт соединения букв.
        let text = "كتابكتابكتابكتابكتابك";
        let plan = plan_alone(text, &frame(100.0, 1, Align::Right), &FitLimits::default());
        assert_eq!(plan.tracking, 0.0);
        assert_eq!(plan.stage, FitStage::Horizontal);
        assert!(plan.lines[0].width <= 100.0 + EPSILON);
    }

    // --- Каскад ---

    #[test]
    fn a_fitting_text_is_left_alone() {
        let plan = plan_alone(&word(10), &frame(100.0, 1, Align::Left), &FitLimits::default());
        assert_eq!(plan.stage, FitStage::Natural);
        assert_eq!(plan.font_size, SIZE);
        assert_eq!(plan.horizontal, 1.0);
        assert_eq!(plan.tracking, 0.0);
        assert_eq!(plan.expanded_by, 0.0);
    }

    #[test]
    fn a_small_excess_is_taken_by_tracking_alone() {
        // 21 знак — 105 пт в рамке 100: не хватает пяти процентов, и трекинг
        // с пределом 0,92 справляется сам.
        let plan = plan_alone(&word(21), &frame(100.0, 1, Align::Left), &FitLimits::default());
        assert_eq!(plan.stage, FitStage::Tracking);
        assert_eq!(plan.horizontal, 1.0, "масштаб тронут раньше времени");
        assert_eq!(plan.font_size, SIZE, "кегль тронут раньше времени");
        assert!(plan.tracking < 0.0);
        assert!(plan.lines[0].width <= 100.0 + EPSILON);
    }

    #[test]
    fn a_larger_excess_spills_into_horizontal_scaling() {
        // 115 пт в 100: трекинг отдаёт свои 8 % и упирается в предел,
        // остальное берёт масштаб. Кегль не тронут.
        let limits = FitLimits::default();
        let plan = plan_alone(&word(23), &frame(100.0, 1, Align::Left), &limits);
        assert_eq!(plan.stage, FitStage::Horizontal);
        assert_eq!(plan.font_size, SIZE);
        assert!(plan.horizontal < 1.0 && plan.horizontal >= limits.min_horizontal);
    }

    #[test]
    fn only_a_large_excess_reaches_the_font_size() {
        // 135 пт в 100: трекинг и масштаб исчерпаны (0,92 · 0,85 ≈ 0,78),
        // дальше — кегль.
        let limits = FitLimits::default();
        let plan = plan_alone(&word(27), &frame(100.0, 1, Align::Left), &limits);
        assert_eq!(plan.stage, FitStage::FontSize);
        assert!((plan.horizontal - limits.min_horizontal).abs() < 1e-4);
        assert!(plan.font_size < SIZE);
        assert!(plan.font_scale >= limits.min_font_scale - 1e-4);
    }

    #[test]
    fn no_stage_goes_past_its_limit() {
        // Вдвое длиннее рамки — не влезет никак. Пределы при этом обязаны
        // устоять: провал честнее нечитаемого шрифта.
        let limits = FitLimits::default();
        let plan = plan_alone(&word(40), &frame(100.0, 1, Align::Left), &limits);
        assert_eq!(plan.stage, FitStage::Failed);
        assert!(!plan.fits());
        assert!(plan.horizontal >= limits.min_horizontal - 1e-4);
        assert!(plan.font_scale >= limits.min_font_scale - 1e-4);
        // Трекинг в долях: насколько он сузил среднюю ширину знака.
        let average = 0.5 * plan.font_size;
        let narrowing = 1.0 + plan.tracking / average;
        assert!(narrowing >= limits.min_tracking - 1e-4, "трекинг {narrowing}");
    }

    #[test]
    fn the_stages_multiply() {
        // Предельное сжатие — произведение трёх пределов, а не наименьший из
        // них. Длина подобрана так, чтобы понадобились все три ступени почти
        // до упора.
        let limits = FitLimits::default();
        let floor = limits.floor();
        assert!((floor - 0.92 * 0.85 * 0.88).abs() < 1e-6);

        let plan = plan_alone(&word(28), &frame(100.0, 1, Align::Left), &limits);
        let achieved = plan.lines[0].width / width_with(&Mono, &word(28), SIZE, 0.0, 1.0);
        assert!(plan.fits());
        assert!(
            achieved < limits.min_tracking.min(limits.min_horizontal).min(limits.min_font_scale),
            "сжатие {achieved} не глубже одной ступени — ступени не перемножились"
        );
    }

    #[test]
    fn compression_is_the_least_sufficient() {
        // Непрерывность: строка обязана встать в рамку почти вплотную. Если
        // между ней и краем остаётся заметный зазор, ступени отдали больше,
        // чем требовалось.
        for n in [21, 23, 25, 27] {
            let plan = plan_alone(&word(n), &frame(100.0, 1, Align::Left), &FitLimits::default());
            let width = plan.lines[0].width;
            assert!(width <= 100.0 + EPSILON, "{n}: вылезло, {width}");
            assert!(width > 99.0, "{n}: сжато с запасом, {width}");
        }
    }

    #[test]
    fn a_paragraph_keeps_its_line_count() {
        // Три строки оригинала — не больше трёх строк перевода: новых строк
        // по договорённости не добавляем. Без сжатия восемнадцать слов
        // легли бы в четыре строки по пять; сжатием — в три по шесть.
        let text = vec!["слово"; 18].join(" ");
        let plan = plan_alone(&text, &frame(150.0, 3, Align::Left), &FitLimits::default());
        assert!(plan.fits());
        assert!(plan.lines.len() <= 3, "строк {}", plan.lines.len());
        for line in &plan.lines {
            assert!(line.width <= 150.0 + EPSILON);
        }
    }

    #[test]
    fn nothing_is_lost_even_when_it_does_not_fit() {
        let text = vec!["слово"; 60].join(" ");
        let plan = plan_alone(&text, &frame(150.0, 2, Align::Left), &FitLimits::default());
        assert_eq!(plan.stage, FitStage::Failed);
        let rebuilt = plan
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(rebuilt, text, "при провале текст потерялся");
    }

    #[test]
    fn baselines_follow_the_original_leading() {
        let text = vec!["слово"; 8].join(" ");
        let frame = frame(100.0, 3, Align::Left);
        let plan = plan_alone(&text, &frame, &FitLimits::default());
        for (index, line) in plan.lines.iter().enumerate() {
            let expected = frame.first_baseline - index as f32 * frame.leading;
            assert!((line.baseline - expected).abs() < 1e-4);
        }
    }

    #[test]
    fn the_leading_stage_is_off_by_agreement() {
        let text = vec!["слово"; 30].join(" ");
        let frame = frame(150.0, 3, Align::Left);
        let plan = plan_alone(&text, &frame, &FitLimits::default());
        assert_eq!(plan.leading, frame.leading, "интерлиньяж тронут без спроса");
    }

    #[test]
    fn the_leading_stage_fits_an_extra_line_into_the_same_height() {
        // Две строки при 24 пт между базовыми линиями. Поджав интерлиньяж
        // до 12, в тот же размах встаёт третья — и последняя строка стоит
        // ровно там, где стояла последняя строка оригинала.
        let mut frame = frame(100.0, 2, Align::Left);
        frame.leading = 24.0;
        frame.rect = Rect::new(frame.rect.x0, 666.0, frame.rect.x1, 700.0);
        let limits = FitLimits {
            extra_lines: 1,
            ..FitLimits::default()
        };
        // Девять слов: по три в строке, то есть ровно три строки.
        let text = vec!["слово"; 9].join(" ");
        let plan = plan_alone(&text, &frame, &limits);

        assert_eq!(plan.stage, FitStage::Leading);
        assert_eq!(plan.lines.len(), 3);
        assert!((plan.leading - 12.0).abs() < 1e-4, "интерлиньяж {}", plan.leading);
        let original_last = frame.first_baseline - frame.leading;
        let last = plan.lines.last().unwrap().baseline;
        assert!(last >= original_last - 1e-3, "абзац вырос: {last} < {original_last}");
    }

    #[test]
    fn a_single_line_gains_no_lines_from_leading() {
        let limits = FitLimits {
            extra_lines: 3,
            ..FitLimits::default()
        };
        let text = vec!["слово"; 9].join(" ");
        let plan = plan_alone(&text, &frame(100.0, 1, Align::Left), &limits);
        assert_ne!(plan.stage, FitStage::Leading);
        assert!(plan.lines.len() == 1 || !plan.fits());
    }

    #[test]
    fn an_unbreakable_word_is_never_split() {
        let plan = plan_alone(&word(60), &frame(100.0, 3, Align::Left), &FitLimits::default());
        assert_eq!(plan.lines.len(), 1);
        assert_eq!(plan.lines[0].text, word(60));
    }

    // --- Поля ---

    #[test]
    fn a_left_aligned_paragraph_grows_to_the_right() {
        let frame = frame(100.0, 1, Align::Left);
        let room = FreeSpace {
            left: 50.0,
            right: 50.0,
        };
        let plan = plan(&word(32), &frame, &Mono, &FitLimits::default(), room);
        assert_eq!(plan.stage, FitStage::Overflow);
        assert_eq!(plan.rect.x0, frame.rect.x0, "левый край уехал");
        assert!(plan.rect.x1 > frame.rect.x1);
    }

    #[test]
    fn a_right_aligned_paragraph_grows_to_the_left() {
        let frame = frame(100.0, 1, Align::Right);
        let room = FreeSpace {
            left: 50.0,
            right: 50.0,
        };
        let plan = plan(&word(32), &frame, &Mono, &FitLimits::default(), room);
        assert_eq!(plan.stage, FitStage::Overflow);
        assert_eq!(plan.rect.x1, frame.rect.x1, "правый край уехал");
        assert!(plan.rect.x0 < frame.rect.x0);
        let line = &plan.lines[0];
        assert!((line.x + line.width - frame.rect.x1).abs() < 1e-3);
    }

    #[test]
    fn a_centred_paragraph_grows_symmetrically() {
        let frame = frame(100.0, 1, Align::Center);
        let room = FreeSpace {
            left: 8.0,
            right: 80.0,
        };
        let plan = plan(&word(31), &frame, &Mono, &FitLimits::default(), room);
        assert_eq!(plan.stage, FitStage::Overflow);
        let grew_left = frame.rect.x0 - plan.rect.x0;
        let grew_right = plan.rect.x1 - frame.rect.x1;
        assert!((grew_left - grew_right).abs() < 1e-3, "{grew_left} ≠ {grew_right}");
        assert!(grew_left <= 8.0 + 1e-3, "ушли дальше, чем позволяет узкая сторона");
    }

    #[test]
    fn the_margin_is_used_as_little_as_possible() {
        // Поле — последняя уступка: взять надо ровно столько, сколько не
        // хватило при исчерпанном сжатии, а не всё, что дали.
        let frame = frame(100.0, 1, Align::Left);
        let room = FreeSpace {
            left: 0.0,
            right: 200.0,
        };
        // Тридцать знаков при предельном сжатии — 103,5 пт: не хватает трёх
        // с половиной, и больше брать нельзя.
        let plan = plan(&word(30), &frame, &Mono, &FitLimits::default(), room);
        assert_eq!(plan.stage, FitStage::Overflow);
        assert!(plan.expanded_by < 5.0, "взято {} пт", plan.expanded_by);
        assert!(plan.lines[0].width <= plan.rect.width() + EPSILON);
    }

    #[test]
    fn the_margin_is_capped_by_the_ratio() {
        let frame = frame(100.0, 1, Align::Left);
        let room = FreeSpace {
            left: 0.0,
            right: 500.0,
        };
        let limits = FitLimits {
            max_overflow_ratio: 0.1,
            ..FitLimits::default()
        };
        let plan = plan(&word(60), &frame, &Mono, &limits, room);
        assert_eq!(plan.stage, FitStage::Failed);
        assert!(plan.expanded_by <= 10.0 + 1e-3);
    }

    #[test]
    fn overflow_can_be_forbidden() {
        let limits = FitLimits {
            allow_overflow: false,
            ..FitLimits::default()
        };
        let room = FreeSpace {
            left: 100.0,
            right: 100.0,
        };
        let plan = plan(&word(32), &frame(100.0, 1, Align::Left), &Mono, &limits, room);
        assert_eq!(plan.stage, FitStage::Failed);
        assert_eq!(plan.expanded_by, 0.0);
    }

    // --- Препятствия ---

    #[test]
    fn the_neighbouring_column_stops_the_expansion() {
        // Абзац в левой колонке кончается на 250, правая колонка начинается
        // на 300. С зазором 6 пт свободно 44.
        let rect = Rect::new(72.0, 600.0, 250.0, 650.0);
        let column = Rect::new(300.0, 400.0, 523.0, 700.0);
        let page = PageObstacles::new(1, a4(), vec![rect, column]);
        let room = free_space(rect, 12.0, &page, &FitLimits::default());
        assert!((room.right - 44.0).abs() < 1e-3, "справа {}", room.right);
    }

    #[test]
    fn without_neighbours_the_page_margin_is_the_limit() {
        let rect = Rect::new(72.0, 600.0, 250.0, 650.0);
        let page = PageObstacles::new(1, a4(), vec![rect]);
        let limits = FitLimits::default();
        let room = free_space(rect, 12.0, &page, &limits);
        assert!((room.right - (595.0 - limits.page_margin - 250.0)).abs() < 1e-3);
        assert!((room.left - (72.0 - limits.page_margin)).abs() < 1e-3);
    }

    #[test]
    fn an_obstacle_above_the_band_does_not_count() {
        // Картинка выше абзаца не мешает расширяться вбок.
        let rect = Rect::new(72.0, 600.0, 250.0, 650.0);
        let picture = Rect::new(260.0, 700.0, 500.0, 800.0);
        let page = PageObstacles::new(1, a4(), vec![picture]);
        let room = free_space(rect, 12.0, &page, &FitLimits::default());
        assert!(room.right > 300.0);
    }

    #[test]
    fn a_descender_of_the_neighbour_is_inside_the_band() {
        // Сосед чуть ниже абзаца, но в пределах полинтерлиньяжа: его
        // выносные элементы делят с нами строку.
        let rect = Rect::new(72.0, 600.0, 250.0, 650.0);
        let neighbour = Rect::new(280.0, 590.0, 400.0, 596.0);
        let page = PageObstacles::new(1, a4(), vec![neighbour]);
        let room = free_space(rect, 12.0, &page, &FitLimits::default());
        assert!((room.right - 24.0).abs() < 1e-3, "справа {}", room.right);
    }

    #[test]
    fn a_background_is_not_a_neighbour() {
        // Картинка скана во весь лист охватывает абзац целиком. Считать её
        // соседом — значит запретить расширение на каждой распознанной
        // странице.
        let rect = Rect::new(72.0, 600.0, 250.0, 650.0);
        let scan = Rect::new(0.0, 0.0, 595.0, 842.0);
        let page = PageObstacles::new(1, a4(), vec![scan]);
        let room = free_space(rect, 12.0, &page, &FitLimits::default());
        assert!(room.right > 300.0);
    }

    #[test]
    fn an_obstacle_on_the_left_does_not_limit_the_right() {
        let rect = Rect::new(300.0, 600.0, 400.0, 650.0);
        let left_column = Rect::new(72.0, 500.0, 280.0, 700.0);
        let page = PageObstacles::new(1, a4(), vec![left_column]);
        let room = free_space(rect, 12.0, &page, &FitLimits::default());
        assert!((room.left - 14.0).abs() < 1e-3, "слева {}", room.left);
        assert!(room.right > 150.0);
    }

    #[test]
    fn two_neighbours_do_not_take_the_same_gutter() {
        // Левая колонка растёт вправо, правая центрирована и растёт в обе
        // стороны. Между ними 60 пт, и каждой по отдельности этого хватает.
        let limits = FitLimits {
            max_overflow_ratio: 1.0,
            ..FitLimits::default()
        };
        let left = Frame {
            rect: Rect::new(72.0, 640.0, 240.0, 650.0),
            first_baseline: 642.0,
            font_size: SIZE,
            leading: 12.0,
            line_count: 1,
            align: Align::Left,
            column: None,
        };
        let right = Frame {
            rect: Rect::new(300.0, 640.0, 400.0, 650.0),
            align: Align::Center,
            ..left
        };
        let original = PageObstacles::new(1, a4(), vec![left.rect, right.rect]);
        let mut page = original.clone();

        let first = plan(
            &word(57),
            &left,
            &Mono,
            &limits,
            free_space(left.rect, left.leading, &page, &limits),
        );
        assert_eq!(first.stage, FitStage::Overflow);
        page.claim(left.rect, first.rect);

        // Сначала — что было бы без отметки. Иначе тест проходил бы и тогда,
        // когда столкновения не могло случиться вовсе.
        let unclaimed = plan(
            &word(49),
            &right,
            &Mono,
            &limits,
            free_space(right.rect, right.leading, &original, &limits),
        );
        assert!(
            unclaimed.rect.x0 < first.rect.x1,
            "условия теста не создают столкновения — проверять нечего"
        );

        let second = plan(
            &word(49),
            &right,
            &Mono,
            &limits,
            free_space(right.rect, right.leading, &page, &limits),
        );
        assert!(
            second.rect.x0 >= first.rect.x1 + limits.overflow_gap - 1e-3,
            "колонки наехали: {} против {}",
            second.rect.x0,
            first.rect.x1
        );
    }

    #[test]
    fn a_note_up_the_margin_grows_up_the_page_until_the_neighbour_above() {
        // Подпись на левом поле, строки идут снизу вверх: x 20…30, y 300…400.
        // Выше по листу — картинка (y от 450), рядом по X — колонка текста.
        // В системе строки «вправо» — это вверх по листу, и остановить рост
        // обязана картинка, а не колонка: та стоит поперёк строк, за
        // пределами полосы.
        let note = Rect::new(20.0, 300.0, 30.0, 400.0);
        let picture = Rect::new(15.0, 450.0, 40.0, 500.0);
        let column = Rect::new(40.0, 300.0, 300.0, 400.0);
        let page = PageObstacles::new(1, a4(), vec![note, picture, column]);
        let turned = page.in_line_space(Direction::Up);
        let along = Direction::Up.to_line_space(note);
        assert!((along.width() - 100.0).abs() < 1e-4, "ширина вдоль строки {}", along.width());

        let limits = FitLimits::default();
        let room = free_space(along, 12.0, &turned, &limits);
        assert!((room.right - (450.0 - limits.overflow_gap - 400.0)).abs() < 1e-3, "вверх {}", room.right);
        assert!((room.left - (300.0 - limits.page_margin)).abs() < 1e-3, "вниз {}", room.left);

        // Занятое возвращается на страницу и закрывает место следующему.
        let mut page = page;
        let taken = Rect::new(along.x0, along.y0, along.x1 + 30.0, along.y1);
        page.claim(note, Direction::Up.from_line_space(taken));
        assert!(page.items.contains(&Rect::new(20.0, 300.0, 30.0, 430.0)), "{:?}", page.items);
    }

    // --- Пределы из окна ---

    #[test]
    fn limits_default_matches_serde() {
        let parsed: FitLimits = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, FitLimits::default());
    }

    #[test]
    fn absurd_limits_are_tamed() {
        // Ноль в пределе кегля из окна не должен означать «сжимать до нуля».
        let limits = FitLimits {
            min_font_scale: 0.0,
            min_horizontal: 0.0,
            min_tracking: 0.0,
            ..FitLimits::default()
        };
        let plan = plan_alone(&word(100), &frame(100.0, 1, Align::Left), &limits);
        assert!(plan.font_scale >= 0.5 - 1e-4);
        assert!(plan.horizontal >= 0.5 - 1e-4);
    }

    #[test]
    fn the_tz_operand_is_a_percentage() {
        let plan = plan_alone(&word(23), &frame(100.0, 1, Align::Left), &FitLimits::default());
        assert!((plan.tz_operand() - plan.horizontal * 100.0).abs() < 1e-4);
        assert!(plan.tz_operand() > 50.0 && plan.tz_operand() <= 100.0);
    }

    // --- Межколонник ---

    #[test]
    fn a_frame_never_grows_into_the_gutter() {
        // Левая колонка: справа коридор в 20 пт, слева поле страницы.
        let mut left = frame(100.0, 1, Align::Left);
        left.column = Some(ColumnLimits {
            min_x: f32::MIN,
            max_x: left.rect.x1 + 20.0,
        });
        let room = FreeSpace {
            left: 30.0,
            right: 400.0,
        };
        let limits = FitLimits::default();

        // Без предела строка уходит в коридор и дальше — иначе тест ничего не значит.
        let free = plan(&word(40), &frame(100.0, 1, Align::Left), &Mono, &limits, room);
        assert_eq!(free.stage, FitStage::Overflow);
        assert!(free.rect.x1 > left.rect.x1 + 20.0);

        let plan = plan(&word(40), &left, &Mono, &limits, room);
        assert!(
            plan.rect.x1 <= left.rect.x1 + 20.0 + 1e-3,
            "рамка ушла в коридор: {}",
            plan.rect.x1
        );
    }

    #[test]
    fn a_right_column_frame_grows_only_to_the_outer_margin() {
        let mut right = frame(100.0, 1, Align::Right);
        right.column = Some(ColumnLimits {
            min_x: right.rect.x0 - 20.0,
            max_x: f32::MAX,
        });
        let room = FreeSpace {
            left: 400.0,
            right: 30.0,
        };
        let plan = plan(&word(40), &right, &Mono, &FitLimits::default(), room);
        assert!(
            plan.rect.x0 >= right.rect.x0 - 20.0 - 1e-3,
            "рамка ушла в коридор: {}",
            plan.rect.x0
        );
        assert!(plan.rect.x1 <= right.rect.x1 + 1e-3);
    }

    #[test]
    fn a_centred_frame_respects_both_gutters() {
        let mut centre = frame(100.0, 1, Align::Center);
        centre.column = Some(ColumnLimits {
            min_x: centre.rect.x0 - 10.0,
            max_x: centre.rect.x1 + 30.0,
        });
        let room = FreeSpace {
            left: 400.0,
            right: 400.0,
        };
        let plan = plan(&word(40), &centre, &Mono, &FitLimits::default(), room);
        assert!(plan.rect.x0 >= centre.rect.x0 - 10.0 - 1e-3, "{}", plan.rect.x0);
        assert!(plan.rect.x1 <= centre.rect.x1 + 30.0 + 1e-3, "{}", plan.rect.x1);
    }

    /// Абзац в колонке не встаёт по центру полосы.
    ///
    /// В узкой колонке центры строк совпадают и без всякого центрирования:
    /// разбор принимает такой абзац за центрированный, и перевод встал бы по
    /// центру — поверх межколонника. В колонке центрирование запрещено: блок
    /// держится левого края своей колонки и переносится строго в её ширине.
    #[test]
    fn a_centred_paragraph_in_a_column_stays_on_the_left() {
        let room = FreeSpace {
            left: 400.0,
            right: 400.0,
        };
        let mut centred = frame(100.0, 1, Align::Center);
        centred.column = Some(ColumnLimits {
            min_x: f32::MIN,
            max_x: centred.rect.x1 + 30.0,
        });
        let laid = plan(&word(10), &centred, &Mono, &FitLimits::default(), room);
        assert_eq!(laid.lines.len(), 1);
        let line = &laid.lines[0];
        assert!(
            line.x <= centred.rect.x0 + 1e-3,
            "строка встала по центру полосы: {}",
            line.x
        );
        assert!(
            line.x + line.width <= centred.rect.x1 + 30.0 + 1e-3,
            "строка зашла в коридор: {}",
            line.x + line.width
        );

        // Без колонки центрирование остаётся: проверка не холостящая.
        let plain = frame(100.0, 1, Align::Center);
        let free = plan(&word(10), &plain, &Mono, &FitLimits::default(), room);
        assert!(
            free.lines[0].x > plain.rect.x0 + 1e-3,
            "без колонки блок должен встать по центру: {}",
            free.lines[0].x
        );
    }

    #[test]
    fn a_side_without_a_gutter_keeps_its_room() {
        let mut left = frame(100.0, 1, Align::Left);
        left.column = Some(ColumnLimits {
            min_x: f32::MIN,
            max_x: left.rect.x1 + 50.0,
        });
        let room = FreeSpace {
            left: 30.0,
            right: 50.0,
        };
        let plan = plan(&word(40), &left, &Mono, &FitLimits::default(), room);
        assert_eq!(plan.stage, FitStage::Overflow);
        assert!(plan.rect.x0 >= left.rect.x0 - 1e-3);
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use crate::ops::layout::FrameKind;
    use lopdf::{dictionary, Stream};

    fn span(text: &str) -> InlineSpan {
        InlineSpan {
            text: text.into(),
            font: "sans".into(),
            size: 10.0,
            bold: false,
            italic: false,
            superscript: false,
            subscript: false,
            color: "#000000".into(),
            rise: 0.0,
            underline: false,
            // Шрифт страницы неизвестен: правка пойдёт уровнем Б.
            font_resource_name: Vec::new(),
            font_object_id: None,
            original_horizontal_scale: 100.0,
            original_char_spacing: 0.0,
            original_word_spacing: 0.0,
        }
    }

    /// Шрифт без файла и без исходного словаря: моноширинная оценка — каждый
    /// знак, включая пробел, полкегля.
    fn plain_faces() -> [FrameFace; 1] {
        [FrameFace::plain()]
    }

    fn styled<'a>(spans: &'a [InlineSpan], faces: &'a [FrameFace]) -> FrameStyled<'a> {
        FrameStyled {
            spans,
            faces,
            face_of: vec![0; spans.len()],
            base_size: 10.0,
            base_color: Rgb::default(),
        }
    }

    fn texts(lines: &[FrameLaidLine]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.runs.iter().map(|run| run.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_paragraph_is_wrapped_by_words() {
        let spans = [span("one two three four")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        // Ширина рамки — 10 знаков кеглем 10.
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 50.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert_eq!(texts(&lines), ["one two", "three four"]);
        assert!((lines[0].baseline - 90.0).abs() < 1e-4);
        assert!((lines[1].baseline - 78.0).abs() < 1e-4);
    }

    #[test]
    fn a_long_word_is_hyphenated_by_syllables() {
        let spans = [span("электричество")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        // 30 pt — это 6 знаков: слово длиннее строки и режется по слогам.
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 30.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert!(lines.len() >= 2, "строк: {}", lines.len());
        assert!(lines[0].runs[0].text.ends_with('-'), "{}", lines[0].runs[0].text);
        let joined: String = lines
            .iter()
            .flat_map(|line| line.runs.iter())
            .map(|run| run.text.trim_end_matches('-'))
            .collect();
        assert_eq!(joined, "электричество");
        for line in &lines {
            let width: f32 = line.runs.iter().map(|run| run.width).sum();
            assert!(width <= 30.0 + FRAME_EPSILON, "строка шире рамки: {width}");
        }
    }

    #[test]
    fn a_word_that_does_not_fit_the_rest_of_a_line_is_hyphenated() {
        let spans = [span("да электричество нет")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        // «да » — три знака из десяти: в остатке строки помещается «элек-».
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 50.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert!(lines.len() >= 2, "{:?}", texts(&lines));
        // Слово разорвано переносом, а весь текст собран обратно без потерь.
        assert!(
            lines.iter().any(|line| line.runs.last().is_some_and(|run| run.text.ends_with('-'))),
            "{:?}",
            texts(&lines)
        );
        assert_eq!(texts(&lines).concat().replace(['-', ' '], ""), "даэлектричествонет");
    }

    #[test]
    fn justified_lines_are_stretched_but_not_the_last_one() {
        let spans = [span("aa bb cc dd ee ff")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 45.0, 100.0), 12.0, 10.0, TextAlign::Justify, 0.0, None);
        assert_eq!(lines.len(), 2);
        // Первая строка растянута до правого края рамки.
        let last = lines[0].runs.last().expect("прогоны первой строки");
        assert!((last.x + last.width - 45.0).abs() < 1e-3, "правый край {}", last.x + last.width);
        assert_eq!(lines[0].runs.len(), 3);
        // Последняя — по левому краю и одним прогоном.
        assert_eq!(lines[1].runs.len(), 1);
        assert!((lines[1].runs[0].x - 0.0).abs() < 1e-3);
        assert!((lines[1].runs[0].width - 40.0).abs() < 1e-3);
    }

    /// Отступ первой строки — «красная строка».
    ///
    /// Первая строка абзаца начинается на отступ правее, а места под текст у
    /// неё меньше: иначе она вылезла бы за край рамки.
    #[test]
    fn the_first_line_keeps_the_paragraph_indent() {
        let spans = [span("aa bb\ncc dd")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let frame = Rect::new(0.0, 0.0, 50.0, 100.0);
        let lines = lay_out(&styled, frame, 12.0, 10.0, TextAlign::Left, 10.0, None);
        assert_eq!(lines.len(), 2);
        assert!((lines[0].runs[0].x - 10.0).abs() < 1e-3, "{}", lines[0].runs[0].x);
        assert!((lines[1].runs[0].x - 0.0).abs() < 1e-3, "{}", lines[1].runs[0].x);
    }

    #[test]
    fn lines_are_centred_and_right_aligned() {
        let spans = [span("aa bb")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let frame = Rect::new(0.0, 0.0, 50.0, 100.0);
        let centre = lay_out(&styled, frame, 12.0, 10.0, TextAlign::Center, 0.0, None);
        assert!((centre[0].runs[0].x - 12.5).abs() < 1e-3, "{}", centre[0].runs[0].x);
        let right = lay_out(&styled, frame, 12.0, 10.0, TextAlign::Right, 0.0, None);
        assert!((right[0].runs[0].x - 25.0).abs() < 1e-3, "{}", right[0].runs[0].x);
    }

    #[test]
    fn a_line_break_is_kept_and_the_line_before_it_is_not_stretched() {
        let spans = [span("aa bb\ncc")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 50.0, 100.0), 12.0, 10.0, TextAlign::Justify, 0.0, None);
        assert_eq!(texts(&lines), ["aa bb", "cc"]);
        assert_eq!(lines[0].runs.len(), 1);
    }

    /// Строка исходной вёрстки набором не переносится.
    ///
    /// Документ набирал строку по ширине колонки и ужимал пробелы: строка
    /// выходит за рамку на пару пунктов, но ужимом пробелов влезает. Набор
    /// такую строку переносил заново — строк становилось больше, и рамка
    /// говорила, что текст не помещается, хотя человек ничего не менял.
    #[test]
    fn an_original_line_is_not_wrapped_again() {
        let spans = [span("a b c d e f g")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        // Строка — 65 пунктов: семь знаков и шесть пробелов по полкегля.
        // Рамка уже: пробелы ужмутся, и строка останется строкой.
        let lines = lay_out(
            &styled,
            Rect::new(0.0, 0.0, 54.0, 100.0),
            12.0,
            10.0,
            TextAlign::Justify,
            0.0,
            None,
        );
        assert_eq!(texts(&lines), ["a b c d e f g"]);
        // Правый край строки — по краю рамки: пробелы ужаты ровно настолько,
        // насколько не хватило места.
        let last = lines[0].runs.last().expect("прогоны строки");
        assert!(
            (last.x + last.width - 54.0).abs() < 1e-3,
            "правый край {}",
            last.x + last.width
        );
    }

    /// Строка, которая не влезает даже с ужимом пробелов, набирается заново:
    /// её перенос сделал человек, и он правильный.
    #[test]
    fn a_line_too_wide_even_for_squeezed_spaces_is_wrapped() {
        let spans = [span("a b c d e f g")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let lines = lay_out(
            &styled,
            Rect::new(0.0, 0.0, 40.0, 100.0),
            12.0,
            10.0,
            TextAlign::Left,
            0.0,
            None,
        );
        assert_eq!(texts(&lines), ["a b c d", "e f g"]);
    }
    /// Строка документа остаётся строкой: ширину ей даёт документ.
    ///
    /// Документ ужимал строку под свою колонку, и по метрикам набора она
    /// выходит шире рамки. Набор переносил такую строку заново — и абзац
    /// вырастал на строку, хотя человек ничего не менял.
    #[test]
    fn a_line_of_the_document_keeps_the_width_of_the_document() {
        let spans = [span("aaa bb cc dd\neee ff gg hh")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let frame = Rect::new(0.0, 0.0, 50.0, 100.0);
        // Без документа строка шире рамки даже с ужимом пробелов: набор
        // переносит её заново, и строк становится больше.
        let laid = lay_out(&styled, frame, 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert_eq!(texts(&laid), ["aaa bb cc", "dd", "eee ff gg", "hh"]);
        // С шириной из документа строка остаётся строкой.
        let original = OriginalLines {
            text: "aaa bb cc dd\neee ff gg hh",
            widths: &[50.0, 50.0],
            taken: 0,
        };
        let laid = lay_out(
            &styled,
            frame,
            12.0,
            10.0,
            TextAlign::Left,
            0.0,
            Some(original),
        );
        assert_eq!(texts(&laid), ["aaa bb cc dd", "eee ff gg hh"]);
        let width: f32 = laid[0].runs.iter().map(|run| run.width).sum();
        assert!((width - 50.0).abs() < 1e-3, "ширина строки {width}");
    }

    /// Прогон, кончающийся переводом строки, не добавляет пустой строки.
    ///
    /// Так выходило, когда строку начинал другой шрифт (формула): перевод
    /// строки закрывал прогон, а пустая строка после него поднимала абзац на
    /// строку выше рамки — текст вылезал из неё.
    #[test]
    fn a_span_ending_with_a_break_does_not_add_an_empty_line() {
        let spans = [span("aa bb\n"), span("cc")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 50.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert_eq!(texts(&lines), ["aa bb", "cc"]);
    }

    /// Пустая строка внутри прогона — отступ между абзацами, и она остаётся.
    #[test]
    fn an_empty_line_inside_a_span_stays() {
        let spans = [span("aa\n\nbb")];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 50.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert_eq!(texts(&lines), ["aa", "", "bb"]);
    }

    #[test]
    fn spans_of_different_style_stay_separate_runs() {
        let mut bold = span("bold");
        bold.bold = true;
        let spans = [span("plain "), bold];
        let faces = plain_faces();
        let styled = styled(&spans, &faces);
        let lines = lay_out(&styled, Rect::new(0.0, 0.0, 200.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].runs.len(), 2);
        assert_eq!(lines[0].runs[0].text, "plain ");
        assert_eq!(lines[0].runs[1].text, "bold");
        assert_eq!(family_of(&spans[1]), "sans-bold");
    }


    /// Документ со шрифтом без таблицы букв: такой блок прочесть нельзя.
    fn unreadable_document() -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "ABCDEF+Mystery",
            "Encoding" => "Identity-H",
        });
        let stream = doc.add_object(Stream::new(
            dictionary! {},
            b"BT /F1 12 Tf 72 720 Td <00410042> Tj ET".to_vec(),
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Contents" => Object::Reference(stream),
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1,
            }),
        );
        let catalog =
            doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id)
    }

    /// Блок с непрочитанным шрифтом пишется системным шрифтом: написанное его
    /// шрифтом снова оказалось бы нечитаемым.
    #[test]
    fn a_block_with_an_unreadable_font_is_rewritten_with_a_system_font() {
        let (mut doc, page_id) = unreadable_document();
        let frames = crate::editor::lines::page_frames(&doc, page_id, 1).expect("рамки собраны");
        let frame = frames.frames.first().expect("рамка есть");
        assert!(!frame.editable, "шрифт без таблицы букв прочесть нельзя");

        let mut new_span = span("Проверка");
        new_span.size = 12.0;
        let edit = TextFrameEdit {
            page: 1,
            frame: frame.id.clone(),
            spans: vec![new_span],
            bbox: frame.bbox,
            alignment: frame.alignment,
            font_size: Some(frame.font_size),
            color: Some(frame.color.clone()),
            line_height: Some(frame.line_height),
            first_baseline: Some(frame.first_baseline),
            shift_following: false,
        };
        let done = commit_text_frame(&mut doc, page_id, &edit).expect("правка записана");
        assert!(done.font_unreadable, "блок с непрочитанным шрифтом");
        assert_eq!(done.kept_spans, 0, "исходным шрифтом текст не набирался");
        assert_eq!(done.replaced_spans, 1, "весь текст — системным шрифтом");
        assert!(done.removed > 0, "старый текст снят");

        // Новый текст читается: у нового шрифта есть таблица букв.
        let runs = crate::editor::text::text_runs(&doc, page_id).expect("показы");
        // Показы режутся кернингом, поэтому текст собирается из нескольких.
        let readable: String = runs
            .iter()
            .map(|run| run.text.as_str())
            .collect::<Vec<&str>>()
            .join("");
        assert!(readable.contains("Проверка"), "новый текст читается: {readable:?}");
    }

    /// Документ из одной страницы с потоком content и шрифтом Helvetica.
    fn document(content: &[u8]) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding",
        });
        let stream = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Contents" => Object::Reference(stream),
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id)
    }

    fn edit_of(frame: &crate::ops::layout::TextFrameInfo, text: &str) -> TextFrameEdit {
        TextFrameEdit {
            page: 1,
            frame: frame.id.clone(),
            spans: vec![span(text)],
            bbox: frame.bbox,
            alignment: TextAlign::Left,
            font_size: Some(10.0),
            color: None,
            line_height: Some(12.0),
            first_baseline: Some(frame.first_baseline),
            shift_following: true,
        }
    }

    #[test]
    fn growing_a_paragraph_pushes_the_blocks_below() {
        let (mut doc, page) = document(
            b"BT /F1 10 Tf 72 700 Td (First line of the paragraph) Tj 0 -12 Td (second line of it) Tj ET \
              BT /F1 10 Tf 72 650 Td (Following block) Tj ET",
        );
        let frames = lines::page_frames(&doc, page, 1).unwrap();
        let first = frames
            .frames
            .iter()
            .find(|frame| frame.kind == FrameKind::Paragraph)
            .expect("абзац");
        assert_eq!(first.lines, 2);
        assert_eq!(first.next_blocks_in_column.len(), 1);
        let before = lines::page_lines(&doc, page, 1).unwrap();
        let below = before
            .lines
            .iter()
            .find(|line| line.text == "Following block")
            .expect("блок ниже")
            .rect
            .top;

        // Новый текст нарочно не начинается со старой строки: иначе проверка
        // «старый текст снят» не отличила бы его от прежнего показа.
        let edit = edit_of(
            first,
            "A much longer continuation of the paragraph that needs several lines to fit",
        );
        let done = commit_text_frame(&mut doc, page, &edit).unwrap();
        assert!(done.lines > 2, "строк: {}", done.lines);
        assert!(done.shift > 0.0, "сдвиг {}", done.shift);
        assert!(done.shifted >= 1);

        let after = lines::page_lines(&doc, page, 1).unwrap();
        let moved = after
            .lines
            .iter()
            .find(|line| line.text == "Following block")
            .expect("блок ниже на месте")
            .rect
            .top;
        assert!((moved - below - done.shift).abs() < 0.05, "{moved} против {}", below + done.shift);
        assert!(
            after.lines.iter().all(|line| line.text != "First line of the paragraph"),
            "старый текст остался на странице"
        );
    }

    #[test]
    fn text_edited_in_a_table_cell_stays_inside_it() {
        let (mut doc, page) = document(
            b"0.9 0.9 0.9 rg 100 600 100 40 re f 200 600 100 40 re f 100 560 100 40 re f 200 560 100 40 re f \
              BT /F1 10 Tf 110 615 Td (Cell text) Tj ET",
        );
        let frames = lines::page_frames(&doc, page, 1).unwrap();
        let cell = frames
            .frames
            .iter()
            .find(|frame| frame.kind == FrameKind::TableCell)
            .expect("ячейка таблицы");
        let clip = cell.clip.expect("границы ячейки");
        let mut edit = edit_of(cell, "Cell text edited here and more");
        // Человек растянул рамку на две ячейки — текст всё равно остаётся в своей.
        edit.bbox = ViewRect {
            left: cell.column_bounds.left,
            top: clip.top + 2.0,
            width: 180.0,
            height: clip.height - 4.0,
        };
        let done = commit_text_frame(&mut doc, page, &edit).unwrap();
        assert!(done.lines >= 2, "строк: {}", done.lines);
        assert!(done.removed >= 1);

        let after = lines::page_lines(&doc, page, 1).unwrap();
        assert!(after.lines.iter().all(|line| line.text != "Cell text"), "старый текст остался");
        let inside = after
            .lines
            .iter()
            .filter(|line| !line.text.is_empty())
            .all(|line| {
                line.rect.left >= clip.left - 0.5
                    && line.rect.left + line.rect.width <= clip.left + clip.width + 0.5
                    && line.rect.top >= clip.top - 0.5
                    && line.rect.top + line.rect.height <= clip.top + clip.height + 0.5
            });
        assert!(inside, "текст вышел за границы ячейки: {:?}", after.lines);
    }

    /// Документ из одной страницы с потоком content и шрифтом Helvetica, у
    /// которого есть ширины: без них исходный шрифт не считается годным.
    fn document_with_widths(content: &[u8]) -> (Document, ObjectId, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let widths: Vec<Object> = (32..=126).map(|_| Object::Integer(500)).collect();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding", "FirstChar" => 32, "LastChar" => 126,
            "Widths" => widths,
        });
        let stream = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Contents" => Object::Reference(stream),
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id, font_id)
    }

    /// Тот же документ, но в `/ToUnicode` шрифта нет дефиса: подмножество
    /// страницы, на которой ни одного переноса не было.
    ///
    /// Шрифт встроенный — иначе подмножества нет: у обычного шрифта страницы
    /// есть все коды кодировки, дефис в том числе, и «нет дефиса» говорить
    /// не о чем.
    fn document_without_hyphen(content: &[u8]) -> (Document, ObjectId, ObjectId) {
        let (mut doc, page, font_id) = document_with_widths(content);
        let mut body = String::new();
        let mut count = 0;
        for code in 32u32..=126 {
            if code == 45 {
                continue;
            }
            body.push_str(&format!("<{code:02X}> <{code:04X}>\n"));
            count += 1;
        }
        let cmap = format!(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             1 begincodespacerange\n<00> <FF>\nendcodespacerange\n\
             {count} beginbfchar\n{body}endbfchar\nendcmap\nend\nend\n"
        );
        let stream = doc.add_object(Stream::new(dictionary! {}, cmap.into_bytes()));
        // Встроенный шрифт: коды подмножества перечисляет `/ToUnicode`, и
        // отсутствие кода 45 означает, что глифа дефиса в шрифте нет.
        let program = doc.add_object(Stream::new(dictionary! {}, b"subset".to_vec()));
        let descriptor = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => "Helvetica",
            "Flags" => 32,
            "FontFile" => Object::Reference(program),
        });
        if let Ok(Object::Dictionary(font)) = doc.get_object_mut(font_id) {
            font.set("ToUnicode", Object::Reference(stream));
            font.set("FontDescriptor", Object::Reference(descriptor));
        }
        (doc, page, font_id)
    }

    /// Сколько в документе объектов-шрифтов.
    fn font_objects(doc: &Document) -> usize {
        doc.objects
            .values()
            .filter(|object| {
                object.as_dict().ok().is_some_and(|dict| {
                    dict.get(b"Type")
                        .ok()
                        .and_then(|value| value.as_name().ok())
                        == Some(b"Font".as_slice())
                })
            })
            .count()
    }

    /// Распакованный поток содержимого страницы.
    fn page_content(doc: &Document, page: ObjectId) -> String {
        let dict = doc.get_object(page).unwrap().as_dict().unwrap();
        let mut ids: Vec<ObjectId> = Vec::new();
        match dict.get(b"Contents").unwrap() {
            Object::Reference(id) => ids.push(*id),
            Object::Array(items) => {
                for item in items {
                    if let Object::Reference(id) = item {
                        ids.push(*id);
                    }
                }
            }
            other => panic!("неожиданное содержимое страницы: {other:?}"),
        }
        let mut out = String::new();
        for id in ids {
            let stream = doc.get_object(id).unwrap().as_stream().unwrap();
            out.push_str(&String::from_utf8_lossy(&stream.decompressed_content().unwrap()));
        }
        out
    }

    #[test]
    fn a_paragraph_keeps_the_font_of_the_page() {
        let (mut doc, page, font_id) = document_with_widths(
            b"BT /F1 10 Tf 72 700 Td (First line of the paragraph) Tj 0 -12 Td (second line of it) Tj ET",
        );
        let frames = lines::page_frames(&doc, page, 1).unwrap();
        let first = frames
            .frames
            .iter()
            .find(|frame| frame.kind == FrameKind::Paragraph)
            .expect("абзац");
        // Ядро отдало ссылку на исходный шрифт страницы.
        assert_eq!(first.spans[0].font_resource_name, b"F1".to_vec());
        assert_eq!(first.spans[0].font_object_id, Some(font_id));

        let mut edit = edit_of(first, "A brand new line of the same paragraph");
        edit.spans[0].font_resource_name = b"F1".to_vec();
        edit.spans[0].font_object_id = Some(font_id);
        let fonts_before = font_objects(&doc);
        let done = commit_text_frame(&mut doc, page, &edit).unwrap();
        assert_eq!(done.kept_spans, 1);
        assert_eq!(done.replaced_spans, 0);
        assert_eq!(
            font_objects(&doc),
            fonts_before,
            "в документ попал дубликат шрифта"
        );

        // Текст написан именем исходного ресурса и его же кодами.
        let written = page_content(&doc, page);
        assert!(written.contains("/F1"), "показ написан чужим шрифтом: {written}");
        assert!(
            written.contains("(A brand new line"),
            "нового текста нет в потоке: {written}"
        );
    }

    /// Не хватает буквы в подмножестве — уходит в системный шрифт только
    /// это слово, а остальной текст остаётся в исходном шрифте страницы.
    #[test]
    fn a_missing_letter_takes_only_its_own_word() {
        let (mut doc, page, font_id) = document_with_widths(
            b"BT /F1 10 Tf 72 700 Td (First line of the paragraph) Tj 0 -12 Td (second line of it) Tj ET",
        );
        let frames = lines::page_frames(&doc, page, 1).unwrap();
        let first = frames
            .frames
            .iter()
            .find(|frame| frame.kind == FrameKind::Paragraph)
            .expect("абзац");
        let mut edit = edit_of(first, "Plain words и кириллица");
        edit.spans[0].font_resource_name = b"F1".to_vec();
        edit.spans[0].font_object_id = Some(font_id);
        let done = commit_text_frame(&mut doc, page, &edit).unwrap();
        assert_eq!(done.kept_spans, 1, "часть текста должна остаться в исходном шрифте");
        assert_eq!(done.replaced_spans, 1, "системным шрифтом набрано одно слово");
        assert!(
            !done.missing_glyphs.is_empty(),
            "не сказано, каких букв не хватило исходному шрифту"
        );

        // Исходный шрифт страницы в потоке остался.
        let written = page_content(&doc, page);
        assert!(written.contains("/F1"), "исходный шрифт пропал: {written}");
    }

    #[test]
    fn a_missing_letter_falls_back_to_a_system_font() {
        let (mut doc, page, font_id) = document_with_widths(
            b"BT /F1 10 Tf 72 700 Td (First line of the paragraph) Tj 0 -12 Td (second line of it) Tj ET",
        );
        let frames = lines::page_frames(&doc, page, 1).unwrap();
        let first = frames
            .frames
            .iter()
            .find(|frame| frame.kind == FrameKind::Paragraph)
            .expect("абзац");
        // Кириллицы в Helvetica нет: исходный шрифт не подходит целиком.
        let mut edit = edit_of(first, "Строка с буквой ё, которой нет в шрифте");
        edit.spans[0].font_resource_name = b"F1".to_vec();
        edit.spans[0].font_object_id = Some(font_id);
        let fonts_before = font_objects(&doc);
        let done = commit_text_frame(&mut doc, page, &edit).unwrap();
        assert_eq!(done.kept_spans, 0);
        assert_eq!(done.replaced_spans, 1);
        assert!(
            font_objects(&doc) > fonts_before,
            "системный шрифт не встроен"
        );
    }

    /// Дефиса в подмножестве нет — правка всё равно остаётся в исходном шрифте:
    /// перенос по слогам просто не ставится.
    #[test]
    fn a_font_without_a_hyphen_still_keeps_the_text() {
        let (mut doc, page, font_id) = document_without_hyphen(
            b"BT /F1 10 Tf 72 700 Td (First line of the paragraph) Tj 0 -12 Td (second line of it) Tj ET",
        );
        let original = crate::ops::fontkeep::OriginalFont::load(&doc, font_id).expect("шрифт страницы");
        assert!(original.covers("A brand new line of the same paragraph"));
        assert!(!original.covers("-"), "в подмножестве не должно быть дефиса");

        let face = FrameFace {
            resource: "F1".into(),
            horizontal: 100.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            font: None,
            original: Some(original),
            key: "orig:2".into(),
        };
        let spans = [span("A brand new line")];
        let styled = FrameStyled {
            spans: &spans,
            faces: std::slice::from_ref(&face),
            face_of: vec![0],
            base_size: 10.0,
            base_color: Rgb::default(),
        };
        assert!(!styled.can_hyphen(0), "перенос без дефиса в шрифте недопустим");

        let frames = lines::page_frames(&doc, page, 1).unwrap();
        let first = frames
            .frames
            .iter()
            .find(|frame| frame.kind == FrameKind::Paragraph)
            .expect("абзац");
        let mut edit = edit_of(first, "A brand new line of the same paragraph");
        edit.spans[0].font_resource_name = b"F1".to_vec();
        edit.spans[0].font_object_id = Some(font_id);
        let fonts_before = font_objects(&doc);
        let done = commit_text_frame(&mut doc, page, &edit).unwrap();
        assert_eq!(done.kept_spans, 1, "текст ушёл чужим шрифтом из-за дефиса");
        assert_eq!(done.replaced_spans, 0);
        assert_eq!(
            font_objects(&doc),
            fonts_before,
            "в документ попал дубликат шрифта"
        );
        assert!(page_content(&doc, page).contains("/F1"));
    }

    #[test]
    fn a_calibrated_run_is_written_with_its_scale() {
        let spans = [span("текст")];
        let face = FrameFace {
            resource: "MPED0".into(),
            horizontal: 87.5,
            char_spacing: 0.0,
            word_spacing: 0.0,
            font: Some(TextFont::load(FontFamily::Sans)),
            original: None,
            key: "sans|87.50".into(),
        };
        let styled = FrameStyled {
            spans: &spans,
            faces: std::slice::from_ref(&face),
            face_of: vec![0],
            base_size: 10.0,
            base_color: Rgb::default(),
        };
        let laid = lay_out(&styled, Rect::new(0.0, 0.0, 200.0, 100.0), 12.0, 10.0, TextAlign::Left, 0.0, None);
        let ops = frame_content(&laid, &styled, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], None);
        let tz = ops
            .iter()
            .find(|op| op.operator == "Tz")
            .expect("Tz не записан");
        match tz.operands.first() {
            Some(Object::Real(value)) => assert!((value - 87.5).abs() < 1e-4, "{value}"),
            other => panic!("операнд Tz не число: {other:?}"),
        }
    }

    /// Два прогона одного начертания на одной странице: в подмножество
    /// должны попасть глифы обоих.
    ///
    /// Раньше подмножество писалось в документ в первом же прогоне, а второй
    /// прогон того же начертания получал `continue` — и его буквы выходили
    /// пустыми прямоугольниками. Проверяем по таблице `/ToUnicode`: в ней
    /// должны быть оба набора знаков.
    #[test]
    fn both_runs_of_one_face_reach_the_subset() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages_id),
        });
        doc.trailer.set("Root", Object::Reference(catalog));

        // Непересекающиеся наборы знаков одного начертания.
        let spans = [span("дддд"), span("фффф")];
        let Faces {
            faces,
            face_of,
            ..
        } = faces_of(&mut doc, page_id, &spans, false).expect("подмножество собрано");

        // Оба прогона — одно начертание и один файл шрифта.
        assert_eq!(face_of[0], face_of[1], "прогоны должны делить одно лицо");
        assert_eq!(faces.len(), 1, "лиц должно быть одно, а не {}", faces.len());

        // Шрифт, вставленный в страницу, и его таблица `/ToUnicode`.
        let resources = doc
            .get_dictionary(page_id)
            .expect("страница")
            .get(b"Resources")
            .and_then(|value| value.as_dict())
            .expect("ресурсы страницы");
        let fonts = resources
            .get(b"Font")
            .and_then(|value| value.as_dict())
            .expect("шрифты страницы");
        let font_id = fonts
            .iter()
            .next()
            .and_then(|(_, value)| value.as_reference().ok())
            .expect("шрифт в ресурсах");
        let cmap_id = doc
            .get_dictionary(font_id)
            .expect("шрифт")
            .get(b"ToUnicode")
            .and_then(|value| value.as_reference())
            .expect("таблица ToUnicode");
        let cmap = String::from_utf8_lossy(
            &doc.get_object(cmap_id)
                .expect("поток ToUnicode")
                .as_stream()
                .expect("поток ToUnicode")
                .content,
        )
        .to_string();

        // Второй элемент пары — код символа: он стоит после «>», а номер
        // глифа — в начале строки.
        assert!(cmap.contains("> <0434>"), "глифы первого блока не попали в подмножество");
        assert!(cmap.contains("> <0444>"), "глифы второго блока не попали в подмножество");
    }
}
