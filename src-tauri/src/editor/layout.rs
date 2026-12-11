//! Вёрстка блока текста: перенос по словам, выравнивание, интерлиньяж и
//! разбиение на страницы.
//!
//! Модуль — чистая арифметика, как [`crate::ops::typeset`]: на входе текст,
//! метрики шрифта и рамка, на выходе строки с координатами. Ни `lopdf`, ни
//! PDFium здесь нет, поэтому всё проверяется тестами на моноширинных метриках,
//! где каждое ожидаемое число считается в уме.
//!
//! ## Перенос — общий с заметками и переводом
//!
//! Сам перенос — [`textfont::first_fit`]: жадный алгоритм, тот же, что у
//! Word, — кусок идёт на строку, пока влезает. Тем же кодом переносят
//! заметки, TXT → PDF и перевод, и точки переноса у всех одни —
//! [`textfont::break_points`]: в тексте с пробелами перенос словный,
//! иероглифы переносятся поштучно, «。» строку не начинает. Своё у редактора
//! одно: слово шире рамки режется по знакам ([`split_overlong`]).
//!
//! `textwrap` здесь был и убран. Из него брался один `wrap_first_fit` —
//! полтора десятка строк, третья копия того же цикла рядом с
//! [`TextFont::wrap`] и переводом. Остальное в нём рассчитано на терминал:
//! `textwrap::wrap` мерит ширину в **колонках** (`unicode-width`), а его
//! поиск точек переноса по UAX #14 тянет ICU.
//!
//! ## Мерить тем же, чем будет рисовать просмотрщик
//!
//! Ширина — [`TextFont::width`]: шейпинг, целые тысячные по глифам, те же, что
//! в `/W`, и кернинг, который [`TextFont::show`] пишет в `TJ`. Ширина
//! аддитивна по кускам (словам, пробелам, иероглифам), поэтому строка,
//! собранная из кусков, выходит ровно такой, какой её нарисует PDF.
//!
//! Отсюда же — почему не `rusttype`. У него `Scale::uniform(h)` масштабирует по
//! высоте `ascender − descender` (`Font::scale_for_pixel_height`), а кегль PDF
//! — это em, то есть `units_per_em`. У Arial отношение 2048 / 2288: строка,
//! измеренная «кеглем» через `rusttype`, выходит на десятую часть уже, чем её
//! нарисует PDF, и перенос опаздывает на слово. Метрики у нас уже есть в
//! `ttf-parser`, второй разборщик шрифтов со своей копией `ttf-parser` не нужен.
//!
//! ## Строка по вертикали
//!
//! Модель CSS: строка — полоса высотой `line_height`, содержимое шрифта
//! (`ascent − descent`) стоит в ней посередине, лишнее делится на
//! «полуинтерлиньяж» сверху и снизу. Отсюда простое правило разбиения на
//! страницы: `n` строк помещаются, если `n · line_height ≤ высота рамки`.
//! Высота строк от содержимого не зависит — как у Word с точным интервалом, —
//! и остаток текста для следующей страницы определяется однозначно.
//!
//! ## Выключка по формату
//!
//! `Tw` здесь бесполезен: интервал между словами PDF применяет только к
//! однобайтовому коду 32 (PDF 32000-1, 9.3.3), а наш шрифт — Type0 с
//! двухбайтовыми кодами (грабли про `Tc` и `Tw` — в комментарии выше). Поэтому
//! строка по формату хранит «прогоны» между растяжимыми пробелами, и
//! [`super::flow`] ставит каждый прогон своим `Td` — так растяжка работает с
//! любым шрифтом и не мешается с кернингом, который `show` пишет в `TJ`.
//!
//! ## Справа налево
//!
//! Направление — у абзаца ([`textfont::is_rtl`]): строку из его середины
//! рисует [`TextFont::show_in`] с этим направлением. Начало такой строки —
//! справа, поэтому выравнивание «влево» (оно же по умолчанию) ставит её к
//! правому краю. По формату строки справа налево не растягиваются: соединения
//! арабских букв трекинг рвёт, а растягивать пробелы в обратном порядке
//! прогонов — отдельная задача.

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::pdfdoc::Rect;
use crate::textfont::{self, TextFont, WrapPiece};

/// Сотая пункта: меньше, чем различает любое устройство вывода, и больше
/// ошибки округления `f32` на ширине строки.
const EPSILON: f32 = 0.01;

// ---------------------------------------------------------------------------
// Метрики
// ---------------------------------------------------------------------------

/// Что вёрстке нужно знать о шрифте.
///
/// Трейт, а не прямая зависимость от [`TextFont`]: тесты подставляют
/// моноширинные метрики и считают ожидаемое в уме.
pub trait FontMetrics {
    /// Ширина строки в пунктах при кегле `size`. Обязана быть аддитивной:
    /// ширина строки — сумма ширин её частей. Кернинга нет, см. заголовок.
    fn text_width(&self, text: &str, size: f32) -> f32;
    /// Высота над базовой линией при кегле `size`.
    fn ascent(&self, size: f32) -> f32;
    /// Глубина под базовой линией — число отрицательное.
    fn descent(&self, size: f32) -> f32;
}

impl FontMetrics for TextFont {
    fn text_width(&self, text: &str, size: f32) -> f32 {
        self.width(text, size)
    }
    fn ascent(&self, size: f32) -> f32 {
        TextFont::ascent(self, size)
    }
    fn descent(&self, size: f32) -> f32 {
        TextFont::descent(self, size)
    }
}

/// Физическая ширина строки в пунктах так, как её нарисует просмотрщик.
pub fn measure_text_width(text: &str, font: &impl FontMetrics, font_size: f32) -> f32 {
    font.text_width(text, font_size)
}

// ---------------------------------------------------------------------------
// Результат
// ---------------------------------------------------------------------------

/// Выравнивание строк внутри рамки.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TextAlign {
    #[default]
    Left,
    Center,
    Right,
    /// По формату. Последняя строка абзаца — к началу строки, как везде.
    Justify,
}

impl TextAlign {
    /// Выравнивание для абзаца своего направления. У абзаца справа налево
    /// начало строки — справа: «влево» (оно же по умолчанию) ставит строку к
    /// правому краю, а по формату такой абзац не растягивается — трекинг и
    /// растяжка пробелов рвут соединения арабских букв.
    fn for_direction(self, rtl: bool) -> TextAlign {
        match (self, rtl) {
            (TextAlign::Left | TextAlign::Justify, true) => TextAlign::Right,
            (other, _) => other,
        }
    }
}

/// Одна свёрстанная строка.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    /// Текст строки: пробелы между словами сохранены, висячий пробел в конце
    /// отброшен, табуляции заменены пробелами.
    pub text: String,
    /// Начало строки по горизонтали, уже с учётом выравнивания.
    pub x: f32,
    /// Базовая линия.
    pub baseline: f32,
    /// Естественная ширина строки, без растяжки по формату.
    pub width: f32,
    /// Куски строки между растяжимыми пробелами. Склеенные подряд, дают
    /// [`TextLine::text`]; между ними по формату добавляется `word_spacing`.
    pub runs: Vec<String>,
    /// Добавка к каждому промежутку между `runs`, пункты. Не ноль только у
    /// строк по формату.
    pub word_spacing: f32,
    /// Абзац идёт справа налево: строку рисует `show_in` с этим направлением.
    pub rtl: bool,
}

/// Итог вёрстки одной рамки.
#[derive(Debug, Clone, PartialEq)]
pub struct BlockLayout {
    pub lines: Vec<TextLine>,
    /// Сколько байтов исходного текста легло в рамку.
    pub consumed: usize,
    /// Не поместившийся хвост — начинается ровно с первого слова строки,
    /// которой не хватило места. `None`, если влезло всё.
    pub remainder: Option<String>,
}

// ---------------------------------------------------------------------------
// Разбор на куски
// ---------------------------------------------------------------------------

/// Знак, перед которым рвать слово нельзя: он рисуется поверх предыдущего.
/// Разорвать «й», записанное двумя кодами, значит унести кратку на другую
/// строку.
fn joins_previous(ch: char) -> bool {
    matches!(ch,
        '\u{0300}'..='\u{036F}'
        | '\u{1AB0}'..='\u{1AFF}'
        | '\u{20D0}'..='\u{20FF}'
        | '\u{FE00}'..='\u{FE0F}'
        | '\u{FE20}'..='\u{FE2F}'
        | '\u{200D}')
}

/// Абзацы — байтовые диапазоны между переводами строки. `\r\n` и одинокий
/// `\r` — тоже перевод: текст приходит и из буфера обмена Windows.
fn paragraphs(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => {
                out.push((start, i));
                i += 1;
                start = i;
            }
            b'\r' => {
                out.push((start, i));
                i += if bytes.get(i + 1) == Some(&b'\n') { 2 } else { 1 };
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push((start, text.len()));
    out
}

/// Слово шире рамки режется по знакам — так делает Word. Иначе оно встало бы
/// на свою строку и вылезло за рамку, а за рамкой его обрежет край листа.
///
/// Куски — из [`textfont::wrap_pieces`]: в тексте с пробелами это слово с
/// пробелами за ним, у иероглифов — один знак. Ведущие пробелы (отступ,
/// набранный пробелами) — кусок с пустым словом: Word их тоже сохраняет.
fn split_overlong(
    text: &str,
    pieces: Vec<WrapPiece>,
    font: &impl FontMetrics,
    size: f32,
    width: f32,
) -> Vec<WrapPiece> {
    let mut out = Vec::with_capacity(pieces.len());
    for piece in pieces {
        if piece.width <= width + EPSILON {
            out.push(piece);
            continue;
        }
        let word = &text[piece.start..piece.end];
        let mut chunk_start = piece.start;
        let mut chunk_width = 0.0f32;
        let mut chars = word.char_indices().peekable();
        while let Some((offset, ch)) = chars.next() {
            let at = piece.start + offset;
            // Знак вместе со всеми «прилипшими» к нему.
            let mut cluster_end = at + ch.len_utf8();
            while let Some(&(next_offset, next)) = chars.peek() {
                if !joins_previous(next) {
                    break;
                }
                cluster_end = piece.start + next_offset + next.len_utf8();
                chars.next();
            }
            let cluster = font.text_width(&text[at..cluster_end], size);
            // В строке всегда хотя бы один знак: рамка уже одной буквы — не
            // повод терять текст.
            if at > chunk_start && chunk_width + cluster > width + EPSILON {
                out.push(WrapPiece {
                    start: chunk_start,
                    end: at,
                    gap_end: at,
                    width: chunk_width,
                    gap: 0.0,
                });
                chunk_start = at;
                chunk_width = 0.0;
            }
            chunk_width += cluster;
        }
        out.push(WrapPiece {
            start: chunk_start,
            end: piece.end,
            gap_end: piece.gap_end,
            width: chunk_width,
            gap: piece.gap,
        });
    }
    out
}

/// Пробелы строки, как они будут нарисованы.
fn spaces(text: &str) -> String {
    " ".repeat(text.chars().count())
}

// ---------------------------------------------------------------------------
// Вёрстка
// ---------------------------------------------------------------------------

/// Строка до выравнивания: байтовое начало и куски.
struct Draft {
    start: usize,
    text: String,
    width: f32,
    runs: Vec<String>,
    ends_paragraph: bool,
    rtl: bool,
}

/// `paragraph` — текст абзаца, из которого нарезаны куски `line`; `offset` —
/// где абзац начинается во всём тексте.
fn draft(paragraph: &str, offset: usize, line: &[WrapPiece], ends_paragraph: bool, rtl: bool) -> Draft {
    if line.is_empty() {
        // Пустой абзац — пустая строка: осознанный отступ между абзацами.
        return Draft {
            start: offset,
            text: String::new(),
            width: 0.0,
            runs: Vec::new(),
            ends_paragraph,
            rtl,
        };
    }
    let mut body = String::new();
    let mut runs: Vec<String> = vec![String::new()];
    for (index, piece) in line.iter().enumerate() {
        let word = &paragraph[piece.start..piece.end];
        body.push_str(word);
        runs.last_mut().expect("прогон заведён выше").push_str(word);
        let is_last = index + 1 == line.len();
        if !is_last && piece.gap_end > piece.end {
            let gap = spaces(&paragraph[piece.end..piece.gap_end]);
            body.push_str(&gap);
            runs.last_mut().expect("прогон заведён выше").push_str(&gap);
            // Растяжимый промежуток — только после настоящего слова: ведущий
            // отступ абзаца растягивать незачем.
            if piece.end > piece.start {
                runs.push(String::new());
            }
        }
    }
    runs.retain(|run| !run.is_empty());
    Draft {
        start: offset + line[0].start,
        text: body,
        // Та же сумма, по которой строку принял перенос: строка, признанная
        // влезающей, не может оказаться шире рамки на округлении.
        width: WrapPiece::line_width(line),
        runs,
        ends_paragraph,
        rtl,
    }
}

/// Верстает текст в рамку.
///
/// * `bounding_box` — рамка в системе с осью Y вверх (как в PDF);
/// * `line_height` — шаг строк в пунктах: `1,2 × кегль` — обычный «одинарный»
///   интервал текстовых редакторов.
///
/// Явные переводы строки — границы абзацев, пустая строка — пустой абзац. Что
/// не влезло по высоте, уходит в [`BlockLayout::remainder`] начиная ровно с
/// первого слова строки, которой не хватило места: сверстав остаток в
/// следующую рамку, получим тот же текст без потерь и повторов.
pub fn layout_text_block(
    text: &str,
    font: &impl FontMetrics,
    font_size: f32,
    bounding_box: Rect,
    line_height: f32,
    align: TextAlign,
) -> AppResult<BlockLayout> {
    if !(font_size.is_finite() && font_size > 0.0) {
        return Err(AppError::msg(format!("Кегль должен быть положительным, а не {font_size}")));
    }
    if !(line_height.is_finite() && line_height > 0.0) {
        return Err(AppError::msg(format!(
            "Межстрочный интервал должен быть положительным, а не {line_height}"
        )));
    }
    let width = bounding_box.width();
    let height = bounding_box.height();
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return Err(AppError::msg("Рамка для текста пустая: у неё нет ширины или высоты"));
    }

    let capacity = ((height + EPSILON) / line_height).floor() as usize;
    let ascent = font.ascent(font_size);
    let descent = font.descent(font_size);
    // Полуинтерлиньяж: содержимое шрифта стоит посередине полосы строки.
    let half_leading = (line_height - (ascent - descent)) / 2.0;

    let mut drafts: Vec<Draft> = Vec::new();
    // Строк нужно на одну больше, чем влезает: первая лишняя и говорит, с
    // какого байта начинается остаток.
    'paragraphs: for (start, end) in paragraphs(text) {
        let paragraph = &text[start..end];
        let rtl = textfont::is_rtl(paragraph);
        let pieces = textfont::wrap_pieces(paragraph, |piece| font.text_width(piece, font_size));
        let pieces = split_overlong(paragraph, pieces, font, font_size, width);
        if pieces.is_empty() {
            drafts.push(draft(paragraph, start, &[], true, rtl));
        } else {
            let lines = textfont::first_fit(pieces.len(), |line| {
                WrapPiece::line_width(&pieces[line]) <= width + EPSILON
            });
            let count = lines.len();
            for (index, line) in lines.into_iter().enumerate() {
                drafts.push(draft(paragraph, start, &pieces[line], index + 1 == count, rtl));
                if drafts.len() > capacity {
                    break 'paragraphs;
                }
            }
        }
        if drafts.len() > capacity {
            break;
        }
    }

    let (placed, consumed, remainder) = if drafts.len() > capacity {
        let cut = drafts[capacity].start;
        let rest = &text[cut..];
        let remainder = (!rest.trim().is_empty()).then(|| rest.to_string());
        drafts.truncate(capacity);
        (drafts, cut, remainder)
    } else {
        (drafts, text.len(), None)
    };

    let lines = placed
        .into_iter()
        .enumerate()
        .map(|(index, draft)| {
            let slack = (width - draft.width).max(0.0);
            let align = align.for_direction(draft.rtl);
            let justify = align == TextAlign::Justify && !draft.ends_paragraph && draft.runs.len() > 1;
            let x = match align {
                TextAlign::Left | TextAlign::Justify => bounding_box.x0,
                TextAlign::Center => bounding_box.x0 + slack / 2.0,
                TextAlign::Right => bounding_box.x0 + slack,
            };
            TextLine {
                x,
                baseline: bounding_box.y1 - index as f32 * line_height - half_leading - ascent,
                width: draft.width,
                word_spacing: if justify {
                    slack / (draft.runs.len() - 1) as f32
                } else {
                    0.0
                },
                text: draft.text,
                runs: draft.runs,
                rtl: draft.rtl,
            }
        })
        .collect();

    Ok(BlockLayout {
        lines,
        consumed,
        remainder,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Моноширинные метрики: каждый знак, включая пробел, — полкегля.
    /// Выносные элементы — 0,8 и −0,2 кегля, то есть ровно кегль на всё.
    struct Mono;

    impl FontMetrics for Mono {
        fn text_width(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * 0.5 * size
        }
        fn ascent(&self, size: f32) -> f32 {
            0.8 * size
        }
        fn descent(&self, size: f32) -> f32 {
            -0.2 * size
        }
    }

    const SIZE: f32 = 10.0;

    /// Рамка шириной `chars` знаков по 5 пт и высотой `lines` строк по 12 пт.
    fn frame(chars: usize, lines: usize) -> Rect {
        Rect::new(100.0, 500.0, 100.0 + chars as f32 * 5.0, 500.0 + lines as f32 * 12.0)
    }

    fn texts(layout: &BlockLayout) -> Vec<&str> {
        layout.lines.iter().map(|line| line.text.as_str()).collect()
    }

    fn lay(text: &str, chars: usize, lines: usize, align: TextAlign) -> BlockLayout {
        layout_text_block(text, &Mono, SIZE, frame(chars, lines), 12.0, align).expect("вёрстка")
    }

    #[test]
    fn words_go_to_the_line_while_they_fit() {
        // Рамка в 11 знаков: «одно два» — 8, с « три» было бы 12.
        let layout = lay("одно два три четыре", 11, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["одно два", "три четыре"]);
        assert_eq!(layout.remainder, None);
        assert_eq!(layout.consumed, "одно два три четыре".len());
    }

    #[test]
    fn a_trailing_space_does_not_count_against_the_width() {
        // «одно два» — ровно 8 знаков; висячий пробел после «два» не мешает.
        let layout = lay("одно два три", 8, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["одно два", "три"]);
    }

    #[test]
    fn the_first_baseline_sits_in_the_middle_of_its_strip() {
        // Полоса 12 пт, содержимое шрифта 10 пт: по пункту сверху и снизу.
        // Базовая линия — верх рамки минус пункт минус подъём 8 пт.
        let layout = lay("а\nб", 10, 5, TextAlign::Left);
        let top = frame(10, 5).y1;
        assert!((layout.lines[0].baseline - (top - 1.0 - 8.0)).abs() < 1e-4);
        assert!((layout.lines[0].baseline - layout.lines[1].baseline - 12.0).abs() < 1e-4);
        assert_eq!(layout.lines[0].x, 100.0);
    }

    #[test]
    fn explicit_breaks_and_blank_lines_survive() {
        let layout = lay("первый\n\nвторой\r\nтретий", 20, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["первый", "", "второй", "третий"]);
    }

    #[test]
    fn an_overlong_word_is_cut_to_the_width_of_the_frame() {
        // Слово в 12 знаков в рамке шириной 5: 5 + 5 + 2.
        let layout = lay("длинноеслово да", 5, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["длинн", "оесло", "во да"]);
        assert!(layout.lines.iter().all(|line| line.width <= 25.0 + EPSILON));
    }

    #[test]
    fn a_combining_mark_stays_with_its_letter() {
        // «и» + кратка (U+0306): рвать между ними нельзя.
        let word = "аби\u{0306}";
        let layout = lay(word, 3, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["аб", "и\u{0306}"]);
    }

    #[test]
    fn a_non_breaking_space_keeps_words_together() {
        let layout = lay("xx 10\u{00A0}кг", 6, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["xx", "10\u{00A0}кг"]);
    }

    #[test]
    fn hieroglyphs_break_between_characters() {
        // Пробелов нет вовсе, а переносить можно после каждого знака.
        let layout = lay("一二三四五六", 3, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["一二三", "四五六"]);
    }

    #[test]
    fn a_right_to_left_paragraph_starts_at_the_right_edge() {
        // Тринадцать знаков по 5 пт в рамке шириной 100: «влево» для арабского
        // абзаца — к правому краю, а по формату он не растягивается.
        for align in [TextAlign::Left, TextAlign::Justify] {
            let layout = lay("مرحبا بالعالم", 20, 5, align);
            let line = &layout.lines[0];
            assert!(line.rtl);
            assert!((line.x - 135.0).abs() < 1e-4, "{align:?}: {line:?}");
            assert_eq!(line.word_spacing, 0.0);
        }
        // Явное «по центру» остаётся по центру.
        let centred = lay("مرحبا بالعالم", 20, 5, TextAlign::Center);
        assert!((centred.lines[0].x - 117.5).abs() < 1e-4);
        assert!(!lay("abc", 20, 5, TextAlign::Left).lines[0].rtl);
    }

    #[test]
    fn tabs_are_drawn_as_spaces() {
        let layout = lay("а\tб", 10, 10, TextAlign::Left);
        assert_eq!(texts(&layout), ["а б"]);
    }

    #[test]
    fn what_does_not_fit_goes_to_the_remainder_from_the_exact_word() {
        let text = "раз два три четыре пять шесть";
        // Рамка 9 знаков, 2 строки: «раз два», «три», дальше не влезло.
        let layout = lay(text, 9, 2, TextAlign::Left);
        assert_eq!(texts(&layout), ["раз два", "три"]);
        assert_eq!(layout.remainder.as_deref(), Some("четыре пять шесть"));
        assert_eq!(&text[layout.consumed..], "четыре пять шесть");
    }

    #[test]
    fn a_remainder_starting_a_new_paragraph_keeps_the_paragraphs() {
        let text = "раз\nдва\nтри\n\nчетыре";
        let layout = lay(text, 10, 2, TextAlign::Left);
        assert_eq!(texts(&layout), ["раз", "два"]);
        assert_eq!(layout.remainder.as_deref(), Some("три\n\nчетыре"));
    }

    /// Главное свойство разбиения на страницы: остаток, сверстанный дальше,
    /// даёт тот же текст — без потерянных и повторённых слов. Проверяем на
    /// всех сочетаниях ширины и высоты рамки.
    #[test]
    fn paging_loses_and_repeats_nothing() {
        let text = "Съешь же ещё этих мягких французских булок, да выпей чаю.\n\n\
                    Широкая электрификация южных губерний даст мощный толчок подъёму \
                    сельского хозяйства. Сверхдлинноесловобезпробелов тоже.";
        let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join("");
        for chars in 3..30 {
            for lines in 1..6 {
                let mut rest = text.to_string();
                let mut collected = String::new();
                for _ in 0..500 {
                    let layout = lay(&rest, chars, lines, TextAlign::Justify);
                    assert!(!layout.lines.is_empty(), "рамка {chars}×{lines} ничего не взяла");
                    for line in &layout.lines {
                        assert!(line.width <= chars as f32 * 5.0 + EPSILON, "{chars}×{lines}: {line:?}");
                        collected.push_str(&line.text);
                        collected.push(' ');
                    }
                    match layout.remainder {
                        Some(next) => rest = next,
                        None => break,
                    }
                }
                assert_eq!(words(&collected), words(text), "рамка {chars}×{lines}");
            }
        }
    }

    #[test]
    fn centre_and_right_alignment_use_the_real_line_width() {
        // Рамка 10 знаков = 50 пт; «аб» — 10 пт.
        let centre = lay("аб", 10, 1, TextAlign::Center);
        assert!((centre.lines[0].x - 120.0).abs() < 1e-4);
        let right = lay("аб", 10, 1, TextAlign::Right);
        assert!((right.lines[0].x - 140.0).abs() < 1e-4);
    }

    #[test]
    fn justified_lines_fill_the_frame_except_the_last_one() {
        // «аа бб вв гг» в рамке 9 знаков: «аа бб вв» (8) и «гг».
        let layout = lay("аа бб вв гг", 9, 5, TextAlign::Justify);
        let first = &layout.lines[0];
        assert_eq!(first.runs, ["аа ", "бб ", "вв"]);
        // Не хватает одного знака, 5 пт, на два промежутка.
        assert!((first.word_spacing - 2.5).abs() < 1e-4);
        let filled = first.width + first.word_spacing * (first.runs.len() - 1) as f32;
        assert!((filled - 45.0).abs() < 1e-4);
        assert_eq!(layout.lines[1].word_spacing, 0.0, "последняя строка абзаца не растягивается");
    }

    #[test]
    fn a_frame_lower_than_one_line_takes_nothing() {
        let layout = layout_text_block("слово", &Mono, SIZE, frame(10, 1), 20.0, TextAlign::Left)
            .expect("вёрстка");
        assert!(layout.lines.is_empty());
        assert_eq!(layout.remainder.as_deref(), Some("слово"));
        assert_eq!(layout.consumed, 0);
    }

    #[test]
    fn nonsense_input_is_an_error_and_not_a_panic() {
        let rect = frame(10, 10);
        for (size, leading) in [(0.0, 12.0), (f32::NAN, 12.0), (10.0, -1.0), (10.0, f32::INFINITY)] {
            assert!(layout_text_block("текст", &Mono, size, rect, leading, TextAlign::Left).is_err());
        }
        let flat = Rect::new(0.0, 0.0, 100.0, 0.0);
        assert!(layout_text_block("текст", &Mono, SIZE, flat, 12.0, TextAlign::Left).is_err());
        // Пустой текст — не ошибка, просто ничего.
        let empty = lay("", 10, 10, TextAlign::Left);
        assert_eq!(empty.remainder, None);
    }

    /// Настоящий шрифт: каждая строка не шире рамки по той ширине, которую
    /// посчитает просмотрщик.
    #[test]
    fn lines_set_in_a_real_font_fit_the_frame() {
        let font = TextFont::load(crate::textfont::FontFamily::Sans);
        let text = "Широкая электрификация южных губерний даст мощный толчок подъёму сельского хозяйства.";
        let rect = Rect::new(72.0, 600.0, 250.0, 700.0);
        let layout = layout_text_block(text, &font, 11.0, rect, 13.2, TextAlign::Left).expect("вёрстка");
        assert!(layout.lines.len() > 1);
        for line in &layout.lines {
            let drawn = measure_text_width(&line.text, &font, 11.0);
            assert!(drawn <= rect.width() + EPSILON, "{drawn} > {}: «{}»", rect.width(), line.text);
            assert!((drawn - line.width).abs() < 0.01, "ширина по кускам и целиком разошлась");
        }
    }
}
