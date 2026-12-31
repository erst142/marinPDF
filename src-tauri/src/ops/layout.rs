//! Разбор вёрстки страницы: символы → слова → строки → абзацы.
//!
//! Нужен переводчику: чтобы положить перевод на место оригинала, надо сначала
//! понять, где у оригинала границы абзаца, каким он набран кеглем и с каким
//! интерлиньяжем.
//!
//! ## Откуда берутся данные
//!
//! PDFium отдаёт по каждому символу его рамку, кегль, имя шрифта, начертание и
//! цвет. Готовой иерархии «блок → строка → фрагмент», как в PyMuPDF (на ней
//! построены PolyglotPDF и pdf2zh), у него нет — её мы собираем сами. Зато и
//! свободы больше: пороги задаются в долях кегля, а не в пунктах, поэтому
//! разбор одинаково работает на восьмом кегле сноски и на сорок восьмом
//! заголовка.
//!
//! ## Колонки без нейросети
//!
//! pdf2zh определяет области страницы моделью DocLayout-YOLO. Тащить в
//! настольное приложение тридцать мегабайт ONNX ради того, чтобы не склеить две
//! колонки, — плохая сделка. Колонки надёжно ловятся проще: если у двух строк
//! горизонтальные диапазоны не пересекаются, они принадлежат разным колонкам,
//! какими бы близкими ни были по вертикали.
//!
//! ## Формулы и индексы
//!
//! Приём взят у pdf2zh: символ мельче 0.79 кегля абзаца — это верхний или
//! нижний индекс, а характерные имена шрифтов (`CMMI`, `MSAM`, `rsfs`, `TeX-`)
//! выдают математику. И то и другое переводить нельзя: индексы вынимаются в
//! отдельные фрагменты и возвращаются на место как есть, а абзац с настоящей
//! формулой целиком помечается непереводимым — лучше оставить оригинал, чем
//! превратить формулу в кашу.
//!
//! ## Повёрнутый текст
//!
//! Альбомный лист нередко устроен так: `/Rotate 90`, а содержимое развёрнуто
//! встречным `cm`, и строка в собственных координатах страницы идёт вдоль оси
//! Y. Таковы же подписи на полях, повёрнутые на четверть. Символы поэтому
//! делятся по направлению строки (`info::Direction`, с точностью до четверти
//! оборота), и каждая группа разбирается в **системе строки**
//! (`Direction::to_line_space`) — там её текст идёт слева направо, и правила
//! про строки, колонки и красную строку работают без единой поправки. Рамка
//! абзаца возвращается в собственные координаты страницы; базовая линия и
//! выравнивание остаются в системе строки — их ждёт вписывание перевода.
//!
//! Косой текст — штамп «КОПИЯ» по диагонали — по-прежнему пропускается: ни по
//! одной оси его строку не собрать.

use pdfium_render::prelude::*;

use crate::editor::layout::TextAlign;
use crate::editor::ViewRect;
use crate::error::AppResult;
use crate::ops::info::Direction;
use crate::ops::layout_ai::AiKind;
use crate::ops::regions::{self, Region};
use crate::ops::{columns, info, Rgb};
use crate::pdfdoc::Rect;
use crate::textfont::FontFamily;

// ---------------------------------------------------------------------------
// Результат разбора
// ---------------------------------------------------------------------------

/// Выравнивание абзаца — восстанавливается по положению строк.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Align {
    Left,
    Center,
    Right,
    Justify,
}

/// Кусок текста, который переводить нельзя: индекс, номер сноски, формула.
#[derive(Debug, Clone)]
pub struct InlineFragment {
    pub text: String,
    pub size: f32,
    /// Смещение базовой линии относительно строки: у верхнего индекса — вверх.
    pub rise: f32,
    /// Верхний индекс: знак поднят над строкой.
    pub superscript: bool,
    /// Нижний индекс: знак опущен под строку.
    pub subscript: bool,
    /// Настоящая математика, а не просто мелкий шрифт.
    pub formula: bool,
    /// Начертание фрагмента: им он и рисуется, а не начертанием абзаца.
    pub family: FontFamily,
    pub color: Rgb,
}

/// Абзац оригинала.
#[derive(Debug, Clone)]
pub struct TextBlock {
    pub page: u32,
    /// Границы абзаца в пунктах, в собственных координатах страницы: начало —
    /// левый нижний угол, `/Rotate` не применён. По ним снимается оригинал и
    /// размечается занятое место, поэтому они одни на всю страницу, куда бы ни
    /// шли строки абзаца.
    pub rect: Rect,
    /// Куда идут строки абзаца. Базовая линия и выравнивание считаются в
    /// системе строки ([`TextBlock::line_rect`]).
    pub direction: Direction,
    /// Текст с плейсхолдерами `{v0}`, `{v1}` на месте непереводимых фрагментов.
    pub text: String,
    pub fragments: Vec<InlineFragment>,
    pub font_size: f32,
    /// Расстояние между базовыми линиями.
    pub leading: f32,
    /// Базовая линия первой строки — от неё отсчитывается перевод. В системе
    /// строки: у обычного текста это координата Y, у строки вдоль оси Y — X
    /// с обратным знаком.
    pub first_baseline: f32,
    pub line_count: u32,
    pub family: FontFamily,
    pub color: Rgb,
    pub align: Align,
    /// Ячейка таблицы или плашка, внутри которой лежит абзац. Перевод
    /// вписывается в неё и за её края не выходит. У обычного абзаца — `None`.
    pub cell: Option<CellFrame>,
    /// Межколонники вокруг абзаца. `None` — колонок на странице нет или абзац
    /// идёт через них.
    pub column: Option<ColumnLimits>,
    /// Прогоны с начертанием или цветом, отличным от всего абзаца.
    pub styles: Vec<StyleRun>,
    /// Можно ли заменять этот абзац переводом.
    pub translatable: bool,
    /// Почему нельзя — показывается в отчёте.
    pub skip_reason: Option<&'static str>,
}

impl TextBlock {
    /// Текст без плейсхолдеров — для показа пользователю.
    pub fn plain(&self) -> String {
        let mut out = self.text.clone();
        for (index, fragment) in self.fragments.iter().enumerate() {
            out = out.replace(&format!("{{v{index}}}"), &fragment.text);
        }
        out
    }

    /// Рамка абзаца в системе его строки — там, где текст идёт слева
    /// направо, а верх букв смотрит вверх. У обычного абзаца совпадает с
    /// [`TextBlock::rect`].
    pub fn line_rect(&self) -> Rect {
        self.direction.to_line_space(self.rect)
    }
}

/// Прогон текста со своим начертанием или цветом.
///
/// Границы — в символах `TextBlock::text`, а не в байтах: переводчик меняет
/// длину строки, и байтовые смещения пришлось бы пересчитывать.
#[derive(Debug, Clone, Copy)]
pub struct StyleRun {
    pub from: usize,
    pub to: usize,
    pub family: FontFamily,
    pub color: Rgb,
}

/// Межколонники вокруг абзаца: переводу за них выходить нельзя.
///
/// Межколонник — не поле страницы: расширяться в него нельзя, даже если
/// соседняя колонка на этой строке пуста. Границы — в системе строки абзаца,
/// как и TextBlock::first_baseline. Сторона без коридора — f32::MIN или
/// f32::MAX: там предела нет.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnLimits {
    /// Левее этой координаты расширяться нельзя.
    pub min_x: f32,
    /// Правее этой координаты расширяться нельзя.
    pub max_x: f32,
}

/// Ячейка таблицы или плашка, внутри которой лежит абзац.
#[derive(Debug, Clone, Copy)]
pub struct CellFrame {
    /// Границы ячейки в собственных координатах страницы: по ним снимается
    /// оригинальный текст.
    pub rect: Rect,
    /// Фактический отступ текста от краёв ячейки — слева, справа, сверху,
    /// снизу, в системе строки абзаца.
    pub padding: [f32; 4],
}

impl CellFrame {
    /// Рамка для перевода: ячейка без отступов, в системе строки.
    pub fn content(&self, direction: Direction) -> Rect {
        let cell = direction.to_line_space(self.rect);
        Rect::new(
            cell.x0 + self.padding[0],
            cell.y0 + self.padding[3],
            cell.x1 - self.padding[1],
            cell.y1 - self.padding[2],
        )
    }
}

/// Матрица `[a b c d]`, переводящая систему строки в собственные координаты
/// страницы, — для `Tm` повёрнутого абзаца.
///
/// Обратна [`Direction::to_line_space`]: `(a, b)` — куда на странице идёт
/// строка, `(c, d)` — куда смотрит верх букв. Поворот на четверть оборота
/// переводит прямоугольник в прямоугольник, поэтому вся вёрстка считается в
/// системе строки, и только при отрисовке точка начала строки и сам текст
/// поворачиваются этой матрицей.
pub fn line_to_page(direction: Direction) -> [f32; 4] {
    match direction {
        Direction::Right => [1.0, 0.0, 0.0, 1.0],
        Direction::Up => [0.0, 1.0, -1.0, 0.0],
        Direction::Left => [-1.0, 0.0, 0.0, -1.0],
        Direction::Down => [0.0, -1.0, 1.0, 0.0],
    }
}

// ---------------------------------------------------------------------------
// Символы
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Glyph {
    ch: char,
    /// Рамка в системе строки ([`Direction::to_line_space`]).
    rect: Rect,
    /// Базовая линия — тоже в системе строки.
    baseline: f32,
    /// Куда идёт строка в собственных координатах страницы.
    direction: Direction,
    size: f32,
    font: String,
    bold: bool,
    italic: bool,
    serif: bool,
    color: Rgb,
    /// Номер в потоке символов PDFium — там они идут в порядке чтения.
    order: usize,
}

impl Glyph {
    fn is_formula_font(&self) -> bool {
        is_formula_font(&self.font)
    }
}

/// Имена шрифтов, которыми набирают математику.
///
/// Список взят из pdf2zh и проверен на журнальных вёрстках: `CMMI`/`CMSY` —
/// семейство Computer Modern из TeX, `MSAM`/`MSBM` — символы AMS, `rsfs` —
/// рукописные заглавные. Литеру `CMR` (обычный текст Computer Modern) в список
/// не включаем — иначе непереводимой окажется вся статья, набранная в LaTeX.
fn is_formula_font(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let cm_math = upper.starts_with("CM") && !upper.starts_with("CMR") && !upper.starts_with("CMSS");
    cm_math
        || upper.starts_with("MSAM")
        || upper.starts_with("MSBM")
        || upper.starts_with("RSFS")
        || upper.contains("TEX-")
        || upper.contains("MATHJAX")
        || upper.contains("MTEXTRA")
        || upper.contains("EUCLID")
        || upper.contains("SYMBOL")
}

fn to_rect(r: PdfRect) -> Rect {
    Rect::new(
        r.left().value,
        r.bottom().value,
        r.right().value,
        r.top().value,
    )
}

/// Полужирным считаем всё от 600: именно с этой отметки начинается Semibold,
/// который на странице читается как выделение.
fn is_bold_weight(weight: PdfFontWeight) -> bool {
    matches!(
        weight,
        PdfFontWeight::Weight600
            | PdfFontWeight::Weight700Bold
            | PdfFontWeight::Weight800
            | PdfFontWeight::Weight900
    ) || matches!(weight, PdfFontWeight::Custom(value) if value >= 600)
}

fn family_of(bold: bool, serif: bool, italic: bool) -> FontFamily {
    match (serif, bold, italic) {
        (true, true, true) => FontFamily::SerifBoldItalic,
        (true, true, false) => FontFamily::SerifBold,
        (true, false, true) => FontFamily::SerifItalic,
        (true, false, false) => FontFamily::Serif,
        (false, true, true) => FontFamily::SansBoldItalic,
        (false, true, false) => FontFamily::SansBold,
        (false, false, true) => FontFamily::SansItalic,
        (false, false, false) => FontFamily::Sans,
    }
}

/// Семейство шрифта знака. Моноширинные узнаются по имени — у PDFium такого
/// признака нет, а остальные — по признакам, которые он отдаёт.
fn family_of_glyph(glyph: &Glyph) -> FontFamily {
    let name = glyph.font.to_ascii_lowercase();
    if name.contains("mono") || name.contains("courier") || name.contains("consol") {
        return FontFamily::parse(&name);
    }
    family_of(glyph.bold, glyph.serif, glyph.italic)
}

pub(crate) fn same_color(a: Rgb, b: Rgb) -> bool {
    (a.r - b.r).abs() < 0.02 && (a.g - b.g).abs() < 0.02 && (a.b - b.b).abs() < 0.02
}

/// Начертание и цвет, которые встречаются в абзаце чаще всего.
///
/// Первый знак на это не годится: абзац может начинаться с полужирной метки
/// или с подписи, а в тёмной ячейке таблицы текст белый — и брать его надо
/// у большинства знаков, а не у первого.
fn dominant_style(lines: &[&Line]) -> (FontFamily, Rgb) {
    let key = |glyph: &Glyph| {
        (
            family_of_glyph(glyph),
            [
                (glyph.color.r * 255.0).round() as u8,
                (glyph.color.g * 255.0).round() as u8,
                (glyph.color.b * 255.0).round() as u8,
            ],
        )
    };
    let mut counts: Vec<((FontFamily, [u8; 3]), usize)> = Vec::new();
    for line in lines {
        for glyph in &line.glyphs {
            if glyph.ch.is_whitespace() {
                continue;
            }
            let style = key(glyph);
            match counts.iter_mut().find(|(known, _)| *known == style) {
                Some((_, count)) => *count += 1,
                None => counts.push((style, 1)),
            }
        }
    }
    // Устойчивая сортировка: при равенстве остаётся тот, кто встретился первым.
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    match counts.first() {
        Some((style, _)) => (
            style.0,
            Rgb {
                r: style.1[0] as f32 / 255.0,
                g: style.1[1] as f32 / 255.0,
                b: style.1[2] as f32 / 255.0,
            },
        ),
        None => (FontFamily::Sans, Rgb::default()),
    }
}

/// Насколько строка может отойти от оси, чтобы перевод ещё лёг на её место.
///
/// Градус, как и прежде: текст, повёрнутый на четверть, ставится поворотом
/// на четверть, а штамп «КОПИЯ» по диагонали вписывать некуда — ни одна ось
/// его строку не соберёт.
const SQUARE_TOLERANCE: f32 = 1.0;

/// Направление символа и высота его буквы — или `None`, если он косой.
///
/// Направление — по матрице символа и знаку кегля (`Direction::of_glyph`):
/// отрицательный кегль переворачивает глиф на пол-оборота, а матрица PDFium
/// его не содержит. Прежний отбор по `angle_degrees` смотрел на ту же матрицу
/// без кегля и такой текст считал обычным.
fn glyph_direction(ch: &PdfPageTextChar) -> Option<(Direction, f32)> {
    let size = ch.unscaled_font_size().value;
    let Ok(m) = ch.matrix() else {
        // Матрицы нет — остаётся прежний признак: угол без кегля.
        let oblique = ch.angle_degrees().map(|a| a.abs() > SQUARE_TOLERANCE).unwrap_or(false);
        return (!oblique).then(|| (Direction::Right, ch.scaled_font_size().value.abs()));
    };
    let direction = Direction::of_glyph(m.a(), m.b(), m.c(), m.d(), size);
    let sign = if size < 0.0 { -1.0 } else { 1.0 };
    let angle = (m.b() * sign).atan2(m.a() * sign).to_degrees();
    let axis = match direction {
        Direction::Right => 0.0,
        Direction::Up => 90.0,
        Direction::Left => 180.0,
        Direction::Down => 270.0,
    };
    // Разность углов приводится к −180…180, иначе 359,5° и 0° разошлись бы.
    let off = (angle - axis + 540.0).rem_euclid(360.0) - 180.0;
    (off.abs() <= SQUARE_TOLERANCE).then(|| (direction, info::letter_height(direction, size, m.c(), m.d())))
}

/// Высота пробела — в направлении, взятом у соседа.
///
/// `scaled_font_size` умножает кегль на `d` матрицы, и у пробела повёрнутой
/// строки выходил ноль.
fn space_height(ch: &PdfPageTextChar, direction: Direction) -> f32 {
    match ch.matrix() {
        Ok(m) => info::letter_height(direction, ch.unscaled_font_size().value, m.c(), m.d()),
        Err(_) => ch.scaled_font_size().value.abs(),
    }
}

/// Считывает символы страницы со всеми свойствами, нужными для разбора.
///
/// Рамка и базовая линия каждого символа сразу переводятся в систему его
/// строки. Косой текст пропускается: штампы «КОПИЯ» по диагонали к абзацам не
/// относятся, а попытка вписать в них перевод только испортила бы страницу.
fn read_glyphs(page: &PdfPage) -> AppResult<Vec<Glyph>> {
    let text = page.text()?;
    let chars = text.chars();
    let mut out = Vec::with_capacity(chars.len() as usize);
    // Направление последнего знака, на который посмотрели. Косой знак
    // пропускают, но направление соседей он не отменяет: иначе пробел после
    // него потерялся бы, и слова слиплись бы.
    let mut previous = Direction::Right;

    for ch in chars.iter() {
        let Some(value) = ch.unicode_char() else {
            continue;
        };
        if value == '\r' || value == '\n' {
            continue;
        }
        // Пробел только разделяет слова, и направление у него берётся от
        // соседа, как в текстовом слое: какая матрица у пробелов, которые
        // PDFium вставляет сам, зависит от его версии.
        let measured = if value.is_whitespace() {
            Some((previous, space_height(&ch, previous)))
        } else {
            glyph_direction(&ch)
        };
        let Some((direction, size)) = measured else {
            // Косой знак пропускают, но направление у соседей он не отменяет:
            // иначе следующий за ним пробел потерялся бы.
            continue;
        };
        previous = direction;
        // Тесные границы обнимают само очко буквы — по ним точнее считается
        // кегль и положение индексов. Свободные шире на весь интерлиньяж.
        let Ok(rect) = ch.tight_bounds().or_else(|_| ch.loose_bounds()) else {
            continue;
        };
        let rect = direction.to_line_space(to_rect(rect));
        // Начало пера — точка; в системе строки её Y и есть базовая линия.
        let baseline = ch
            .origin()
            .map(|(x, y)| {
                let (x, y) = (x.value, y.value);
                direction.to_line_space(Rect::new(x, y, x, y)).y0
            })
            .unwrap_or(rect.y0);
        let color = ch
            .fill_color()
            .map(|c| Rgb {
                r: c.red() as f32 / 255.0,
                g: c.green() as f32 / 255.0,
                b: c.blue() as f32 / 255.0,
            })
            .unwrap_or_default();

        out.push(Glyph {
            ch: value,
            rect,
            baseline,
            direction,
            size,
            font: ch.font_name(),
            bold: ch.font_weight().map(is_bold_weight).unwrap_or(false),
            italic: ch.font_is_italic(),
            serif: ch.font_is_serif(),
            color,
            order: out.len(),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Строки
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Line {
    /// Символы в порядке чтения.
    glyphs: Vec<Glyph>,
    rect: Rect,
    baseline: f32,
    /// Кегль основного текста строки — медиана по символам.
    size: f32,
    /// Строка справа налево: арабская или еврейская.
    rtl: bool,
    /// Межколонники вокруг строки. `None` — строка идёт через колонки или их
    /// нет вовсе.
    column: Option<ColumnLimits>,
}

fn median(values: &mut [f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[values.len() / 2]
}

/// Базовая линия строки — медиана базовых линий её знаков, взвешенная кеглем.
///
/// Крупные знаки весят больше мелких: строка, в которую попал индекс, держит
/// базовую линию основного текста, а не индекса. Иначе подъём индекса
/// потерялся бы, а вся строка встала бы выше, чем стояла в оригинале.
fn line_baseline(glyphs: &[Glyph]) -> f32 {
    let mut pairs: Vec<(f32, f32)> = glyphs
        .iter()
        .map(|glyph| (glyph.baseline, glyph.size.max(0.1)))
        .collect();
    pairs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let half: f32 = pairs.iter().map(|(_, size)| *size).sum::<f32>() / 2.0;
    let mut sum = 0.0;
    for (baseline, size) in &pairs {
        sum += size;
        if sum >= half {
            return *baseline;
        }
    }
    pairs.last().map(|(baseline, _)| *baseline).unwrap_or(0.0)
}
/// Собирает символы в строки по базовой линии.
///
/// Порог — треть кегля: этого хватает, чтобы не разорвать строку на буквах с
/// выносными элементами, и мало, чтобы не слить строку с соседней.
#[cfg(test)]
fn group_lines(glyphs: Vec<Glyph>, direction: Direction) -> Vec<Line> {
    let mut lines = lines_of(glyphs);
    let spans: Vec<Vec<WordSpan>> = lines.iter().map(words_of).collect();
    let probe = probe_rows(&lines, &spans, direction);
    split_columns(&mut lines, direction, &spans, &probe);
    lines
}

/// Строки по базовой линии — без разрыва по колонкам. Регионам (таблицам и
/// плашкам) разрыв не нужен: их строки идут через всю ширину.
fn lines_of(mut glyphs: Vec<Glyph>) -> Vec<Line> {
    if glyphs.is_empty() {
        return Vec::new();
    }
    // Сверху вниз, слева направо. Порядок из потока содержимого доверия не
    // заслуживает: генераторы PDF нередко пишут текст вразнобой.
    glyphs.sort_by(|a, b| {
        b.baseline
            .partial_cmp(&a.baseline)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.rect
                    .x0
                    .partial_cmp(&b.rect.x0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });

    let mut lines: Vec<Line> = Vec::new();
    for glyph in glyphs {
        let tolerance = (glyph.size * 0.34).max(0.5);
        let fits = lines
            .last()
            .map(|line| (line.baseline - glyph.baseline).abs() <= tolerance)
            .unwrap_or(false);
        match (fits, lines.last_mut()) {
            (true, Some(line)) => {
                line.rect = union(line.rect, glyph.rect);
                line.glyphs.push(glyph);
            }
            _ => lines.push(Line {
                rect: glyph.rect,
                baseline: glyph.baseline,
                size: glyph.size,
                glyphs: vec![glyph],
                rtl: false,
                column: None,
            }),
        }
    }

    for line in lines.iter_mut() {
        line.glyphs.sort_by(|a, b| {
            a.rect
                .x0
                .partial_cmp(&b.rect.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        line.rtl = info::is_rtl_line(&line.glyphs.iter().map(|g| g.ch).collect::<String>());
        into_reading_order(&mut line.glyphs);
        let mut sizes: Vec<f32> = line
            .glyphs
            .iter()
            .filter(|g| !g.ch.is_whitespace())
            .map(|g| g.size)
            .collect();
        line.size = median(&mut sizes).max(0.1);
        line.baseline = line_baseline(&line.glyphs);
    }
    lines.retain(|line| line.glyphs.iter().any(|g| !g.ch.is_whitespace()));
    attach_scripts(lines)
}

/// Присоединяет надстрочные и подстрочные знаки к строке, к которой они
/// относятся.
///
/// Издатель набирает индекс отдельным объектом: кегль на 20–40 % меньше
/// основного, базовая линия смещена больше, чем на 0.2 кегля. По базовой линии
/// такая строка отделяется от текста, и индекс уезжает в собственный абзац
/// «нет слов»: переводчик его не видит, а снятие текста стирает. Присоединённый
/// индекс попадает во фрагмент с rise и уходит в перевод плейсхолдером {vN} —
/// как формула.
fn attach_scripts(lines: Vec<Line>) -> Vec<Line> {
    // Крайние кегли знаков каждой строки: кегль соседей, по которому ищется
    // основание для индекса, лежит между ними. Считаем их заранее: иначе
    // каждая пара строк меряла бы все знаки заново, и разбор страницы
    // дорожел бы квадратично.
    let mut ranges: Vec<(f32, f32)> = lines.iter().map(size_range).collect();
    let mut slots: Vec<Option<Line>> = lines.into_iter().map(Some).collect();
    for index in 0..slots.len() {
        let base_index = {
            let Some(script) = slots[index].as_ref() else {
                continue;
            };
            let mut best: Option<(usize, f32)> = None;
            for (other, base) in slots.iter().enumerate() {
                if other == index {
                    continue;
                }
                let Some(base) = base.as_ref() else {
                    continue;
                };
                // Дешёвая проверка отсекает заведомо негодные пары: основание
                // должно быть того же порядка кегля, стоять рядом по базовой
                // линии и накрывать индекс по горизонтали.
                if !may_host(base, script, ranges[other], ranges[index]) {
                    continue;
                }
                if !hosts_script(base, script) {
                    continue;
                }
                let distance = (script.baseline - base.baseline).abs();
                if best.map_or(true, |(_, best_shift)| distance < best_shift) {
                    best = Some((other, distance));
                }
            }
            best.map(|(other, _)| other)
        };
        let Some(base_index) = base_index else {
            continue;
        };
        let Some(script) = slots[index].take() else {
            continue;
        };
        let Some(base) = slots[base_index].as_mut() else {
            continue;
        };
        base.rect = union(base.rect, script.rect);
        base.glyphs.extend(script.glyphs);
        // Основание подросла: её крайние кегли изменились.
        ranges[base_index] = size_range(base);
        base.glyphs.sort_by(|a, b| {
            a.rect
                .x0
                .partial_cmp(&b.rect.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        into_reading_order(&mut base.glyphs);
    }
    slots.into_iter().flatten().collect()
}

/// Крайние кегли знаков строки: кегль соседей лежит между ними.
///
/// За основу при проверке индекса берётся медиана кеглей знаков основания
/// рядом с индексом, а та лежит между крайними кеглями строки. У строки без
/// слов берётся её общий кегль.
fn size_range(line: &Line) -> (f32, f32) {
    let mut min = f32::INFINITY;
    let mut max = f32::NEG_INFINITY;
    for glyph in line.glyphs.iter().filter(|glyph| !glyph.ch.is_whitespace()) {
        min = min.min(glyph.size);
        max = max.max(glyph.size);
    }
    if min.is_finite() {
        (min, max)
    } else {
        (line.size.max(0.1), line.size.max(0.1))
    }
}

/// Может ли строка-основание принять индекс — по дешёвым признакам.
///
/// Точная проверка [`hosts_script`] меряет кегль соседей вокруг индекса, а
/// это стоит перебора всех знаков строки-основания. Дешёвая проверка
/// отсекает заведомо негодные пары и ничего не добавляет: основание
/// принимает индекс только тогда, когда сходятся все её условия.
///
/// `base_range` и `script_range` — крайние кегли знаков основания и индекса.
fn may_host(base: &Line, script: &Line, base_range: (f32, f32), script_range: (f32, f32)) -> bool {
    let (base_min, base_max) = base_range;
    let (script_min, script_max) = script_range;
    // Индекс набирают шрифтом мельче основного: его кегль — от 0,6 до 0,8
    // кегля соседей.
    if script_max > 0.8 * base_max || script_min < 0.6 * base_min {
        return false;
    }
    // Базовая линия: индекс стоит выше или ниже своей строки, но рядом.
    let shift = (script.baseline - base.baseline).abs();
    if shift <= 0.2 * base_min || shift > 0.6 * base_max {
        return false;
    }
    // По горизонтали индекс стоит над или под своей строкой, а не в стороне.
    script.rect.x1 >= base.rect.x0 - base_max && script.rect.x0 <= base.rect.x1 + base_max
}

/// Кегль основного текста рядом с индексом — медиана кеглей знаков строки в
/// окне шириной в один кегль вокруг индекса.
///
/// У строки, склеенной из двух колонок разного кегля, медиана всей строки не
/// годится: индекс сравнивается с соседним текстом, а не со всей строкой.
fn local_size(glyphs: &[Glyph], around: Rect, fallback: f32) -> f32 {
    let reach = fallback.max(0.1);
    let mut sizes: Vec<f32> = glyphs
        .iter()
        .filter(|glyph| !glyph.ch.is_whitespace())
        .filter(|glyph| glyph.rect.x1 >= around.x0 - reach && glyph.rect.x0 <= around.x1 + reach)
        .map(|glyph| glyph.size)
        .collect();
    if sizes.is_empty() {
        return fallback.max(0.1);
    }
    median(&mut sizes).max(0.1)
}

/// Годится ли строка base принять индекс script.
fn hosts_script(base: &Line, script: &Line) -> bool {
    let size = local_size(&base.glyphs, script.rect, base.size);
    // Кегль индекса на 20–40 % меньше основного.
    let small = script
        .glyphs
        .iter()
        .filter(|glyph| !glyph.ch.is_whitespace())
        .all(|glyph| (0.6..=0.8).contains(&(glyph.size / size)));
    if !small {
        return false;
    }
    // Смещение базовой линии — больше 0.2 кегля; дальше 0.6 кегля — это уже
    // соседняя строка, а не индекс.
    let shift = (script.baseline - base.baseline).abs();
    if shift <= size * 0.2 || shift > size * 0.6 {
        return false;
    }
    // По горизонтали индекс стоит над или под своей строкой, а не в стороне.
    script.rect.x1 >= base.rect.x0 - size && script.rect.x0 <= base.rect.x1 + size
}

/// Слово строки: подряд идущие знаки без пробелов.
#[derive(Debug)]
struct WordSpan {
    /// С какого знака строка начинается.
    from: usize,
    rect: Rect,
    size: f32,
}

/// Слова строки — по пробелам между знаками.
///
/// Пробелы в потоке PDFium есть не всегда: иногда слово отделяется от
/// следующего только разрывом. Поэтому граница слова — и пробел, и разрыв
/// шире четверти кегля.
fn words_of(line: &Line) -> Vec<WordSpan> {
    let mut words: Vec<WordSpan> = Vec::new();
    let mut start = 0;
    for (index, glyph) in line.glyphs.iter().enumerate() {
        let ends = glyph.ch.is_whitespace()
            || (index > start
                && line.glyphs[index - 1].rect.x1 + line.glyphs[index].size * 0.25
                    < glyph.rect.x0);
        if ends {
            if index > start {
                words.push(span_of(&line.glyphs[start..index], start));
            }
            // Пробел — разделитель: следующее слово начинается за ним. Разрыв
            // шире четверти кегля — тоже граница слова, но текущий знак её
            // открывает, и пропустить его нельзя: иначе первый знак слова
            // выпадал из всех слов и при разрыве по колонкам уезжал в чужую
            // колонку — «Tables.» превращалось в «T» слева и «ables.» справа.
            start = if glyph.ch.is_whitespace() {
                index + 1
            } else {
                index
            };
        }
    }
    if start < line.glyphs.len() {
        words.push(span_of(&line.glyphs[start..], start));
    }
    words
}

/// Рамка и кегль набора знаков.
fn span_of(glyphs: &[Glyph], from: usize) -> WordSpan {
    let rect = glyphs
        .iter()
        .map(|glyph| glyph.rect)
        .reduce(union)
        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
    let mut sizes: Vec<f32> = glyphs.iter().map(|glyph| glyph.size).collect();
    let size = median(&mut sizes).max(0.1);
    WordSpan {
        from,
        rect,
        size,
    }
}

/// Разрывает строку по колонкам и переставляет строки по колонкам.
///
/// Две колонки на странице читаются как одна строка: слова обеих колонок
/// стоят на одной базовой линии и склеиваются. Для переводчика это значит,
/// что в абзац попадает текст двух колонок сразу, а порядок абзацев
/// перемешивается. Разрыв возвращает строки в границы колонок, перестановка
/// — порядок чтения: сначала левая колонка, потом правая.
fn split_columns(
    lines: &mut Vec<Line>,
    direction: Direction,
    spans: &[Vec<WordSpan>],
    probe: &[regions::BorderlessRow],
) -> columns::Split {
    let rows: Vec<Vec<columns::Item>> = spans
        .iter()
        .map(|words| {
            words
                .iter()
                .map(|word| columns::Item::new(word.rect, word.size))
                .collect()
        })
        .collect();
    // План колонок строится с учётом таблиц: промежуток внутри таблицы
    // межколонником не считается.
    let ids = table_ids(direction, spans, probe);
    let split = columns::plan_with_tables(&rows, &ids);
    if split.count < 2 {
        return split;
    }

    // Разрыв строк по колонкам. Вместе с частью помним номер исходной
    // строки: по нему известно, в какой полосе страницы строка живёт.
    let mut parts: Vec<(usize, Line)> = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let breaks = &split.breaks[index];
        if breaks.is_empty() {
            let column = column_limits(&split, index, line.rect);
            parts.push((index, Line { column, ..line.clone() }));
            continue;
        }
        for part in split_line(line, &spans[index], breaks) {
            let column = column_limits(&split, index, part.rect);
            parts.push((index, Line { column, ..part }));
        }
    }

    // Порядок чтения: полоса за полосой, внутри полосы — колонка за колонкой.
    // Сортировка устойчивая — внутри колонки строки остаются в прежнем
    // порядке.
    let mut keyed: Vec<(usize, usize, usize, Line)> = parts
        .into_iter()
        .map(|(index, line)| {
            let band = split.band_of(index);
            let column = split.column_at(band, line.rect.x0);
            (band, column, index, line)
        })
        .collect();
    keyed.sort_by_key(|(band, column, index, _)| (*band, *column, *index));
    *lines = keyed.into_iter().map(|(_, _, _, line)| line).collect();
    // План возвращается: по нему считается порядок чтения абзацев.
    split
}

/// Пометка таблицы у каждого слова: `0` — обычный текст, `n` — таблица `n`.
///
/// Промежуток **внутри одной таблицы** межколонником не считается: список
/// сокращений в колонке разошёлся бы на две колонки, а перевод встал бы
/// поверх коридора между ними.
///
/// Таблицы ищутся по неразбитым строкам: у ячейки таблицы текст короткий, у
/// прозы — длинные сегменты, поэтому ложных таблиц не бывает. Пометка ставится
/// по ячейкам, а не по габариту таблицы: в габарит попадает и соседняя
/// колонка страницы, а она — обычный текст.
fn table_ids(
    direction: Direction,
    spans: &[Vec<WordSpan>],
    probe: &[regions::BorderlessRow],
) -> Vec<Vec<u32>> {
    let mut ids: Vec<Vec<u32>> = spans
        .iter()
        .map(|words| vec![0u32; words.len()])
        .collect();
    for (index, table) in regions::grid_tables(probe).iter().enumerate() {
        for cell in &table.cells {
            let rect = direction.to_line_space(cell.rect);
            for (line_index, words) in spans.iter().enumerate() {
                for (word_index, word) in words.iter().enumerate() {
                    let x = (word.rect.x0 + word.rect.x1) / 2.0;
                    let y = (word.rect.y0 + word.rect.y1) / 2.0;
                    if x >= rect.x0 && x <= rect.x1 && y >= rect.y0 && y <= rect.y1 {
                        ids[line_index][word_index] = index as u32 + 1;
                    }
                }
            }
        }
    }
    ids
}

/// Запас, который перевод не может занять в межколоннике.
const GUTTER_INSET: f32 = 2.0;

/// Межколонники вокруг строки: правый — слева, левый — справа.
///
/// Через коридор целиком идёт строка во всю ширину — заголовок, таблица:
/// пределов у неё нет. Строка, задевающая коридор краем, остаётся в своей
/// колонке: предел не даст ей вырасти в коридор, а рамка и так уже у края.
/// Раньше такая строка теряла пределы — и вместе с ней весь абзац, потому что
/// абзац берёт пределы всех своих строк.
fn column_limits(split: &columns::Split, row: usize, rect: Rect) -> Option<ColumnLimits> {
    let mut limits = ColumnLimits {
        min_x: f32::MIN,
        max_x: f32::MAX,
    };
    let mut found = false;
    for gutter in split.gutters_of(split.band_of(row)) {
        if rect.x0 < gutter.x0 && rect.x1 > gutter.x1 {
            return None;
        }
        // Сторона коридора — по середине строки: строка, начавшаяся в колонке,
        // в коридор не переходит, даже если её последнее слово в него залезло.
        if (rect.x0 + rect.x1) / 2.0 < gutter.center {
            limits.max_x = limits.max_x.min(gutter.x0 - GUTTER_INSET);
        } else {
            limits.min_x = limits.min_x.max(gutter.x1 + GUTTER_INSET);
        }
        found = true;
    }
    found.then_some(limits)
}

/// Делит строку на части по границам слов.
fn split_line(line: &Line, words: &[WordSpan], breaks: &[usize]) -> Vec<Line> {
    let mut parts = Vec::new();
    let mut start = 0;
    for &at in breaks {
        if at > start {
            parts.push(part_of(line, words, start, at));
        }
        start = at;
    }
    if start < words.len() {
        parts.push(part_of(line, words, start, words.len()));
    }
    parts
}

/// Часть строки — по словам с `from` по `to` (не включительно).
fn part_of(line: &Line, words: &[WordSpan], from: usize, to: usize) -> Line {
    let first = words[from].from;
    // Пробелы между последним словом части и следующим остаются в части:
    // так текст не теряет разделитель.
    let last = if to < words.len() {
        words[to].from
    } else {
        line.glyphs.len()
    };
    let glyphs: Vec<Glyph> = line.glyphs[first..last].to_vec();
    let rect = glyphs
        .iter()
        .map(|glyph| glyph.rect)
        .reduce(union)
        .unwrap_or(line.rect);
    let mut sizes: Vec<f32> = glyphs
        .iter()
        .filter(|glyph| !glyph.ch.is_whitespace())
        .map(|glyph| glyph.size)
        .collect();
    Line {
        glyphs,
        rect,
        baseline: line.baseline,
        size: median(&mut sizes).max(0.1),
        rtl: line.rtl,
        column: None,
    }
}

/// Переставляет символы строки, стоящие слева направо, в порядок чтения.
///
/// Строку без арабских и еврейских букв не трогает. В остальных порядок
/// решает `info::reading_order` — по положению на странице, а не по потоку:
/// генераторы PDF пишут текст вразнобой.
///
/// Но порядок внутри кластера — буквы с огласовками и обеих букв лигатуры —
/// по рамкам не восстановить: огласовка стоит над буквой, а «لا» — один глиф
/// на две буквы с одной рамкой. Его берём из потока, где PDFium отдаёт буквы
/// в порядке чтения, — кроме букв одного глифа, которые он разворачивает и
/// которые возвращает на место `info::restore_ligatures`. На странице
/// кластеры расставляются целиком.
fn into_reading_order(glyphs: &mut Vec<Glyph>) {
    if !glyphs.iter().any(|g| info::is_rtl_letter(g.ch)) {
        return;
    }
    let mut stream = std::mem::take(glyphs);
    stream.sort_by_key(|g| g.order);
    // Буквы лигатуры PDFium отдаёт задом наперёд (`info::restore_ligatures`).
    info::restore_ligatures(
        &mut stream,
        |a, b| b.order == a.order + 1 && info::same_box(a.rect, b.rect),
        |g| g.ch,
    );

    let mut clusters: Vec<Vec<Glyph>> = Vec::new();
    for glyph in stream {
        let attached = clusters.last().and_then(|c| c.last()).is_some_and(|last| {
            unicode_bidi::bidi_class(glyph.ch) == unicode_bidi::BidiClass::NSM
                || info::same_box(last.rect, glyph.rect)
        });
        match clusters.last_mut() {
            Some(cluster) if attached => cluster.push(glyph),
            _ => clusters.push(vec![glyph]),
        }
    }
    clusters.sort_by(|a, b| {
        a[0].rect
            .x0
            .partial_cmp(&b[0].rect.x0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let texts: Vec<String> = clusters
        .iter()
        .map(|cluster| cluster.iter().map(|g| g.ch).collect())
        .collect();
    let pieces: Vec<&str> = texts.iter().map(String::as_str).collect();
    let order = info::reading_order(&pieces, "");
    let mut slots: Vec<Option<Vec<Glyph>>> = clusters.into_iter().map(Some).collect();
    *glyphs = order
        .into_iter()
        .filter_map(|i| slots[i].take())
        .flatten()
        .collect();
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect::new(
        a.x0.min(b.x0),
        a.y0.min(b.y0),
        a.x1.max(b.x1),
        a.y1.max(b.y1),
    )
}

/// Насколько могут разойтись пределы колонки у строк одной колонки, пункты.
///
/// Пределы считаются по коридору, и у строк одной колонки они совпадают;
/// расхождение в пару пунктов — погрешность. Строка, идущая через колонки,
/// пределов не имеет вовсе и с колонкой не совпадает.
const COLUMN_DRIFT: f32 = 4.0;

/// Одни ли колонки у двух строк.
fn same_column(previous: &Line, current: &Line) -> bool {
    match (previous.column, current.column) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            (a.min_x - b.min_x).abs() <= COLUMN_DRIFT
                && (a.max_x - b.max_x).abs() <= COLUMN_DRIFT
        }
        _ => false,
    }
}

/// Доля перекрытия горизонтальных диапазонов — по ней различаются колонки.
fn horizontal_overlap(a: Rect, b: Rect) -> f32 {
    let left = a.x0.max(b.x0);
    let right = a.x1.min(b.x1);
    let shared = (right - left).max(0.0);
    let smallest = a.width().min(b.width()).max(0.01);
    shared / smallest
}

// ---------------------------------------------------------------------------
// Абзацы
// ---------------------------------------------------------------------------

/// Кончается ли строка дефисом: слово перенесено по слогам.
///
/// Дефис здесь и обычный, и мягкий, и неразрывный: в файле это могут быть
/// разные знаки, а смысл у них один — слово разрезано.
pub(crate) fn hyphenated<'a, I>(chars: I) -> bool
where
    I: DoubleEndedIterator<Item = &'a char>,
{
    chars
        .rev()
        .find(|ch| !ch.is_whitespace())
        .is_some_and(|ch| matches!(ch, '-' | '\u{00AD}' | '\u{2010}' | '\u{2011}'))
}

/// Начинается ли строка со строчной буквы: продолжение разрезанного слова.
pub(crate) fn starts_lowercase<'a, I>(chars: I) -> bool
where
    I: IntoIterator<Item = &'a char>,
{
    chars
        .into_iter()
        .find(|ch| !ch.is_whitespace())
        .is_some_and(|ch| ch.is_lowercase())
}

/// Продолжает ли абзац перенос по слогам.
///
/// Строка, кончающаяся дефисом, и следующая, начатая со строчной буквы, —
/// одно разрезанное слово, и абзац продолжается. Одного дефиса мало: строка
/// может кончаться и тире. Одной строчной мало: новый абзац может
/// начинаться со строчной буквы. Вместе признак надёжен.
///
/// Так же поступают Tesseract, MuPDF и PDFBox: перенос по слогам абзац не
/// заканчивает. Без этого правила абзац рвался на каждом переносе — там,
/// где строки не выключены по формату и короткая строка не значит конца.
pub(crate) fn hyphen_continues<'a, I, J>(previous: I, current: J) -> bool
where
    I: DoubleEndedIterator<Item = &'a char>,
    J: IntoIterator<Item = &'a char>,
{
    hyphenated(previous) && starts_lowercase(current)
}

/// Признаки, по которым строка продолжает тот же абзац.
///
/// `block_left` и `block_right` — края уже собранной части абзаца. Строка
/// справа налево начинается у правого края и кончается у левого, и правила
/// про конец абзаца и красную строку для неё зеркальны.
fn continues_paragraph(previous: &Line, current: &Line, block_left: f32, block_right: f32) -> bool {
    let size = previous.size.max(current.size);
    let gap = previous.baseline - current.baseline;

    // Строка выше предыдущей или на той же базовой линии — это уже другая
    // колонка или другой блок.
    if gap <= size * 0.4 {
        return false;
    }
    // Пустая строка между абзацами: интервал заметно больше обычного.
    if gap > size * 2.0 {
        return false;
    }
    // Смена кегля — почти всегда смена роли текста (заголовок, подпись).
    if (previous.size - current.size).abs() / size > 0.05 {
        return false;
    }
    // Разные колонки: строки из них не принадлежат одному абзацу. Одной
    // проверки пересечения диапазонов мало: широкая строка (заголовок, подпись)
    // перекрывает соседнюю колонку, и абзац склеивал текст двух колонок в
    // один — перевод вставал на всю ширину страницы.
    if !same_column(previous, current) {
        return false;
    }
    // Колонки: диапазоны по горизонтали не пересекаются.
    if horizontal_overlap(previous.rect, current.rect) < 0.3 {
        return false;
    }
    // Предыдущая строка кончилась заметно раньше края — значит, это был конец
    // абзаца. Классическое правило, работающее и на выключке по формату, и на
    // выключке к началу строки.
    let ended_early = if previous.rtl {
        previous.rect.x0 > block_left + size * 2.0
    } else {
        previous.rect.x1 < block_right - size * 2.0
    };
    // Перенос по слогам: короткая строка — не конец абзаца, слово разрезано.
    if ended_early
        && !hyphen_continues(
            previous.glyphs.iter().map(|glyph| &glyph.ch),
            current.glyphs.iter().map(|glyph| &glyph.ch),
        )
    {
        return false;
    }
    // Красная строка у текущей — начало нового абзаца.
    let indented = if current.rtl {
        current.rect.x1 < previous.rect.x1 - size * 1.2
    } else {
        current.rect.x0 > previous.rect.x0 + size * 1.2
    };
    !indented
}

/// Допустимое отклонение края строки от края абзаца, пункты.
const EDGE_TOLERANCE: f32 = 1.5;

/// Выравнивание абзаца — по разбросу краёв его строк.
///
/// Край считается ровным, если все строки лежат в пределах ±EDGE_TOLERANCE от
/// него. Из расчёта исключаются:
///
/// * последняя строка — у выключки по формату она короткая;
/// * строки, кончающиеся переносом, — дефис висит за правым краем, и правый
///   край такой строки короче на его ширину;
/// * первая строка, сдвинутая относительно остальных: красная строка обычного
///   абзаца и обратный отступ списка. Достаточно, чтобы общий край был у всех
///   остальных строк.
///
/// Правый край у всех строк, включая последнюю, — выключка вправо; правый
/// край у всех, кроме последней, — выключка по формату.
///
/// У одиночной строки разброса нет: её выравнивание задаёт контейнер (ячейка),
/// см. align_in_cell.
fn detect_align(lines: &[&Line], rect: Rect) -> Align {
    if lines.len() < 2 {
        return Align::Left;
    }
    let size = lines[0].size.max(0.1);
    let last = lines[lines.len() - 1];
    // Последнюю строку в расчёт не берём: у выключки по формату она короткая.
    let body = &lines[..lines.len() - 1];

    // Правый край: строки с переносом не в счёт — дефис висит за краем.
    let rights: Vec<f32> = body
        .iter()
        .filter(|line| !ends_with_hyphen(line))
        .map(|line| line.rect.x1)
        .collect();
    let right_edge = if rights.is_empty() {
        rect.x1
    } else {
        median_of(&rights)
    };
    let body_right = flush(&rights, right_edge);
    // Выключка вправо держит правый край у всех строк, включая последнюю.
    let last_right = (last.rect.x1 - right_edge).abs() <= EDGE_TOLERANCE;

    // Левый край: у края абзаца стоят либо все строки, либо все, кроме первой.
    let lefts: Vec<f32> = body.iter().map(|line| line.rect.x0).collect();
    let continuation = median_of(&lefts[1..]);
    let shifted = lefts.len() >= 2
        && (lefts[0] - continuation).abs() <= size * 2.5
        && flush(&lefts[1..], continuation);
    // Короткий абзац с последней строкой до правого края — это выключка
    // вправо, а не по формату.
    let left_aligned =
        flush(&lefts, rect.x0) || (shifted && (lefts.len() >= 3 || !last_right));

    let centers: Vec<f32> = lines
        .iter()
        .map(|line| (line.rect.x0 + line.rect.x1) / 2.0)
        .collect();
    let centered = flush(&centers, median_of(&centers));

    if left_aligned && body_right {
        return Align::Justify;
    }
    if body_right && last_right {
        return Align::Right;
    }
    if centered {
        return Align::Center;
    }
    Align::Left
}

/// Лежат ли все значения в пределах ±EDGE_TOLERANCE от reference.
fn flush(values: &[f32], reference: f32) -> bool {
    !values.is_empty()
        && values
            .iter()
            .all(|value| (value - reference).abs() <= EDGE_TOLERANCE)
}

fn median_of(values: &[f32]) -> f32 {
    median(&mut values.to_vec())
}

/// Кончается ли строка переносом: дефис, мягкий перенос или издательский код
/// U+0002. Такой дефис висит за правым краем, и правый край строки короче на
/// его ширину.
fn ends_with_hyphen(line: &Line) -> bool {
    line.glyphs
        .iter()
        .rev()
        .find(|glyph| !glyph.ch.is_whitespace())
        .is_some_and(|glyph| matches!(glyph.ch, '-' | '\u{00ad}' | '\u{0002}'))
}

/// Выравнивание короткой строки в ячейке — по её положению внутри ячейки.
///
/// У одиночной строки разброса краёв нет, а в ячейке выравнивание задаёт она
/// сама: строка по центру ячейки — по центру, у правого края — по правому.
/// Без этого заголовок столбца, набранный по центру, после перевода съезжал
/// влево.
///
/// content — ячейка без отступов, cell — она целиком: центр строки сравнивается
/// с центром ячейки, а края — с краями текста.
fn align_in_cell(line: Rect, content: Rect, cell: Rect) -> Align {
    if (line.x0 - content.x0).abs() <= EDGE_TOLERANCE {
        return Align::Left;
    }
    if (line.x1 - content.x1).abs() <= EDGE_TOLERANCE {
        return Align::Right;
    }
    let centered =
        ((line.x0 + line.x1) / 2.0 - (cell.x0 + cell.x1) / 2.0).abs() <= EDGE_TOLERANCE;
    if centered {
        return Align::Center;
    }
    Align::Left
}

/// Управляющий знак, который не нужен ни переводчику, ни шрифту: коды ниже
/// U+0020 (кроме табуляции и перевода строки) в выводе рисуются «▯».
fn is_control(ch: char) -> bool {
    (ch as u32) < 0x20 && ch != '\t' && ch != '\n'
}

/// Мягкий перенос в конце строки: «prepar-» + «ation» → «preparation».
///
/// Издательские шрифты отдают вместо дефиса U+0002 — его тоже считаем
/// переносом. Дефис после заглавной буквы или цифры («LDL-C-», «T1-») и
/// внутри пути с «/» — часть слова, его сохраняем. Возвращает `true`, когда
/// строки склеиваются без пробела.
fn join_soft_break_marked(
    text: &mut Vec<(char, Option<(FontFamily, Rgb)>)>,
    next: char,
) -> bool {
    let last = match text.last() {
        Some((ch, _)) => *ch,
        None => return false,
    };
    if !matches!(last, '-' | '\u{00ad}' | '\u{0002}') {
        return false;
    }
    // Перед дефисом должна стоять буква или цифра: «слово -» с пробелом —
    // это тире, а не перенос.
    let before = match text.iter().rev().nth(1) {
        Some((ch, _)) => *ch,
        None => return false,
    };
    if !before.is_alphanumeric() {
        return false;
    }
    let word: String = text
        .iter()
        .rev()
        .take_while(|(ch, _)| !ch.is_whitespace())
        .map(|(ch, _)| *ch)
        .collect();
    let path = word.contains('/');
    if next.is_lowercase() && before.is_lowercase() && !path {
        text.pop();
    } else if last == '\u{0002}' {
        if let Some((ch, _)) = text.last_mut() {
            *ch = '-';
        }
    }
    true
}
/// Собирает текст абзаца, вынося непереводимые куски во фрагменты.
///
/// Возвращает текст, фрагменты, признак формулы и прогоны начертания: у
/// каждого знака помнится его семейство и цвет, а в чистом тексте одинаковые
/// подряд знаки склеиваются в прогоны.
fn assemble(
    lines: &[&Line],
    body_size: f32,
) -> (String, Vec<InlineFragment>, bool, Vec<StyleRun>) {
    type Mark = Option<(FontFamily, Rgb)>;
    let mut text: Vec<(char, Mark)> = Vec::new();
    let mut fragments: Vec<InlineFragment> = Vec::new();
    let mut has_formula = false;
    // Копим подряд идущие «особые» символы, чтобы `x²` не распалось на два
    // фрагмента, а `H₂O` не потеряло связь с формулой.
    let mut pending: Option<(String, f32, f32, bool, FontFamily, Rgb)> = None;

    let flush = |pending: &mut Option<(String, f32, f32, bool, FontFamily, Rgb)>,
                 text: &mut Vec<(char, Mark)>,
                 fragments: &mut Vec<InlineFragment>| {
        if let Some((content, size, rise, formula, family, color)) = pending.take() {
            let content: String = content.chars().filter(|ch| !is_control(*ch)).collect();
            if content.trim().is_empty() {
                text.extend(content.chars().map(|ch| (ch, None)));
                return;
            }
            text.extend(format!("{{v{}}}", fragments.len()).chars().map(|ch| (ch, None)));
            fragments.push(InlineFragment {
                text: content,
                size,
                rise,
                superscript: rise > 0.0,
                subscript: rise < 0.0,
                formula,
                family,
                color,
            });
        }
    };

    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            flush(&mut pending, &mut text, &mut fragments);
            // Хвостовые пробелы строки ничего не решают: их всё равно схлопнет
            // чистка внизу.
            while text.last().is_some_and(|(ch, _)| ch.is_whitespace()) {
                text.pop();
            }
            // Перенос внутри абзаца — это пробел: строки склеиваются обратно в
            // сплошной текст, иначе переводчик получит обрубки фраз. Мягкий
            // перенос в конце строки — не пробел: слово продолжается.
            let next = line
                .glyphs
                .iter()
                .find(|glyph| !glyph.ch.is_whitespace())
                .map(|glyph| glyph.ch)
                .unwrap_or(' ');
            if !join_soft_break_marked(&mut text, next)
                && !text.is_empty()
                && !text.last().is_some_and(|(ch, _)| *ch == ' ')
            {
                text.push((' ', None));
            }
        }

        let mut previous: Option<Rect> = None;
        for glyph in &line.glyphs {
            // Пробел между словами PDF нередко не хранит вовсе — его выдаёт
            // разрыв шире четверти кегля. Разрыв — с той стороны, где стоит
            // знак: в арабском слове следующая буква левее предыдущей. Строка
            // слева направо идёт по возрастанию `x0`, и для неё вторая
            // сторона отрицательна — решение то же, что раньше.
            if let Some(before) = previous {
                let gap = (glyph.rect.x0 - before.x1).max(before.x0 - glyph.rect.x1);
                if gap > glyph.size * 0.25 && !glyph.ch.is_whitespace() {
                    flush(&mut pending, &mut text, &mut fragments);
                    if !text.is_empty() && !text.last().is_some_and(|(ch, _)| *ch == ' ') {
                        text.push((' ', None));
                    }
                }
            }
            previous = Some(glyph.rect);

            let formula = glyph.is_formula_font();
            let small = glyph.size <= body_size * 0.8;
            let raised = (glyph.baseline - line.baseline).abs() > body_size * 0.15;
            // Индекс у текста другого кегля (строка склеена из двух колонок):
            // сравниваем с соседним текстом, а не с медианой абзаца.
            let local = local_size(&line.glyphs, glyph.rect, body_size);
            let shift = (glyph.baseline - line.baseline).abs();
            let script = (0.6..=0.8).contains(&(glyph.size / local))
                && shift > local * 0.2
                && shift <= local * 0.6;
            let special = formula
                || (small && raised)
                || (small && !glyph.ch.is_whitespace())
                || script;

            if special && !glyph.ch.is_whitespace() {
                has_formula |= formula;
                let rise = glyph.baseline - line.baseline;
                match pending.as_mut() {
                    Some(entry) => {
                        entry.0.push(glyph.ch);
                        entry.3 |= formula;
                    }
                    None => pending = Some((
                        glyph.ch.to_string(),
                        glyph.size,
                        rise,
                        formula,
                        family_of_glyph(glyph),
                        glyph.color,
                    )),
                }
            } else {
                flush(&mut pending, &mut text, &mut fragments);
                text.push((glyph.ch, Some((family_of_glyph(glyph), glyph.color))));
            }
        }
    }
    flush(&mut pending, &mut text, &mut fragments);

    // Схлопываем задвоенные пробелы: они появляются на стыке строк и мешают
    // переводчику. Метки начертания переносим вместе со знаками.
    let mut cleaned = String::new();
    let mut marks: Vec<Mark> = Vec::new();
    let mut space = false;
    for (ch, mark) in text {
        // Управляющие коды (U+0002 вместо дефиса у издателя) не нужны ни
        // переводчику, ни шрифту: в выводе они рисуются «▯».
        if is_control(ch) {
            continue;
        }
        if ch.is_whitespace() {
            space = !cleaned.is_empty();
            continue;
        }
        if space {
            cleaned.push(' ');
            marks.push(None);
            space = false;
        }
        cleaned.push(ch);
        marks.push(mark);
    }

    let mut runs: Vec<StyleRun> = Vec::new();
    let mut start = 0;
    while start < marks.len() {
        let Some(style) = marks[start] else {
            start += 1;
            continue;
        };
        let mut end = start + 1;
        while end < marks.len()
            && marks[end].is_some_and(|other| other.0 == style.0 && same_color(other.1, style.1))
        {
            end += 1;
        }
        runs.push(StyleRun {
            from: start,
            to: end,
            family: style.0,
            color: style.1,
        });
        start = end;
    }
    (cleaned, fragments, has_formula, runs)
}

/// Строки страницы в виде, который понимает детектор таблиц без заливок.
fn probe_rows(
    lines: &[Line],
    spans: &[Vec<WordSpan>],
    direction: Direction,
) -> Vec<regions::BorderlessRow> {
    lines
        .iter()
        .zip(spans)
        .map(|(line, words)| {
            let spans: Vec<regions::BorderlessWord> = words
                .iter()
                .enumerate()
                .map(|(index, word)| {
                    let to = words
                        .get(index + 1)
                        .map(|next| next.from)
                        .unwrap_or(line.glyphs.len());
                    regions::BorderlessWord {
                        rect: direction.from_line_space(word.rect),
                        size: word.size,
                        chars: to - word.from,
                    }
                })
                .collect();
            regions::BorderlessRow {
                text: line.glyphs.iter().map(|glyph| glyph.ch).collect(),
                words: spans,
            }
        })
        .collect()
}

/// Разбирает одну страницу на абзацы.
///
/// Порядок абзацев — порядок чтения внутри каждого направления, а направления
/// идут как в текстовом слое (`info::lines_by_direction`): сначала то, что на
/// экране стоит прямо, затем повёрнутые подписи, крупные группы раньше мелких.
/// От порядка зависит, кто первым займёт свободное место в полях
/// (`PageObstacles::claim`), поэтому он обязан быть одним и тем же от запуска
/// к запуску.
pub fn extract_page(page: &PdfPage, number: u32) -> AppResult<Vec<TextBlock>> {
    extract_page_in(page, number, &[])
}

/// То же, но с регионами страницы.
///
/// Текст таблиц и плашек вынимается из потока страницы до группировки строк:
/// иначе строка ячейки и строка соседней ячейки на одной базовой линии
/// склеиваются в один абзац, а подпись под таблицей — с текстом ячейки.
pub fn extract_page_in(page: &PdfPage, number: u32, regions: &[Region]) -> AppResult<Vec<TextBlock>> {
    let upright = Direction::upright(info::page_rotation(page));
    let (inside, outside) = split_by_regions(read_glyphs(page)?, regions);
    // Прямой текст и повёрнутый идут порознь: повёрнутая подпись встала бы
    // в середину прозы, а направления в текстовом слое идут так же — сначала
    // то, что на экране стоит прямо.
    let mut straight: Vec<TextBlock> = Vec::new();
    let mut turned: Vec<TextBlock> = Vec::new();
    // Планы разбивки на колонки — по направлениям: по ним считается порядок
    // чтения, иначе колонки текста перемешались бы построчно.
    let mut plans: Vec<(Direction, columns::Split)> = Vec::new();
    for (region, glyphs) in inside {
        for block in region_blocks(&region, glyphs, upright, number) {
            push_block(&mut straight, &mut turned, block, upright);
        }
    }
    for (direction, glyphs) in by_direction(outside, upright) {
        // Строки до разбивки на колонки: разбитая строка уже не видна
        // целой, и таблица по ней не находится — а разбивка идёт по найденной
        // таблице. Сначала строки целиком, потом разбивка.
        let mut lines = lines_of(glyphs);
        // Слова строк и вид строк для детектора таблиц считаются один раз: и
        // разбивка на колонки, и таблицы по сетке берут одни и те же строки.
        let spans: Vec<Vec<WordSpan>> = lines.iter().map(words_of).collect();
        let probe = probe_rows(&lines, &spans, direction);
        let grid = if direction == upright {
            regions::grid_tables(&probe)
                .into_iter()
                .filter(|region| grid_columns(region) >= MIN_GRID_COLUMNS)
                .collect()
        } else {
            Vec::new()
        };
        let plan = split_columns(&mut lines, direction, &spans, &probe);
        plans.push((direction, plan));
        // Таблицы без заливок (списки сокращений) ищутся по строкам колонок:
        // после разрыва строка не тянется в соседнюю колонку.
        let found = if direction == upright {
            let spans: Vec<Vec<WordSpan>> = lines.iter().map(words_of).collect();
            let mut found = regions::borderless_tables(&probe_rows(&lines, &spans, direction));
            // Таблица по сетке — ячейки выровнены по столбцам. Её текст
            // переводится по ячейкам: иначе строка таблицы стала бы абзацем
            // шириной во всю страницу, и перевод лёг бы поверх соседних
            // ячеек. Список сокращений идёт первым: у него своё правило —
            // аббревиатура остаётся на месте.
            found.extend(grid);
            found
        } else {
            Vec::new()
        };
        if found.is_empty() {
            for block in paragraphs(&lines, direction, number) {
                push_block(&mut straight, &mut turned, block, upright);
            }
            continue;
        }
        let (buckets, loose) = bucket_lines(lines, &found, direction);
        for (region, glyphs) in found.into_iter().zip(buckets) {
            if !glyphs.is_empty() {
                for block in region_blocks(&region, glyphs, upright, number) {
                    push_block(&mut straight, &mut turned, block, upright);
                }
            }
        }
        for block in paragraphs(&loose, direction, number) {
            push_block(&mut straight, &mut turned, block, upright);
        }
    }
    // Порядок чтения: полоса, колонка, положение на листе. Абзацы регионов и
    // абзацы вне регионов идут вперемешку, как на странице: иначе таблица
    // внизу листа встала бы перед прозой наверху, и порядок чтения не
    // восстанавливался.
    straight.sort_by(|a, b| by_reading_order(a, b, &plans));
    let mut blocks = straight;
    blocks.extend(turned);
    Ok(blocks)
}

/// Раскладывает блок по направлениям: прямой текст и повёрнутый.
fn push_block(
    straight: &mut Vec<TextBlock>,
    turned: &mut Vec<TextBlock>,
    block: TextBlock,
    upright: Direction,
) {
    if block.direction == upright {
        straight.push(block);
    } else {
        turned.push(block);
    }
}

/// Ключ порядка чтения блока: полоса, колонка, положение на листе.
///
/// Полоса и колонка — по плану разбивки на колонки. Без них две колонки
/// текста перемешались бы построчно, и порядок чтения пропал бы: человек
/// прочитал бы страницу зигзагом, а переводчик отдал бы куски вразнобой.
///
/// Прямоугольник переводится в систему строки блока: на повёрнутой странице
/// «сверху вниз» — это ось строки, а не ось листа.
fn reading_key(
    block: &TextBlock,
    plans: &[(Direction, columns::Split)],
) -> (usize, usize, f32, f32) {
    let rect = block.direction.to_line_space(block.rect);
    let plan = plans
        .iter()
        .find(|(direction, _)| *direction == block.direction)
        .map(|(_, split)| split);
    let Some(split) = plan else {
        // Плана нет: направление без колонок, порядок по одному листу.
        return (0, 0, -rect.y0, rect.x0);
    };
    let band = split.band_at_y(rect.y0);
    let column = split.column_at(band, rect.x0);
    (band, column, -rect.y0, rect.x0)
}

/// Сравнение блоков по порядку чтения.
fn by_reading_order(
    a: &TextBlock,
    b: &TextBlock,
    plans: &[(Direction, columns::Split)],
) -> std::cmp::Ordering {
    let (ab, ac, ay, ax) = reading_key(a, plans);
    let (bb, bc, by, bx) = reading_key(b, plans);
    ab.cmp(&bb)
        .then_with(|| ac.cmp(&bc))
        .then_with(|| ay.partial_cmp(&by).unwrap_or(std::cmp::Ordering::Equal))
        .then_with(|| ax.partial_cmp(&bx).unwrap_or(std::cmp::Ordering::Equal))
}

/// Сколько столбцов у таблицы по сетке.
///
/// У ячеек одного столбца полоса одна и та же: по ней и считаются столбцы.
fn grid_columns(region: &Region) -> usize {
    let mut lefts: Vec<i64> = region
        .cells
        .iter()
        .map(|cell| (cell.slot.x0 * 10.0).round() as i64)
        .collect();
    lefts.sort_unstable();
    lefts.dedup();
    lefts.len()
}

/// Сколько столбцов нужно, чтобы таблицу можно было отличить от двух колонок
/// текста.
///
/// Два столбца — это ровно то, чем выглядят две колонки страницы или список
/// сокращений; текст в них — обычные строки, и разбирать их на ячейки опасно:
/// перевод встаёт в полосу столбца и ломает вёрстку соседней колонки. Три
/// и больше столбцов — таблица: и перевод по ячейкам, и выделение по строке
/// идут по ней правильно.
const MIN_GRID_COLUMNS: usize = 3;

/// Минимальный отступ текста от края ячейки.
const MIN_PADDING: f32 = 2.0;
/// Наибольший отступ, который ещё считается отступом ячейки.
const MAX_PADDING: f32 = 12.0;

/// Делит символы страницы на лежащие в регионах и на остальные.
/// Лежит ли точка внутри региона. Край расширен на полпункта: знак на границе
/// относится к региону, а не к соседу.
fn inside_region(region: &Region, x: f32, y: f32) -> bool {
    x >= region.rect.x0 - 0.5
        && x <= region.rect.x1 + 0.5
        && y >= region.rect.y0 - 0.5
        && y <= region.rect.y1 + 0.5
}

/// Раскладывает знаки строк по регионам: ячейка получает свои знаки, а всё
/// остальное остаётся в строках, которые пойдут в обычные абзацы.
///
/// Строка может идти через колонки — коридор на странице не нашёлся, и слова
/// соседней колонки попали в ту же строку. По знакам видно, где кончается
/// ячейка и начинается соседняя колонка; по центру строки — не видно.
fn bucket_lines(
    lines: Vec<Line>,
    found: &[Region],
    direction: Direction,
) -> (Vec<Vec<Glyph>>, Vec<Line>) {
    let mut buckets: Vec<Vec<Glyph>> = vec![Vec::new(); found.len()];
    let mut loose: Vec<Line> = Vec::new();
    for line in lines {
        let mut rest: Vec<Glyph> = Vec::new();
        for glyph in &line.glyphs {
            let rect = direction.from_line_space(glyph.rect);
            let (x, y) = ((rect.x0 + rect.x1) / 2.0, (rect.y0 + rect.y1) / 2.0);
            match found.iter().position(|region| inside_region(region, x, y)) {
                Some(index) => buckets[index].push(glyph.clone()),
                None => rest.push(glyph.clone()),
            }
        }
        if rest.is_empty() {
            continue;
        }
        let rect = rest
            .iter()
            .map(|glyph| glyph.rect)
            .reduce(union)
            .unwrap_or(line.rect);
        loose.push(Line {
            rect,
            baseline: line.baseline,
            size: line.size,
            glyphs: rest,
            rtl: line.rtl,
            column: line.column,
        });
    }
    (buckets, loose)
}

fn split_by_regions(glyphs: Vec<Glyph>, regions: &[Region]) -> (Vec<(Region, Vec<Glyph>)>, Vec<Glyph>) {
    let mut inside: Vec<(Region, Vec<Glyph>)> = regions
        .iter()
        .map(|region| (region.clone(), Vec::new()))
        .collect();
    let mut outside: Vec<Glyph> = Vec::new();
    for glyph in glyphs {
        let rect = glyph.direction.from_line_space(glyph.rect);
        let (x, y) = ((rect.x0 + rect.x1) / 2.0, (rect.y0 + rect.y1) / 2.0);
        let hit = inside.iter_mut().find(|(region, _)| inside_region(region, x, y));
        match hit {
            Some((_, bucket)) => bucket.push(glyph),
            None => outside.push(glyph),
        }
    }
    inside.retain(|(_, bucket)| !bucket.is_empty());
    (inside, outside)
}

/// Абзацы одного региона.
///
/// Текст ячеек собирается отдельно на каждую ячейку — так строки соседних
/// ячеек на одной базовой линии не склеиваются. Строка, идущая через границу
/// ячеек без просвета (подпись таблицы), остаётся обычным абзацем региона:
/// разносить её по ячейкам нельзя.
fn region_blocks(region: &Region, glyphs: Vec<Glyph>, upright: Direction, number: u32) -> Vec<TextBlock> {
    let mut blocks = Vec::new();
    for (direction, group) in by_direction(glyphs, upright) {
        // Строки региона — по базовой линии, без разрыва по колонкам. Знаки
        // в строке стоят слева направо: по просветам между ними видно, где
        // строка переходит из ячейки в ячейку.
        let mut cells: Vec<Vec<Glyph>> = vec![Vec::new(); region.cells.len()];
        let mut loose: Vec<Glyph> = Vec::new();
        for line in lines_of(group) {
            for (cell, glyphs) in cell_segments(region, &line.glyphs) {
                match cell {
                    Some(index) => cells[index].extend(glyphs),
                    None => loose.extend(glyphs),
                }
            }
        }

        for (index, bucket) in cells.into_iter().enumerate() {
            if bucket.is_empty() {
                continue;
            }
            let cell = cell_frame(region, index, &bucket, direction);
            // Ячейка-аббревиатура: оригинал остаётся на месте, перевод не нужен.
            let skip = region.cells[index].skip_translate;
            for mut block in paragraphs(&lines_of(bucket), direction, number) {
                block.cell = Some(cell);
                // У короткой строки разброса краёв нет — выравнивание задаёт
                // ячейка: заголовок столбца по центру не должен съехать влево.
                if block.line_count <= 2 {
                    block.align = align_in_cell(
                        block.line_rect(),
                        cell.content(direction),
                        direction.to_line_space(cell.rect),
                    );
                }
                if skip {
                    block.translatable = false;
                    block.skip_reason = Some("аббревиатура");
                }
                blocks.push(block);
            }
        }
        if !loose.is_empty() {
            blocks.extend(paragraphs(&lines_of(loose), direction, number));
        }
    }
    blocks
}

/// Просвет между двумя знаками по горизонтали — в системе строки. Вне
/// зависимости от направления: у арабской строки знаки идут справа налево.
fn x_gap(a: Rect, b: Rect) -> f32 {
    if a.x1 < b.x0 {
        b.x0 - a.x1
    } else if b.x1 < a.x0 {
        a.x0 - b.x1
    } else {
        0.0
    }
}

/// Делит строку региона по ячейкам.
///
/// Если строка пересекает границу ячеек без просвета — это подпись или
/// заголовок, идущий поверх ячеек; такая строка целиком остаётся обычным
/// абзацем. Иначе каждая ячейка получает свой кусок.
fn cell_segments(region: &Region, line: &[Glyph]) -> Vec<(Option<usize>, Vec<Glyph>)> {
    let mut segments: Vec<(Option<usize>, Vec<Glyph>)> = Vec::new();
    let mut crossing = false;
    for glyph in line {
        let rect = glyph.direction.from_line_space(glyph.rect);
        let cell = regions::cell_at(region, (rect.x0 + rect.x1) / 2.0, (rect.y0 + rect.y1) / 2.0);
        if let Some(last) = segments.last() {
            if last.0.is_some() && cell.is_some() && last.0 != cell {
                let before = last.1.last().map(|g| g.rect).unwrap_or(glyph.rect);
                if x_gap(before, glyph.rect) < (glyph.size * 0.6).max(4.0) {
                    crossing = true;
                }
            }
        }
        match segments.last_mut() {
            Some(last) if last.0 == cell => last.1.push(glyph.clone()),
            _ => segments.push((cell, vec![glyph.clone()])),
        }
    }
    if crossing {
        return vec![(None, line.to_vec())];
    }
    segments
}

/// Ячейка для перевода: её границы и фактический отступ текста от краёв.
///
/// Отступ берётся у оригинала: у таблицы он свой, и константа в полпункта
/// сдвинула бы перевод относительно остальных ячеек.
fn cell_frame(region: &Region, index: usize, glyphs: &[Glyph], direction: Direction) -> CellFrame {
    // Полоса столбца, а не рамка по тексту: перевод вписывается в полосу, и по
    // отступу от её края видно, как ячейка выровнена.
    let rect = region.cells[index].slot;
    let cell = direction.to_line_space(rect);
    let mut padding = [MIN_PADDING; 4];
    if let Some(text) = glyphs.iter().map(|glyph| glyph.rect).reduce(union) {
        let measured = [
            text.x0 - cell.x0,
            cell.x1 - text.x1,
            cell.y1 - text.y1,
            text.y0 - cell.y0,
        ];
        for (slot, value) in padding.iter_mut().zip(measured) {
            *slot = value.clamp(MIN_PADDING, MAX_PADDING);
        }
    }
    CellFrame { rect, padding }
}

/// Делит символы по направлению строки.
fn by_direction(glyphs: Vec<Glyph>, upright: Direction) -> Vec<(Direction, Vec<Glyph>)> {
    let mut groups: Vec<(Direction, Vec<Glyph>)> = Vec::new();
    for glyph in glyphs {
        match groups.iter_mut().find(|(direction, _)| *direction == glyph.direction) {
            Some((_, group)) => group.push(glyph),
            None => groups.push((glyph.direction, vec![glyph])),
        }
    }
    // Устойчивая сортировка: при равенстве остаётся порядок первого появления
    // в потоке, а не случайный.
    groups.sort_by_key(|(direction, glyphs)| (*direction != upright, std::cmp::Reverse(glyphs.len())));
    groups
}

/// Межколонники вокруг абзаца: самые тесные из строк.
///
/// Строка без пределов (идёт через колонки) снимает пределы со всего абзаца.
fn block_limits(lines: &[&Line]) -> Option<ColumnLimits> {
    let mut limits = ColumnLimits {
        min_x: f32::MIN,
        max_x: f32::MAX,
    };
    let mut found = false;
    for line in lines {
        let column = line.column?;
        limits.min_x = limits.min_x.max(column.min_x);
        limits.max_x = limits.max_x.min(column.max_x);
        found = true;
    }
    found.then_some(limits)
}

/// Собирает строки одного направления в абзацы. Всё здесь — в системе строки;
/// в собственные координаты страницы возвращается только рамка абзаца.
fn paragraphs(lines: &[Line], direction: Direction, number: u32) -> Vec<TextBlock> {
    // Края текстового поля — по самой широкой строке абзаца. Они нужны
    // правилу «строка кончилась раньше края, значит абзац закончился».
    let mut groups: Vec<Vec<&Line>> = Vec::new();
    for line in lines {
        let start_new = match groups.last() {
            Some(group) => {
                let previous = group.last().expect("группа не бывает пустой");
                let left = group
                    .iter()
                    .map(|l| l.rect.x0)
                    .fold(f32::MAX, |a, b| a.min(b));
                let right = group
                    .iter()
                    .map(|l| l.rect.x1)
                    .fold(f32::MIN, |a, b| a.max(b));
                !continues_paragraph(previous, line, left, right)
            }
            None => true,
        };
        if start_new {
            groups.push(vec![line]);
        } else {
            groups
                .last_mut()
                .expect("группа только что создана")
                .push(line);
        }
    }

    let mut blocks = Vec::with_capacity(groups.len());
    for group in groups {
        let rect = group
            .iter()
            .map(|l| l.rect)
            .reduce(union)
            .expect("группа не бывает пустой");
        let mut sizes: Vec<f32> = group.iter().map(|l| l.size).collect();
        let body_size = median(&mut sizes).max(0.1);

        let leading = if group.len() > 1 {
            let mut gaps: Vec<f32> = group
                .windows(2)
                .map(|pair| pair[0].baseline - pair[1].baseline)
                .collect();
            median(&mut gaps)
        } else {
            body_size * 1.2
        };

        let (text, fragments, has_formula, runs) = assemble(&group, body_size);
        if text.trim().is_empty() {
            continue;
        }

        let (family, color) = dominant_style(&group);
        // Прогоны, совпавшие с начертанием абзаца, переводу не нужны.
        let styles: Vec<StyleRun> = runs
            .into_iter()
            .filter(|run| run.family != family || !same_color(run.color, color))
            .collect();

        // Абзац без единой буквы (номера страниц, ряды точек в оглавлении)
        // переводить незачем.
        let has_letters = text.chars().any(char::is_alphabetic);
        let column = block_limits(&group);

        blocks.push(TextBlock {
            page: number,
            rect: direction.from_line_space(rect),
            direction,
            text,
            fragments,
            font_size: body_size,
            leading: leading.max(body_size),
            first_baseline: group[0].baseline,
            line_count: group.len() as u32,
            family,
            color,
            align: detect_align(&group, rect),
            cell: None,
            column,
            styles,
            translatable: !has_formula && has_letters,
            skip_reason: if has_formula {
                Some("формула")
            } else if !has_letters {
                Some("нет слов")
            } else {
                None
            },
        });
    }
    blocks
}

// ---------------------------------------------------------------------------
// Рамки текста для редактора
// ---------------------------------------------------------------------------
//
// «Редактировать текст» правит не строку, а абзац целиком: рамку, которую
// тянут за края и внутри которой текст сам переносится по ширине. Ядро отдаёт
// интерфейсу сгруппированные абзацы ([`TextFrameInfo`]), а обратно принимает
// новый текст, рамку и оформление (`ops::typeset::commit_text_frame`).
//
// Здесь — модель и чистые правила сборки: склейка строк в абзац, выравнивание
// по геометрии строк, снятие мягких переносов и порядок блоков в колонке.
// Всё считается в **системе строки** (`Direction::to_line_space`): текст идёт
// слева направо, верх букв смотрит вверх, — поэтому одни и те же правила
// работают и на повёрнутой странице. К показу потока (`editor::text`) и к
// колонкам со страницы привязки нет: рамки собирает `editor::lines`,
// он же переводит результат в координаты интерфейса.
//
// `InlineSpan` — прогон текста с оформлением. Раньше его не было: у
// переводчика оформление хранилось прогонами `StyleRun` поверх текста с
// плейсхолдерами, а редактору нужны сами куски — он их переписывает.

/// Что за рамка текста.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FrameKind {
    /// Абзац в колонке страницы.
    Paragraph,
    /// Ячейка таблицы: все её строки — один блок.
    TableCell,
    /// Абзац внутри плашки (врезки).
    CalloutLine,
    /// Одна физическая строка — режим «Строка».
    SingleLine,
}

/// Границы колонки или ячейки, внутри которой лежит абзац: к ним прилипают
/// края рамки при перетаскивании и ресайзе.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnBounds {
    pub left: f32,
    pub right: f32,
}

/// Прогон текста внутри рамки: текст и его оформление.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlineSpan {
    pub text: String,
    /// Имя шрифта, каким прогон набран в документе.
    pub font: String,
    /// Кегль на бумаге, пункты.
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub superscript: bool,
    pub subscript: bool,
    /// Цвет букв `#rrggbb`.
    pub color: String,
    /// Смещение базовой линии относительно строки, пункты: вверх — плюс.
    pub rise: f32,
    /// Подчёркивание прогона: под текстом рисуется тонкая линия.
    #[serde(default)]
    pub underline: bool,
    /// Точное имя ресурса шрифта в `/Resources → /Font` страницы (`F1`,
    /// `C2_0`): по нему правка возвращает текст тому же шрифту, не встраивая
    /// дубликат. Пусто — шрифт неизвестен (новый текст поверх страницы).
    #[serde(default)]
    pub font_resource_name: Vec<u8>,
    /// Номер объекта словаря шрифта. `None` — шрифт лежит в ресурсах страницы
    /// прямо словарём, а не ссылкой.
    #[serde(default)]
    pub font_object_id: Option<(u32, u16)>,
    /// Значение оператора `Tz` на прогоне, проценты (100 — без сжатия).
    #[serde(default = "default_horizontal_scale")]
    pub original_horizontal_scale: f32,
    /// `Tc` и `Tw` на прогоне: разрядка и дополнительный шаг пробела.
    #[serde(default)]
    pub original_char_spacing: f32,
    #[serde(default)]
    pub original_word_spacing: f32,
}

/// `Tz` по умолчанию — 100 %.
fn default_horizontal_scale() -> f32 {
    100.0
}

/// Редактируемая рамка текста страницы.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFrameInfo {
    pub id: String,
    pub kind: FrameKind,
    /// Рамка по чернилам, в координатах интерфейса: пункты от левого верхнего
    /// угла видимой страницы, ось Y вниз.
    pub bbox: ViewRect,
    pub column_bounds: ColumnBounds,
    pub alignment: TextAlign,
    /// Отступ первой строки абзаца («красная строка»), пункты: на столько
    /// первая строка сдвинута относительно остальных строк абзаца.
    pub indent: f32,
    /// Медианное расстояние между базовыми линиями соседних строк абзаца.
    pub line_height: f32,
    pub spans: Vec<InlineSpan>,
    /// Рамки ниже в той же колонке: их сдвигает рост высоты этого абзаца.
    pub next_blocks_in_column: Vec<String>,
    pub page: u32,
    /// Текст рамки: спаны подряд.
    pub text: String,
    /// Гарнитура для ядра: обобщённая (`serif-bold`) или установленная
    /// (`Times New Roman|bold`).
    pub font_family: String,
    pub font_size: f32,
    pub color: String,
    /// На сколько первая базовая линия отстоит от верхнего края рамки.
    pub first_baseline: f32,
    /// Куда идёт строка на экране, градусы против часовой: 0 — как обычно.
    pub angle: i32,
    pub rtl: bool,
    /// Сколько физических строк в рамке.
    pub lines: u32,
    /// Ширина каждой строки текста рамки, пункты, в порядке текста.
    ///
    /// Документ набирал строки сам и ужимал их под свою колонку: по метрикам
    /// ядра такая строка выходит шире на пару процентов. Набор берёт ширину
    /// из документа — и строка остаётся строкой, а не переносится заново.
    pub line_widths: Vec<f32>,
    /// Номера показов (`editor::text`), из которых рамка собрана.
    pub shows: Vec<u32>,
    /// Шрифты всех показов прочитаны — рамку можно переписать.
    pub editable: bool,
    /// Ячейка таблицы или плашка, внутри которой лежит рамка: за её границы
    /// текст не выходит. `None` — обычный абзац колонки.
    pub clip: Option<ViewRect>,
}

/// Рамки страницы.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageFrames {
    pub page: u32,
    pub frames: Vec<TextFrameInfo>,
}

/// Знак строки для сборки рамок.
#[derive(Debug, Clone)]
pub struct FrameChar {
    pub ch: char,
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub color: Rgb,
    pub rise: f32,
    /// Имя ресурса шрифта на странице и `ObjectId` его словаря — чтобы правка
    /// вернула текст тому же шрифту, а не подменяла его системным.
    pub font_resource: Vec<u8>,
    pub font_object: Option<lopdf::ObjectId>,
    /// `Tz` показа, проценты.
    pub horizontal: f32,
    /// `Tc` и `Tw` показа.
    pub char_spacing: f32,
    pub word_spacing: f32,
}

/// Физическая строка страницы — в системе строки.
#[derive(Debug, Clone)]
pub struct FrameLine {
    /// Знаки в порядке чтения, пробелы между словами включены.
    pub chars: Vec<FrameChar>,
    /// Рамка строки по чернилам.
    pub rect: Rect,
    /// Базовая линия.
    pub baseline: f32,
    /// Кегль основного текста строки.
    pub size: f32,
    pub rtl: bool,
    pub direction: Direction,
    /// Номера показов, из которых строка собрана.
    pub shows: Vec<usize>,
    /// Шрифты всех показов прочитаны — строку можно переписать.
    pub editable: bool,
}

impl FrameChar {
    /// Знак без сведений о шрифте страницы: ресурс и `ObjectId` неизвестны,
    /// `Tz` — 100 %. Годится для геометрии и для пробы, но не для записи
    /// правки исходным шрифтом.
    pub fn plain(ch: char, font: impl Into<String>, size: f32) -> FrameChar {
        FrameChar {
            ch,
            font: font.into(),
            size,
            bold: false,
            italic: false,
            color: Rgb::default(),
            rise: 0.0,
            font_resource: Vec::new(),
            font_object: None,
            horizontal: 100.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
        }
    }
}

impl FrameLine {
    pub fn text(&self) -> String {
        self.chars.iter().map(|c| c.ch).collect()
    }
}

/// Ячейка таблицы или плашка, внутри которой лежит текст, — в системе строки.
#[derive(Debug, Clone)]
pub struct FrameRegion {
    pub rect: Rect,
    /// Фактический отступ текста от краёв: слева, справа, сверху, снизу.
    pub padding: [f32; 4],
    pub kind: FrameKind,
}

/// Собранная рамка — до присвоения номеров и перевода в координаты интерфейса.
#[derive(Debug, Clone)]
pub struct FrameDraft {
    pub kind: FrameKind,
    /// Номер ячейки или плашки, внутри которой лежит рамка.
    pub region: Option<usize>,
    /// Номера строк, из которых рамка собрана, сверху вниз.
    pub lines: Vec<usize>,
    /// Рамка по чернилам, в системе строки.
    pub rect: Rect,
    /// Границы колонки или ячейки.
    pub column: (f32, f32),
    pub alignment: TextAlign,
    /// Отступ первой строки абзаца («красная строка»), пункты.
    pub indent: f32,
    pub line_height: f32,
    pub spans: Vec<InlineSpan>,
    pub text: String,
    pub shows: Vec<usize>,
    pub editable: bool,
    pub rtl: bool,
    pub size: f32,
    pub font: String,
    pub color: Rgb,
    /// Базовая линия первой строки.
    pub first_baseline: f32,
    /// Ячейка или плашка, внутри которой лежит рамка, — в системе строки.
    pub clip: Option<Rect>,
    /// Колонтитул, номер страницы или сноска: рамку не сдвигает рост высоты
    /// абзаца над ней, и сама она никого не сдвигает.
    pub furniture: bool,
}

/// `#rrggbb` из долей единицы.
pub fn hex_of(color: Rgb) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(color.r), byte(color.g), byte(color.b))
}

/// Гарнитура, которая встречается в строке чаще всего.
fn dominant_font(line: &FrameLine) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for c in line.chars.iter().filter(|c| !c.ch.is_whitespace()) {
        match counts.iter_mut().find(|(font, _)| *font == c.font) {
            Some((_, count)) => *count += 1,
            None => counts.push((c.font.clone(), 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.first().map(|(font, _)| font.clone()).unwrap_or_default()
}

/// Цвет, который встречается в строках чаще всего.
fn dominant_color(lines: &[&FrameLine]) -> Rgb {
    let mut counts: Vec<([u8; 3], usize)> = Vec::new();
    for line in lines {
        for c in line.chars.iter().filter(|c| !c.ch.is_whitespace()) {
            let key = [
                (c.color.r * 255.0).round() as u8,
                (c.color.g * 255.0).round() as u8,
                (c.color.b * 255.0).round() as u8,
            ];
            match counts.iter_mut().find(|(known, _)| *known == key) {
                Some((_, count)) => *count += 1,
                None => counts.push((key, 1)),
            }
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    match counts.first() {
        Some((color, _)) => Rgb {
            r: color[0] as f32 / 255.0,
            g: color[1] as f32 / 255.0,
            b: color[2] as f32 / 255.0,
        },
        None => Rgb::default(),
    }
}

/// Медианное расстояние между базовыми линиями соседних строк абзаца.
pub fn frame_line_height(lines: &[&FrameLine]) -> f32 {
    let mut gaps: Vec<f32> = lines
        .windows(2)
        .map(|pair| pair[0].baseline - pair[1].baseline)
        .filter(|gap| *gap > 0.0)
        .collect();
    if gaps.is_empty() {
        return lines.first().map(|line| line.size * 1.2).unwrap_or(12.0);
    }
    median(&mut gaps)
}

/// Продолжает ли строка тот же абзац.
///
/// `block` — края уже собранной части абзаца. Правила: шаг строки в пределах
/// 0,85…1,45 интерлиньяжа, у нижней строки нет красной строки, предыдущая не
/// кончилась раньше края самого абзаца, совпадают кегль и гарнитура. Строка
/// справа налево зеркальна.
///
/// Сравнивать прежнюю строку с шириной **колонки** нельзя: у абзаца с
/// отступом — аннотация, врезка, выключка по ширине внутри колонки — строки
/// уже колонки, и каждая строка такого абзаца выходила последней. Меря
/// край абзаца: у выключенной по формату строки он один, а последняя строка
/// короткая. Так же и в правиле переводчика выше.
pub fn continues_frame(
    previous: &FrameLine,
    current: &FrameLine,
    block: (f32, f32),
    line_height: f32,
) -> bool {
    frame_reason(previous, current, block, line_height).is_none()
}

/// Почему строка не продолжает абзац. None — продолжает.
///
/// Причина возвращается строкой, а не знаком: по ней видно, какое правило
/// сработало, — иначе разрыв абзаца приходится угадывать.
fn frame_reason(
    previous: &FrameLine,
    current: &FrameLine,
    block: (f32, f32),
    line_height: f32,
) -> Option<&'static str> {
    if previous.direction != current.direction || previous.rtl != current.rtl {
        return Some("направление");
    }
    let gap = previous.baseline - current.baseline;
    if gap < line_height * 0.85 || gap > line_height * 1.45 {
        return Some("интерлиньяж");
    }
    if (previous.size - current.size).abs() > 0.5 {
        return Some("кегль");
    }
    if dominant_font(previous) != dominant_font(current) {
        return Some("гарнитура");
    }
    // Разные колонки не склеиваются, даже если стоят на соседних базовых линиях.
    let shared = (previous.rect.x1.min(current.rect.x1) - previous.rect.x0.max(current.rect.x0)).max(0.0);
    let narrow = previous.rect.width().min(current.rect.width()).max(0.01);
    if shared / narrow < 0.3 {
        return Some("перекрытие");
    }
    let size = previous.size.max(current.size);
    let ended_early = if previous.rtl {
        previous.rect.x0 > block.0 + size * 2.0
    } else {
        previous.rect.x1 < block.1 - size * 2.0
    };
    // Перенос по слогам: короткая строка — не конец абзаца, слово разрезано.
    if ended_early
        && !hyphen_continues(
            previous.chars.iter().map(|ch| &ch.ch),
            current.chars.iter().map(|ch| &ch.ch),
        )
    {
        return Some("строка кончилась раньше края");
    }
    let indented = if current.rtl {
        block.1 - current.rect.x1
    } else {
        current.rect.x0 - block.0
    };
    if indented > 2.0 {
        return Some("красная строка");
    }
    None
}

/// Отступ меньше этого — не красная строка, а шум измерения, пункты.
const INDENT_EPSILON: f32 = 1.0;

/// Сдвинута ли первая строка абзаца относительно остальных — красная строка.
///
/// У текста слева направо первая строка сдвинута вправо, у текста справа
/// налево — влево.
fn shifted_first_line(lines: &[&FrameLine]) -> bool {
    let Some(first) = lines.first() else {
        return false;
    };
    let Some(rest) = lines.get(1..) else {
        return false;
    };
    if first.rtl {
        let edge = rest
            .iter()
            .map(|line| line.rect.x1)
            .fold(f32::MIN, f32::max);
        first.rect.x1 < edge - INDENT_EPSILON
    } else {
        let edge = rest
            .iter()
            .map(|line| line.rect.x0)
            .fold(f32::MAX, f32::min);
        first.rect.x0 > edge + INDENT_EPSILON
    }
}

/// Отступ первой строки абзаца — «красная строка», пункты.
///
/// Отступ — это сдвиг первой строки относительно остальных строк абзаца:
/// вправо у текста слева направо, влево у текста справа налево. Меряем его по
/// остальным строкам, а не по колонке: у врезки, цитаты и ячейки таблицы все
/// строки сдвинуты одинаково, и красной строки там нет.
///
/// Отступ есть только у текста, который начинается с левого края. У выключенного
/// по центру и по правому краю сдвинутая первая строка вылезла бы за край
/// рамки, а у текста справа налево отступ отсчитывается от правого края.
fn frame_indent(lines: &[&FrameLine], align: TextAlign) -> f32 {
    let Some(first) = lines.first() else {
        return 0.0;
    };
    let Some(rest) = lines.get(1..) else {
        return 0.0;
    };
    let indent = if first.rtl {
        if align == TextAlign::Center {
            return 0.0;
        }
        let edge = rest
            .iter()
            .map(|line| line.rect.x1)
            .fold(f32::MIN, f32::max);
        edge - first.rect.x1
    } else {
        if align != TextAlign::Left && align != TextAlign::Justify {
            return 0.0;
        }
        let edge = rest
            .iter()
            .map(|line| line.rect.x0)
            .fold(f32::MAX, f32::min);
        first.rect.x0 - edge
    };
    if indent < INDENT_EPSILON {
        0.0
    } else {
        indent
    }
}

/// Выравнивание абзаца по геометрии его строк.
///
/// * по формату — строк не меньше трёх, левые края совпадают в пределах
///   1,5 pt, правые — у всех, кроме последней;
/// * по центру — центры всех строк совпадают в пределах 2 pt, а края разные;
/// * по правому краю — правые края совпадают в пределах 1,5 pt, левые разные;
/// * иначе — по левому.
///
/// Красная строка — сдвинутая первая строка — в расчёт левого края не входит:
/// иначе выключенный по формату абзац с отступом читался бы как выключенный
/// по левому краю, и правка ломала бы его выключку.
pub fn detect_frame_align(lines: &[&FrameLine]) -> TextAlign {
    if lines.len() < 2 {
        return TextAlign::Left;
    }
    let spread = |values: &[f32]| {
        let (low, high) = values
            .iter()
            .fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        high - low
    };
    let lefts: Vec<f32> = lines.iter().map(|line| line.rect.x0).collect();
    let rights: Vec<f32> = lines.iter().map(|line| line.rect.x1).collect();
    let centers: Vec<f32> = lines.iter().map(|line| (line.rect.x0 + line.rect.x1) / 2.0).collect();
    // Сдвинутая первая строка — красная строка: её левый край в расчёт не берём.
    let body_lefts: Vec<f32> = if lines.len() >= 2 && !lines[0].rtl && shifted_first_line(lines) {
        lefts[1..].to_vec()
    } else {
        lefts.clone()
    };

    // Правый край у выключки по формату один. Но край строки взят по
    // чернилам, а последний знак у строк разный: у «s» он уже, у запятой
    // шире. Разброс в пару пунктов есть даже у выключенного абзаца — по нему
    // выключку и надо узнавать, а не отвергать.
    let body_flush = frame_flush(&rights[..rights.len() - 1]);
    if lines.len() >= 3 && spread(&body_lefts) <= FRAME_LEFT_TOLERANCE && body_flush {
        return TextAlign::Justify;
    }
    let centered = centers.iter().all(|center| (center - centers[0]).abs() <= 2.0);
    let edges_differ =
        spread(&lefts) > FRAME_LEFT_TOLERANCE || spread(&rights) > FRAME_EDGE_TOLERANCE;
    if centered && edges_differ {
        return TextAlign::Center;
    }
    // Правый край ровный, а левый разный — выключка вправо. Но левый край
    // смотрим без красной строки: у абзаца с отступом она раздвигает строки
    // сама по себе, и абзац читался бы выключенным вправо.
    if frame_flush(&rights) && spread(&body_lefts) > FRAME_LEFT_TOLERANCE {
        return TextAlign::Right;
    }
    TextAlign::Left
}

/// Допуск левого края строки, пункты: он у всех строк один.
const FRAME_LEFT_TOLERANCE: f32 = 1.5;

/// Допуск правого края строки, пункты.
///
/// Край строки — по чернилам, и последний знак у строк разный: у «s» он уже,
/// у запятой шире. Полтора пункта не хватало: выключенный по формату абзац
/// читался как выключенный по левому краю, и правка ломала его выключку.
const FRAME_EDGE_TOLERANCE: f32 = 3.0;

/// Ровный ли край строк: все значения в пределах допуска от середины.
fn frame_flush(values: &[f32]) -> bool {
    if values.is_empty() {
        return false;
    }
    let middle = median_of(values);
    values
        .iter()
        .all(|value| (value - middle).abs() <= FRAME_EDGE_TOLERANCE)
}


/// Собирает спаны абзаца из его строк: границы строк сохраняются переводами
/// строки, невидимые переносы снимаются, одинаково оформленные знаки сливаются
/// в прогоны.
///
/// Граница строки — перевод строки, а не пробел. Набор разложил бы текст заново,
/// по ширине рамки, а документ набирался по ширине колонки: переносы вышли бы
/// другими, строк могло бы стать больше, и рамка сказала бы, что текст не
/// помещается — хотя человек ничего не менял.
pub fn assemble_frame_spans(lines: &[&FrameLine], body_size: f32) -> Vec<InlineSpan> {
    let mut chars: Vec<FrameChar> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            // Хвостовые пробелы строки ничего не решают.
            while chars.last().is_some_and(|c| c.ch.is_whitespace()) {
                chars.pop();
            }
            // Граница строки — перевод строки; оформление берёт у последнего
            // знака строки, как и пробел между словами.
            if !chars.is_empty() {
                let mut brk = chars
                    .last()
                    .cloned()
                    .unwrap_or_else(|| FrameChar::plain('\n', String::new(), body_size));
                brk.ch = '\n';
                brk.rise = 0.0;
                chars.push(brk);
            }
        }
        for c in &line.chars {
            // Управляющие коды (U+0002 вместо дефиса у издателя) и мягкий перенос
            // (U+00AD) не печатаются: в выводе они рисуются «▯».
            if is_control(c.ch) || c.ch == '\u{00AD}' {
                continue;
            }
            chars.push(c.clone());
        }
    }
    while chars.first().is_some_and(|c| c.ch.is_whitespace()) {
        chars.remove(0);
    }
    while chars.last().is_some_and(|c| c.ch.is_whitespace()) {
        chars.pop();
    }

    let mut spans: Vec<InlineSpan> = Vec::new();
    for c in chars {
        let superscript = c.rise > body_size * 0.15 && c.size < body_size * 0.79;
        let subscript = c.rise < -body_size * 0.15 && c.size < body_size * 0.79;
        let color = hex_of(c.color);
        let same = spans.last().is_some_and(|span| {
            span.font == c.font
                && (span.size - c.size).abs() < 0.01
                && span.bold == c.bold
                && span.italic == c.italic
                && span.superscript == superscript
                && span.subscript == subscript
                && span.color == color
                && (span.rise - c.rise).abs() < 0.01
                // Разные ресурсы шрифта, разный `Tz` и разная разрядка — разные
                // прогоны: слить их значит потерять исходное начертание.
                && span.font_resource_name == c.font_resource
                && span.font_object_id == c.font_object
                && (span.original_horizontal_scale - c.horizontal).abs() < 0.01
                && (span.original_char_spacing - c.char_spacing).abs() < 0.001
                && (span.original_word_spacing - c.word_spacing).abs() < 0.001
        });
        match spans.last_mut() {
            Some(span) if same => span.text.push(c.ch),
            _ => spans.push(InlineSpan {
                text: c.ch.to_string(),
                font: c.font,
                size: c.size,
                bold: c.bold,
                italic: c.italic,
                superscript,
                subscript,
                color,
                rise: c.rise,
                underline: false,
                font_resource_name: c.font_resource,
                font_object_id: c.font_object,
                original_horizontal_scale: c.horizontal,
                original_char_spacing: c.char_spacing,
                original_word_spacing: c.word_spacing,
            }),
        }
    }
    spans
}

/// Где лежит строка: в ячейке (номер региона) или в колонке (номер колонки).
fn container_of(line: &FrameLine, columns: &[(f32, f32)], regions: &[FrameRegion]) -> (Option<usize>, usize) {
    let (x, y) = (
        (line.rect.x0 + line.rect.x1) / 2.0,
        (line.rect.y0 + line.rect.y1) / 2.0,
    );
    if let Some(index) = regions.iter().position(|region| {
        x >= region.rect.x0 - 0.5
            && x <= region.rect.x1 + 0.5
            && y >= region.rect.y0 - 0.5
            && y <= region.rect.y1 + 0.5
    }) {
        return (Some(index), 0);
    }
    let column = columns
        .iter()
        .position(|(left, right)| x >= *left - 0.5 && x <= *right + 0.5)
        .unwrap_or(0);
    (None, column)
}

/// Границы колонки или ячейки для строки.
fn bounds_of(region: Option<usize>, column: usize, columns: &[(f32, f32)], regions: &[FrameRegion]) -> (f32, f32) {
    match region {
        Some(index) => {
            let cell = &regions[index];
            (
                cell.rect.x0 + cell.padding[0],
                cell.rect.x1 - cell.padding[1],
            )
        }
        None => columns.get(column).copied().unwrap_or((0.0, 0.0)),
    }
}

/// Рамка по набору строк.
fn draft_of(
    kind: FrameKind,
    region: Option<usize>,
    group: &[usize],
    lines: &[FrameLine],
    column: (f32, f32),
) -> Option<FrameDraft> {
    let members: Vec<&FrameLine> = group.iter().map(|&index| &lines[index]).collect();
    let rect = members.iter().map(|line| line.rect).reduce(union)?;
    let mut sizes: Vec<f32> = members.iter().map(|line| line.size).collect();
    let size = median(&mut sizes).max(0.1);
    let spans = assemble_frame_spans(&members, size);
    if spans.is_empty() {
        return None;
    }
    let text: String = spans.iter().map(|span| span.text.as_str()).collect();
    let mut shows: Vec<usize> = Vec::new();
    for line in &members {
        for show in &line.shows {
            if !shows.contains(show) {
                shows.push(*show);
            }
        }
    }
    let first = members.first()?;
    let alignment = detect_frame_align(&members);
    let indent = frame_indent(&members, alignment);
    Some(FrameDraft {
        kind,
        region,
        lines: group.to_vec(),
        rect,
        column,
        alignment,
        indent,
        line_height: frame_line_height(&members),
        spans,
        text,
        shows,
        editable: members.iter().all(|line| line.editable),
        rtl: first.rtl,
        size,
        font: dominant_font(first),
        color: dominant_color(&members),
        first_baseline: first.baseline,
        // Ячейку или плашку проставляет вызывающий: у него есть их список.
        clip: None,
        furniture: false,
    })
}

/// Область страницы, найденная нейросетью, — в системе строки.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiArea {
    pub kind: AiKind,
    pub score: f32,
    pub rect: Rect,
}

/// Доля площади строки, которая должна лежать в области, чтобы строка к ней
/// привязалась. Меньше — строка считается ничейной и идёт по геометрии.
const AI_CONTAINMENT: f32 = 0.65;

/// Во сколько раз шаг строки может превысить интерлиньяж, чтобы строки
/// остались одним абзацем внутри одной области. Модель не различает два
/// абзаца, разделённых пустой строкой, — это отсекаем сами.
const AI_GAP_FACTOR: f32 = 1.8;

/// Площадь пересечения двух рамок.
fn overlap_area(a: Rect, b: Rect) -> f32 {
    let width = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let height = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    width * height
}

/// Привязка строк к областям нейросети: номер области или `None`.
///
/// Строка привязывается к области, внутри которой лежит не меньше
/// [`AI_CONTAINMENT`] её площади; из нескольких таких берётся та, что покрывает
/// больше, а при равенстве — более уверенная.
pub fn bind_ai(lines: &[FrameLine], areas: &[AiArea]) -> Vec<Option<usize>> {
    lines
        .iter()
        .map(|line| {
            let own = line.rect.width() * line.rect.height();
            if own <= 0.0 || areas.is_empty() {
                return None;
            }
            let mut best: Option<(usize, f32, f32)> = None;
            for (index, area) in areas.iter().enumerate() {
                let share = overlap_area(line.rect, area.rect) / own;
                if share < AI_CONTAINMENT {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((_, best_share, best_score)) => {
                        share > best_share + 1e-3
                            || ((share - best_share).abs() <= 1e-3 && area.score > best_score)
                    }
                };
                if better {
                    best = Some((index, share, area.score));
                }
            }
            best.map(|(index, _, _)| index)
        })
        .collect()
}

/// Продолжает ли строка блок внутри одной области нейросети.
///
/// Правила абзаца здесь не нужны: область уже сказала, что это один кусок
/// текста. Остаётся отсечь разрывы, которых модель не видит.
fn continues_area(previous: &FrameLine, current: &FrameLine, line_height: f32) -> bool {
    if previous.direction != current.direction || previous.rtl != current.rtl {
        return false;
    }
    let gap = previous.baseline - current.baseline;
    gap > 0.0 && gap <= line_height * AI_GAP_FACTOR
}

/// Собирает рамки-абзацы: строки колонки склеиваются по правилам абзаца, все
/// строки ячейки таблицы — в один блок, строки плашки — по правилам абзаца.
///
/// `columns` — границы колонок страницы, `regions` — ячейки таблиц и плашки;
/// и то и другое в системе строки. Строки разных колонок не склеиваются.
pub fn build_frames(lines: &[FrameLine], columns: &[(f32, f32)], regions: &[FrameRegion]) -> Vec<FrameDraft> {
    group_frames(lines, columns, regions, &[], &[])
}

/// То же, но строки, привязанные к областям нейросети, склеиваются по областям.
///
/// Строки без области, а также строки внутри таблиц и картинок идут по
/// геометрии — как в [`build_frames`].
pub fn build_frames_ai(
    lines: &[FrameLine],
    columns: &[(f32, f32)],
    regions: &[FrameRegion],
    areas: &[AiArea],
    bound: &[Option<usize>],
) -> Vec<FrameDraft> {
    group_frames(lines, columns, regions, areas, bound)
}

fn group_frames(
    lines: &[FrameLine],
    columns: &[(f32, f32)],
    regions: &[FrameRegion],
    areas: &[AiArea],
    bound: &[Option<usize>],
) -> Vec<FrameDraft> {
    // (ячейка или плашка, колонка, область нейросети, строки)
    let mut groups: Vec<(Option<usize>, usize, Option<usize>, Vec<usize>)> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let (region, column) = container_of(line, columns, regions);
        // Ячейка таблицы: все её строки — один редактируемый блок.
        if region.is_some_and(|r| regions[r].kind == FrameKind::TableCell) {
            match groups.iter_mut().find(|(known, _, _, _)| *known == region) {
                Some((_, _, _, group)) => group.push(index),
                None => groups.push((region, column, None, vec![index])),
            }
            continue;
        }
        // Область учитывается, только если она годится для группировки строк.
        let area = bound
            .get(index)
            .copied()
            .flatten()
            .filter(|&known| areas[known].kind.groups_lines());
        let host = groups
            .iter()
            .rposition(|(known_region, known_column, known_area, group)| {
                if *known_region != region || *known_column != column || *known_area != area {
                    return false;
                }
                let members: Vec<&FrameLine> = group.iter().map(|&i| &lines[i]).collect();
                let block = members.iter().fold((f32::MAX, f32::MIN), |(lo, hi), line| {
                    (lo.min(line.rect.x0), hi.max(line.rect.x1))
                });
                let Some(previous) = members.last() else {
                    return false;
                };
                let line_height = frame_line_height(&members);
                match area {
                    Some(_) => continues_area(previous, line, line_height),
                    None => continues_frame(previous, line, block, line_height),
                }
            });
        match host {
            Some(at) => groups[at].3.push(index),
            None => groups.push((region, column, area, vec![index])),
        }
    }

    groups
        .into_iter()
        .filter_map(|(region, column, area, group)| {
            let kind = match region.map(|r| regions[r].kind) {
                Some(FrameKind::TableCell) => FrameKind::TableCell,
                Some(_) => FrameKind::CalloutLine,
                None => FrameKind::Paragraph,
            };
            let bounds = bounds_of(region, column, columns, regions);
            let mut draft = draft_of(kind, region, &group, lines, bounds)?;
            draft.clip = region.map(|r| regions[r].rect);
            draft.furniture = area.is_some_and(|known| areas[known].kind == AiKind::Furniture);
            Some(draft)
        })
        .collect()
}

/// Рамки-строки: по одной на каждую физическую строку — режим «Строка».
pub fn build_line_frames(lines: &[FrameLine], columns: &[(f32, f32)], regions: &[FrameRegion]) -> Vec<FrameDraft> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let (region, column) = container_of(line, columns, regions);
            let bounds = bounds_of(region, column, columns, regions);
            let mut draft = draft_of(FrameKind::SingleLine, region, &[index], lines, bounds)?;
            draft.clip = region.map(|r| regions[r].rect);
            Some(draft)
        })
        .collect()
}

/// Рамка одной строки — для строк, которые не ложатся в общий поток
/// (повёрнутые подписи на полях): у них нет ни колонки, ни соседей.
pub fn single_line_frame(line: &FrameLine) -> Option<FrameDraft> {
    let lines = std::slice::from_ref(line);
    draft_of(
        FrameKind::SingleLine,
        None,
        &[0],
        lines,
        (line.rect.x0, line.rect.x1),
    )
}

/// Номера рамок ниже в той же колонке, в порядке чтения — до конца колонки
/// или до первой ячейки таблицы либо плашки.
pub fn following_in_column(frames: &[FrameDraft], index: usize) -> Vec<usize> {
    let Some(current) = frames.get(index) else {
        return Vec::new();
    };
    if current.region.is_some() || current.furniture {
        return Vec::new();
    }
    let mut below: Vec<usize> = (0..frames.len())
        .filter(|&other| other != index)
        .filter(|&other| !frames[other].furniture)
        .filter(|&other| {
            let frame = &frames[other];
            let shared = (frame.column.1.min(current.column.1) - frame.column.0.max(current.column.0)).max(0.0);
            let narrow = (frame.column.1 - frame.column.0).min(current.column.1 - current.column.0).max(0.01);
            shared / narrow > 0.5 && frame.rect.y1 <= current.rect.y0 + 0.5
        })
        .collect();
    below.sort_by(|a, b| frames[*b].rect.y1.total_cmp(&frames[*a].rect.y1));
    let mut out = Vec::new();
    for other in below {
        if frames[other].region.is_some() {
            break;
        }
        out.push(other);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Строка рамки для проверки областей: текст, левый край, базовая линия,
    /// кегль. Ширина — полкегля на знак.
    fn ai_line(text: &str, x0: f32, baseline: f32, size: f32) -> FrameLine {
        let width = text.chars().count() as f32 * size * 0.5;
        let chars: Vec<FrameChar> = text
            .chars()
            .map(|ch| FrameChar::plain(ch, "Arial", size))
            .collect();
        FrameLine {
            chars,
            rect: Rect::new(x0, baseline, x0 + width, baseline + size * 0.7),
            baseline,
            size,
            rtl: false,
            direction: Direction::Right,
            shows: vec![0],
            editable: true,
        }
    }

    /// Область нейросети в системе строки.
    fn ai_area(kind: AiKind, x0: f32, y0: f32, x1: f32, y1: f32) -> AiArea {
        AiArea {
            kind,
            score: 0.9,
            rect: Rect::new(x0, y0, x1, y1),
        }
    }

    #[test]
    fn a_line_inside_an_area_is_bound_to_it() {
        let lines = vec![ai_line("alpha", 100.0, 700.0, 10.0)];
        let areas = vec![ai_area(AiKind::Body, 90.0, 690.0, 400.0, 720.0)];
        assert_eq!(bind_ai(&lines, &areas), vec![Some(0)]);
    }

    #[test]
    fn a_line_mostly_outside_is_left_to_geometry() {
        // Строка шириной 25 pt, область покрывает 10 pt из них — меньше порога.
        let lines = vec![ai_line("alpha", 100.0, 700.0, 10.0)];
        let areas = vec![ai_area(AiKind::Body, 100.0, 690.0, 110.0, 720.0)];
        assert_eq!(bind_ai(&lines, &areas), vec![None]);
    }

    #[test]
    fn a_heading_and_a_paragraph_do_not_merge() {
        let lines = vec![
            ai_line("Title", 100.0, 720.0, 14.0),
            ai_line("body text", 100.0, 700.0, 10.0),
        ];
        let areas = vec![
            ai_area(AiKind::Heading, 90.0, 712.0, 400.0, 740.0),
            ai_area(AiKind::Body, 90.0, 690.0, 400.0, 710.0),
        ];
        let bound = bind_ai(&lines, &areas);
        assert_eq!(bound, vec![Some(0), Some(1)]);
        let drafts = build_frames_ai(&lines, &[(90.0, 400.0)], &[], &areas, &bound);
        assert_eq!(drafts.len(), 2, "заголовок и абзац слились");
    }

    #[test]
    fn two_paragraphs_in_one_area_stay_apart() {
        // Модель не различает абзацы, разделённые пустой строкой: разрыв
        // отсекает шаг строки, который намного больше интерлиньяжа.
        let lines = vec![
            ai_line("first", 100.0, 700.0, 10.0),
            ai_line("second", 100.0, 688.0, 10.0),
            ai_line("third", 100.0, 660.0, 10.0),
        ];
        let areas = vec![ai_area(AiKind::Body, 90.0, 650.0, 400.0, 720.0)];
        let bound = bind_ai(&lines, &areas);
        let drafts = build_frames_ai(&lines, &[(90.0, 400.0)], &[], &areas, &bound);
        assert_eq!(drafts.len(), 2, "абзацы слились: {drafts:?}");
        assert_eq!(drafts[0].lines.len(), 2);
        assert_eq!(drafts[1].lines.len(), 1);
    }

    #[test]
    fn a_footer_is_not_pushed_by_a_growing_paragraph() {
        let lines = vec![
            ai_line("paragraph", 100.0, 700.0, 10.0),
            ai_line("footer", 100.0, 60.0, 8.0),
        ];
        let areas = vec![
            ai_area(AiKind::Body, 90.0, 690.0, 400.0, 710.0),
            ai_area(AiKind::Furniture, 90.0, 55.0, 400.0, 70.0),
        ];
        let bound = bind_ai(&lines, &areas);
        let drafts = build_frames_ai(&lines, &[(90.0, 400.0)], &[], &areas, &bound);
        assert_eq!(drafts.len(), 2);
        assert!(!drafts[0].furniture);
        assert!(drafts[1].furniture, "колонтитул не помечен");
        assert!(
            following_in_column(&drafts, 0).is_empty(),
            "колонтитул попал в список сдвигаемых"
        );
    }

    #[test]
    fn a_table_area_falls_back_to_geometry() {
        // Строки длинные: иначе геометрия сама не склеила бы их, и тест не
        // отличил бы «отдали геометрии» от «склеили по области».
        let long = "a".repeat(60);
        let lines = vec![
            ai_line(&long, 100.0, 700.0, 10.0),
            ai_line(&long, 100.0, 688.0, 10.0),
        ];
        let areas = vec![ai_area(AiKind::Table, 90.0, 680.0, 400.0, 710.0)];
        let bound = bind_ai(&lines, &areas);
        assert_eq!(bound, vec![Some(0), Some(0)]);
        let drafts = build_frames_ai(&lines, &[(90.0, 400.0)], &[], &areas, &bound);
        assert_eq!(drafts.len(), 1);
        assert!(!drafts[0].furniture);
    }

    #[test]
    fn without_areas_the_frames_are_the_geometric_ones() {
        let lines = vec![
            ai_line("first", 100.0, 700.0, 10.0),
            ai_line("second", 100.0, 688.0, 10.0),
        ];
        let by_geometry = build_frames(&lines, &[(90.0, 400.0)], &[]);
        let by_empty_ai = build_frames_ai(&lines, &[(90.0, 400.0)], &[], &[], &[]);
        assert_eq!(by_geometry.len(), by_empty_ai.len());
    }

    fn line(text: &str, x0: f32, baseline: f32, size: f32) -> Line {
        let mut glyphs = Vec::new();
        let mut x = x0;
        for ch in text.chars() {
            let width = size * 0.5;
            glyphs.push(Glyph {
                ch,
                rect: Rect::new(x, baseline, x + width, baseline + size * 0.7),
                baseline,
                size,
                font: "Arial".into(),
                bold: false,
                italic: false,
                serif: false,
                color: Rgb::default(),
                direction: Direction::Right,
                order: glyphs.len(),
            });
            x += width;
        }
        Line {
            rect: Rect::new(x0, baseline, x, baseline + size * 0.7),
            baseline,
            size,
            glyphs,
            rtl: false,
            column: None,
        }
    }

    /// Строка справа налево: правилам абзаца нужны только рамка и направление.
    fn rtl_line(x0: f32, x1: f32, baseline: f32, size: f32) -> Line {
        Line {
            glyphs: Vec::new(),
            rect: Rect::new(x0, baseline, x1, baseline + size * 0.7),
            baseline,
            size,
            rtl: true,
            column: None,
        }
    }

    /// Знак кеглем 10 на базовой линии 700; `order` — его место в потоке.
    fn glyph_at(ch: char, x0: f32, x1: f32, order: usize) -> Glyph {
        Glyph {
            ch,
            rect: Rect::new(x0, 700.0, x1, 707.0),
            baseline: 700.0,
            size: 10.0,
            font: "Arial".into(),
            bold: false,
            italic: false,
            serif: false,
            color: Rgb::default(),
            direction: Direction::Right,
            order,
        }
    }

    #[test]
    fn formula_fonts_recognised() {
        assert!(is_formula_font("CMMI10"));
        assert!(is_formula_font("MSAM10"));
        assert!(is_formula_font("rsfs10"));
        // Обычный текст Computer Modern — не формула, иначе непереводимой
        // окажется вся статья из LaTeX.
        assert!(!is_formula_font("CMR10"));
        assert!(!is_formula_font("Arial"));
        assert!(!is_formula_font("TimesNewRomanPSMT"));
    }

    #[test]
    fn columns_are_not_merged() {
        // Две строки на соседних базовых линиях, но в разных колонках.
        let left = line("левая колонка", 50.0, 700.0, 10.0);
        let right = line("правая колонка", 320.0, 688.0, 10.0);
        assert!(!continues_paragraph(&left, &right, left.rect.x0, left.rect.x1));
    }

    #[test]
    fn short_line_ends_paragraph() {
        // Первая строка кончилась далеко от правого края — абзац закрыт.
        let first = line("конец абзаца.", 50.0, 700.0, 10.0);
        let second = line("Новый абзац начинается тут", 50.0, 688.0, 10.0);
        assert!(!continues_paragraph(&first, &second, 50.0, 400.0));
        // А если строка дотянула до края — тот же абзац.
        assert!(continues_paragraph(&first, &second, 50.0, first.rect.x1));
    }

    #[test]
    fn big_gap_ends_paragraph() {
        let first = line("строка", 50.0, 700.0, 10.0);
        let far = line("через пустую строку", 50.0, 660.0, 10.0);
        assert!(!continues_paragraph(&first, &far, 50.0, first.rect.x1));
    }

    #[test]
    fn superscript_becomes_fragment() {
        let mut body = line("текст", 50.0, 700.0, 10.0);
        // Приписываем цифру сноски: мельче и выше базовой линии.
        body.glyphs.push(Glyph {
            ch: '7',
            rect: Rect::new(78.0, 705.0, 81.0, 710.0),
            baseline: 705.0,
            size: 6.0,
            font: "Arial".into(),
            bold: false,
            italic: false,
            serif: false,
            color: Rgb::default(),
            direction: Direction::Right,
            order: 5,
        });
        let refs = vec![&body];
        let (text, fragments, formula, _) = assemble(&refs, 10.0);
        assert!(text.contains("{v0}"), "получили: {text}");
        assert_eq!(fragments.len(), 1);
        assert_eq!(fragments[0].text, "7");
        assert!(!formula);
    }

    #[test]
    fn lines_join_into_one_sentence() {
        let first = line("начало", 50.0, 700.0, 10.0);
        let second = line("продолжение", 50.0, 688.0, 10.0);
        let refs = vec![&first, &second];
        let (text, _, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "начало продолжение");
    }

    #[test]
    fn an_arabic_line_is_read_from_the_right() {
        // «مَرحبا لاختبار 2024» так, как его отдаёт PDFium: поток — в порядке
        // чтения, на странице — справа налево, а число слева и слева направо.
        // Огласовка стоит над «م», а «لا» — один глиф с одной рамкой на две
        // буквы: по положению их порядок не восстановить. И PDFium отдаёт
        // их задом наперёд, «ا» раньше «ل», — так он прочёл настоящий перевод.
        let glyphs = vec![
            glyph_at('م', 195.0, 200.0, 0),
            glyph_at('\u{064E}', 196.0, 199.0, 1),
            glyph_at('ر', 190.0, 195.0, 2),
            glyph_at('ح', 185.0, 190.0, 3),
            glyph_at('ب', 180.0, 185.0, 4),
            glyph_at('ا', 175.0, 180.0, 5),
            glyph_at(' ', 172.0, 175.0, 6),
            glyph_at('ا', 162.0, 172.0, 7),
            glyph_at('ل', 162.0, 172.0, 8),
            glyph_at('خ', 157.0, 162.0, 9),
            glyph_at('ت', 152.0, 157.0, 10),
            glyph_at('ب', 147.0, 152.0, 11),
            glyph_at('ا', 142.0, 147.0, 12),
            glyph_at('ر', 137.0, 142.0, 13),
            glyph_at(' ', 134.0, 137.0, 14),
            glyph_at('2', 110.0, 115.0, 15),
            glyph_at('0', 115.0, 120.0, 16),
            glyph_at('2', 120.0, 125.0, 17),
            glyph_at('4', 125.0, 130.0, 18),
        ];
        let mut lines = group_lines(glyphs, Direction::Right);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].rtl);
        let (text, fragments, _, _) = assemble(&[&lines[0]], 10.0);
        assert_eq!(text, "م\u{064E}رحبا لاختبار 2024");
        assert!(fragments.is_empty());

        // Без пробелов в потоке слова разделяет разрыв — с той стороны, где
        // стоит следующая буква.
        lines[0].glyphs.retain(|g| !g.ch.is_whitespace());
        let (text, _, _, _) = assemble(&[&lines[0]], 10.0);
        assert_eq!(text, "م\u{064E}رحبا لاختبار 2024");
    }

    #[test]
    fn a_latin_line_keeps_its_order() {
        // Поток вразнобой: второе слово записано первым. Порядок решает
        // положение на странице, как и прежде.
        let world = "world".chars().enumerate().map(|(i, ch)| {
            let x = 80.0 + i as f32 * 5.0;
            glyph_at(ch, x, x + 5.0, i)
        });
        let hello = "Hello".chars().enumerate().map(|(i, ch)| {
            let x = 50.0 + i as f32 * 5.0;
            glyph_at(ch, x, x + 5.0, 5 + i)
        });
        let lines = group_lines(world.chain(hello).collect(), Direction::Right);
        assert!(!lines[0].rtl);
        let (text, _, _, _) = assemble(&[&lines[0]], 10.0);
        assert_eq!(text, "Hello world");
    }

    #[test]
    fn an_arabic_paragraph_ends_on_the_left() {
        // Строки справа налево прижаты к правому краю. Короткая последняя
        // строка абзаца — его конец, а не красная строка следующего.
        let full = rtl_line(50.0, 400.0, 700.0, 10.0);
        let last = rtl_line(300.0, 400.0, 688.0, 10.0);
        assert!(continues_paragraph(&full, &last, 50.0, 400.0));
        // Следом начинается новый абзац: строка кончилась далеко от левого
        // края.
        let next = rtl_line(50.0, 400.0, 676.0, 10.0);
        assert!(!continues_paragraph(&last, &next, 50.0, 400.0));
        // Красная строка справа налево — отступ справа.
        let indented = rtl_line(50.0, 380.0, 688.0, 10.0);
        assert!(!continues_paragraph(&full, &indented, 50.0, 400.0));
    }

    const DIRECTIONS: [Direction; 4] = [Direction::Right, Direction::Up, Direction::Left, Direction::Down];

    #[test]
    fn the_text_matrix_takes_the_line_space_back_to_the_page() {
        // Отрисовка ставит строку матрицей `line_to_page`, а рамки переводит
        // `from_line_space`. Разойдись они — перевод лёг бы не туда, где его
        // вписывали, и мимо снятого оригинала.
        for direction in DIRECTIONS {
            let [a, b, c, d] = line_to_page(direction);
            for (x, y) in [(37.0f32, 11.0f32), (-5.0, 420.0), (300.0, -250.0)] {
                let expected = direction.from_line_space(Rect::new(x, y, x, y));
                let (px, py) = (a * x + c * y, b * x + d * y);
                assert!(
                    (px - expected.x0).abs() < 1e-4 && (py - expected.y0).abs() < 1e-4,
                    "{direction:?}: ({x}, {y}) → ({px}, {py}), а рамки ведут в {expected:?}"
                );
            }
            // Определитель единица: поворот, а не зеркало и не масштаб.
            assert!((a * d - b * c - 1.0).abs() < 1e-6, "{direction:?}");
        }
    }

    #[test]
    fn a_paragraph_along_y_keeps_its_line_space_and_returns_its_frame_to_the_page() {
        // Строка вдоль +Y: точка страницы (x, y) в системе строки — (y, −x).
        // Две строки по базовым линиям x = 100 и x = 112 страницы — то есть
        // −100 и −112 в системе строки — начинаются на высоте 300.
        let first = line("строка вдоль оси", 300.0, -100.0, 10.0);
        let second = line("и вторая под ней", 300.0, -112.0, 10.0);
        let blocks = paragraphs(&[first.clone(), second.clone()], Direction::Up, 3);

        assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
        let block = &blocks[0];
        assert_eq!(block.direction, Direction::Up);
        assert_eq!(block.text, "строка вдоль оси и вторая под ней");
        assert_eq!(block.line_count, 2);
        // Вёрстка — в системе строки: базовая линия, интерлиньяж, выравнивание.
        assert_eq!(block.first_baseline, -100.0);
        assert!((block.leading - 12.0).abs() < 1e-4);
        assert_eq!(block.align, Align::Justify);
        // Рамка — в собственных координатах страницы: узкая по X, длинная по Y.
        let along = union(first.rect, second.rect);
        assert_eq!(block.line_rect(), along);
        assert_eq!(block.rect, Rect::new(-along.y1, along.x0, -along.y0, along.x1));
        assert!(block.rect.height() > block.rect.width() * 3.0, "{:?}", block.rect);
    }

    #[test]
    fn the_upright_direction_is_read_first() {
        // Подпись на полях идёт после основного текста, даже если в потоке
        // она раньше; на альбомном листе с `/Rotate 90` прямо стоит строка
        // вдоль +Y, и первой идёт она.
        let mut glyphs: Vec<Glyph> = "подпись".chars().enumerate().map(|(i, ch)| {
            let mut glyph = glyph_at(ch, i as f32 * 5.0, i as f32 * 5.0 + 5.0, i);
            glyph.direction = Direction::Up;
            glyph
        }).collect();
        glyphs.extend("текст".chars().enumerate().map(|(i, ch)| glyph_at(ch, i as f32 * 5.0, i as f32 * 5.0 + 5.0, 7 + i)));

        let order = |upright| by_direction(glyphs.clone(), upright).into_iter().map(|(d, _)| d).collect::<Vec<_>>();
        assert_eq!(order(Direction::Right), [Direction::Right, Direction::Up]);
        assert_eq!(order(Direction::Up), [Direction::Up, Direction::Right]);
        // Ни одна группа прямо не стоит — крупная раньше мелкой.
        assert_eq!(order(Direction::Left), [Direction::Up, Direction::Right]);
    }

    /// Регион из заливок ячеек — как его строит `regions::regions_of`.
    fn region_of(cells: &[(f32, f32, f32, f32)]) -> Region {
        let fills: Vec<regions::Fill> = cells
            .iter()
            .map(|&(x0, y0, x1, y1)| regions::Fill {
                rect: Rect::new(x0, y0, x1, y1),
                color: Rgb::default(),
            })
            .collect();
        regions::regions_of(&fills, Rect::new(0.0, 0.0, 595.0, 842.0))
            .remove(0)
    }

    #[test]
    fn cells_of_one_row_are_separate_blocks() {
        let region = region_of(&[(100.0, 600.0, 200.0, 650.0), (200.0, 600.0, 300.0, 650.0)]);
        let left = line("Yes", 110.0, 620.0, 9.0);
        let right = line("No", 210.0, 620.0, 9.0);
        let glyphs: Vec<Glyph> = left.glyphs.into_iter().chain(right.glyphs).collect();

        let blocks = region_blocks(&region, glyphs, Direction::Right, 1);
        assert_eq!(blocks.len(), 2, "{:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
        assert_eq!(blocks[0].text, "Yes");
        assert_eq!(blocks[1].text, "No");
        assert_eq!(blocks[0].cell.map(|cell| cell.rect), Some(region.cells[0].rect));
        assert_eq!(blocks[1].cell.map(|cell| cell.rect), Some(region.cells[1].rect));
        // Отступ текста от краёв ячейки взят у оригинала.
        let padding = blocks[0].cell.expect("ячейка").padding;
        assert!((padding[0] - 10.0).abs() < 1e-3, "{padding:?}");
    }

    #[test]
    fn a_caption_across_the_cells_stays_one_block() {
        let region = region_of(&[(100.0, 600.0, 200.0, 650.0), (200.0, 600.0, 300.0, 650.0)]);
        // Подпись идёт через границу ячеек без просвета.
        let caption = line("Total CV Untreated LDL-C", 150.0, 620.0, 9.0);

        let blocks = region_blocks(&region, caption.glyphs, Direction::Right, 1);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "Total CV Untreated LDL-C");
        assert!(blocks[0].cell.is_none());
    }

    #[test]
    fn text_outside_a_region_stays_in_the_page_flow() {
        let region = region_of(&[(100.0, 600.0, 200.0, 650.0), (200.0, 600.0, 300.0, 650.0)]);
        let inside = line("Yes", 110.0, 620.0, 9.0);
        let outside = line("Обычный абзац", 100.0, 500.0, 9.0);
        let glyphs: Vec<Glyph> = inside.glyphs.into_iter().chain(outside.glyphs).collect();

        let (in_regions, rest) = split_by_regions(glyphs, &[region]);
        assert_eq!(in_regions.len(), 1);
        assert_eq!(in_regions[0].1.len(), 3);
        assert_eq!(rest.len(), "Обычный абзац".chars().count());
    }

    #[test]
    fn the_dominant_style_wins_over_the_first_glyph() {
        let mut bold = line("Метка", 100.0, 700.0, 10.0);
        for glyph in &mut bold.glyphs {
            glyph.bold = true;
        }
        let plain = line("и обычный текст абзаца", 140.0, 700.0, 10.0);
        let (family, _) = dominant_style(&[&bold, &plain]);
        assert_eq!(family, FontFamily::Sans);

        let (family, _) = dominant_style(&[&bold]);
        assert_eq!(family, FontFamily::SansBold);
    }

    #[test]
    fn a_run_of_another_style_is_kept() {
        let mut bold = line("Yes", 100.0, 700.0, 10.0);
        for glyph in &mut bold.glyphs {
            glyph.bold = true;
        }
        let plain = line("or no", 130.0, 700.0, 10.0);
        let lines = [bold, plain];
        let refs: Vec<&Line> = lines.iter().collect();

        let (text, _, _, runs) = assemble(&refs, 10.0);
        assert_eq!(text, "Yes or no");
        let family = dominant_style(&refs).0;
        let styles: Vec<StyleRun> = runs
            .into_iter()
            .filter(|run| run.family != family)
            .collect();
        assert_eq!(styles.len(), 1);
        assert_eq!((styles[0].from, styles[0].to), (0, 3));
        assert_eq!(styles[0].family, FontFamily::SansBold);
    }

    /// Слово, начавшееся после разрыва, теряло первый знак: он не попадал ни
    /// в одно слово, и при разрыве по колонкам уезжал в чужую колонку.
    #[test]
    fn a_word_after_a_gap_keeps_its_first_glyph() {
        // «ab» и «cd» разделяет только разрыв — пробела в потоке нет.
        let mut left = line("ab", 50.0, 700.0, 10.0);
        let right = line("cd", 100.0, 700.0, 10.0);
        left.glyphs.extend(right.glyphs.iter().cloned());
        left.rect = union(left.rect, right.rect);

        let words = words_of(&left);
        assert_eq!(words.len(), 2, "{words:?}");
        assert_eq!(words[0].from, 0);
        assert_eq!(words[1].from, 2, "первый знак второго слова потерян");
        let second: String = left.glyphs[words[1].from..]
            .iter()
            .map(|glyph| glyph.ch)
            .collect();
        assert_eq!(second, "cd");
    }

    /// Мягкий перенос в конце строки: слово склеивается обратно, а дефис
    /// издателя (U+0002) не попадает ни в перевод, ни в вывод.
    #[test]
    fn a_soft_hyphen_joins_the_word() {
        let first = line("prepar\u{2}", 50.0, 700.0, 10.0);
        let second = line("ation of text", 50.0, 688.0, 10.0);
        let lines = [first, second];
        let refs: Vec<&Line> = lines.iter().collect();

        let (text, _, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "preparation of text");
    }

    /// Дефис после заглавной буквы — часть слова: «LDL-C-» + «lowering».
    #[test]
    fn a_compound_hyphen_survives_the_join() {
        let first = line("LDL-C-", 50.0, 700.0, 10.0);
        let second = line("lowering therapies", 50.0, 688.0, 10.0);
        let lines = [first, second];
        let refs: Vec<&Line> = lines.iter().collect();

        let (text, _, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "LDL-C-lowering therapies");
    }

    /// В адресе дефис настоящий: «Clinical-Practice-» + «Guidelines».
    #[test]
    fn a_path_keeps_its_hyphen() {
        let first = line("lines/Clinical-Practice-", 50.0, 700.0, 10.0);
        let second = line("Guidelines/de", 50.0, 688.0, 10.0);
        let lines = [first, second];
        let refs: Vec<&Line> = lines.iter().collect();

        let (text, _, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "lines/Clinical-Practice-Guidelines/de");
    }

    /// Тире с пробелом перед ним — не перенос: строки склеиваются пробелом.
    #[test]
    fn a_dash_with_a_space_is_not_a_hyphen() {
        let first = line("слово -", 50.0, 700.0, 10.0);
        let second = line("дальше", 50.0, 688.0, 10.0);
        let lines = [first, second];
        let refs: Vec<&Line> = lines.iter().collect();

        let (text, _, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "слово - дальше");
    }

    /// Управляющий знак в середине строки до переводчика не доходит.
    #[test]
    fn a_control_character_never_reaches_the_text() {
        let only = line("ab\u{2}cd", 50.0, 700.0, 10.0);
        let lines = [only];
        let refs: Vec<&Line> = lines.iter().collect();

        let (text, _, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "abcd");
    }


    /// Столбцы таблицы считаются по полосам её ячеек.
    ///
    /// Две полосы — два столбца, и такую «таблицу» перевод в ячейки не
    /// разбирает: две колонки страницы от таблицы из двух столбцов
    /// неотличимы.
    #[test]
    fn a_table_is_counted_by_its_column_bands() {
        let cell = |x0: f32, x1: f32| regions::Cell {
            rect: Rect::new(x0, 0.0, x1, 10.0),
            slot: Rect::new(x0, 0.0, x1, 10.0),
            fill: Rgb::default(),
            skip_translate: false,
        };
        let region = |cells: Vec<regions::Cell>| Region {
            kind: regions::RegionKind::Table,
            rect: Rect::new(0.0, 0.0, 100.0, 100.0),
            cells,
        };
        assert_eq!(
            grid_columns(&region(vec![cell(0.0, 10.0), cell(20.0, 30.0)])),
            2
        );
        assert_eq!(
            grid_columns(&region(vec![
                cell(0.0, 10.0),
                cell(0.0, 10.0),
                cell(20.0, 30.0)
            ])),
            2
        );
        assert_eq!(
            grid_columns(&region(vec![
                cell(0.0, 10.0),
                cell(20.0, 30.0),
                cell(40.0, 50.0)
            ])),
            3
        );
    }

    #[test]
    fn a_line_learns_the_gutter_of_its_column() {
        // Две колонки по пять строк и заголовок во всю ширину над ними. Строки
        // приходят целиком — так их видит текстовый слой до разрыва по колонкам.
        let mut lines: Vec<Line> = vec![line(
            "Заголовок на всю ширину страницы, который идёт через обе колонки",
            50.0,
            720.0,
            12.0,
        )];
        // Строки в колонках — длинные: колонка текста состоит из многих слов,
        // а короткий отрезок строки (до четырёх слов) неотличим от ячейки
        // таблицы, и детектор принял бы две колонки за таблицу.
        for index in 0..5 {
            let y = 700.0 - index as f32 * 12.0;
            let left = line("левая колонка текста этой страницы", 50.0, y, 10.0);
            let right = line("правая колонка текста этой страницы", 320.0, y, 10.0);
            lines.push(Line {
                glyphs: left.glyphs.into_iter().chain(right.glyphs).collect(),
                rect: union(left.rect, right.rect),
                baseline: y,
                size: 10.0,
                rtl: false,
                column: None,
            });
        }
        let spans: Vec<Vec<WordSpan>> = lines.iter().map(words_of).collect();
        let probe = probe_rows(&lines, &spans, Direction::Right);
        split_columns(&mut lines, Direction::Right, &spans, &probe);

        let (mut left_limited, mut right_limited) = (0, 0);
        for line in &lines {
            let column = line.column;
            if line.rect.x0 < 100.0 && line.rect.x1 > 300.0 {
                assert!(column.is_none(), "строка через колонки пределов не имеет");
            } else if line.rect.x1 < 300.0 {
                let column = column.expect("у левой колонки есть коридор");
                assert_eq!(column.min_x, f32::MIN);
                assert!(column.max_x > 100.0 && column.max_x < 320.0, "{column:?}");
                left_limited += 1;
            } else {
                let column = column.expect("у правой колонки есть коридор");
                assert_eq!(column.max_x, f32::MAX);
                assert!(column.min_x > 100.0 && column.min_x < 340.0, "{column:?}");
                right_limited += 1;
            }
        }
        assert_eq!(left_limited, 5);
        assert_eq!(right_limited, 5);
    }

    /// Две колонки текста: порядок чтения — колонка 1 целиком, потом колонка 2.
    ///
    /// Абзацы сортируются по полосе, колонке и положению на листе. По одному
    /// положению колонки перемешались бы: человек прочитал бы страницу
    /// зигзагом, а переводчик отдал бы куски вразнобой.
    #[test]
    fn две_колонки_читаются_по_очереди() {
        // План разбивки — с настоящей страницы: строка идёт через обе
        // колонки, и разбивка ищет коридор между ними.
        let mut строки: Vec<Line> = Vec::new();
        for index in 0..5 {
            let y = 700.0 - index as f32 * 12.0;
            let left = line("левая колонка текста этой страницы", 50.0, y, 10.0);
            let right = line("правая колонка текста этой страницы", 320.0, y, 10.0);
            строки.push(Line {
                glyphs: left.glyphs.into_iter().chain(right.glyphs).collect(),
                rect: union(left.rect, right.rect),
                baseline: y,
                size: 10.0,
                rtl: false,
                column: None,
            });
        }
        let spans: Vec<Vec<WordSpan>> = строки.iter().map(words_of).collect();
        let probe = probe_rows(&строки, &spans, Direction::Right);
        let plan = split_columns(&mut строки, Direction::Right, &spans, &probe);
        assert_eq!(plan.count, 2, "страница должна разделиться на две колонки");
        let plans = vec![(Direction::Right, plan)];

        // Абзацы: правая колонка стоит выше левой — по одному положению на
        // листе она встала бы первой, и порядок чтения сломался бы.
        let абзацы = vec![
            line("левая колонка текста этой страницы", 50.0, 700.0, 10.0),
            line("правая колонка текста этой страницы", 320.0, 800.0, 10.0),
        ];
        let mut blocks = paragraphs(&абзацы, Direction::Right, 1);
        assert_eq!(blocks.len(), 2, "каждая колонка должна дать свой абзац");
        blocks.sort_by(|a, b| by_reading_order(a, b, &plans));
        assert!(
            blocks[0].text.contains("левая"),
            "первым должен идти абзац левой колонки: {:?}",
            blocks[0].text
        );
        assert!(
            blocks[1].text.contains("правая"),
            "вторым — абзац правой колонки: {:?}",
            blocks[1].text
        );
        // Правая колонка начинается выше: по одному положению на листе она
        // встала бы первой — порядок чтения сломался бы.
        assert!(
            blocks[0].rect.y1 <= blocks[1].rect.y1,
            "левая колонка ниже правой: {:?} и {:?}",
            blocks[0].rect,
            blocks[1].rect
        );
    }

    #[test]
    fn a_line_that_ends_inside_the_gutter_keeps_its_limits() {
        // Коридор нашёлся по самым широким строкам колонки, а строка кончается
        // чуть за его левым краем. Раньше она теряла пределы — и вместе с ней
        // весь абзац: рамка уезжала в соседнюю колонку.
        let split = columns::Split {
            bands: vec![columns::Band {
                rows: vec![0, 1],
                gutters: vec![columns::Gutter {
                    x0: 288.3,
                    x1: 303.8,
                    center: 296.05,
                    merged: 0,
                    left: 0,
                    right: 0,
                    fill_left: 0.9,
                    fill_right: 0.9,
                }],
                top: 709.0,
                bottom: 700.0,
            }],
            breaks: vec![Vec::new(), Vec::new()],
            count: 2,
        };

        let line = Rect::new(42.5, 700.0, 289.0, 709.0);
        let limits = column_limits(&split, 0, line).expect("у строки есть пределы");
        assert_eq!(limits.min_x, f32::MIN);
        assert!((limits.max_x - 286.3).abs() < 1e-3, "{limits:?}");

        let right = Rect::new(300.0, 700.0, 560.0, 709.0);
        let limits = column_limits(&split, 0, right).expect("у строки есть пределы");
        assert_eq!(limits.max_x, f32::MAX);
        assert!((limits.min_x - 305.8).abs() < 1e-3, "{limits:?}");

        // Строка через коридор пределов не имеет.
        let across = Rect::new(42.5, 700.0, 560.0, 709.0);
        assert!(column_limits(&split, 0, across).is_none());
    }

    #[test]
    fn a_paragraph_keeps_the_gutter_of_its_lines() {
        let mut first = line("первая строка абзаца", 50.0, 700.0, 10.0);
        let mut second = line("вторая строка абзаца", 50.0, 688.0, 10.0);
        first.column = Some(ColumnLimits {
            min_x: f32::MIN,
            max_x: 300.0,
        });
        second.column = Some(ColumnLimits {
            min_x: f32::MIN,
            max_x: 298.0,
        });
        let blocks = paragraphs(&[first.clone(), second.clone()], Direction::Right, 1);
        assert_eq!(blocks.len(), 1, "{:?}", blocks.iter().map(|b| &b.text).collect::<Vec<_>>());
        assert_eq!(
            blocks[0].column,
            Some(ColumnLimits {
                min_x: f32::MIN,
                max_x: 298.0
            })
        );

        // Строка через колонки в абзац колонки не входит: пределы колонки
        // остаются при ней, иначе перевод занял бы и соседнюю колонку.
        second.column = None;
        let blocks = paragraphs(&[first.clone(), second.clone()], Direction::Right, 1);
        assert_eq!(
            blocks.len(),
            2,
            "{:?}",
            blocks.iter().map(|b| &b.text).collect::<Vec<_>>()
        );
        assert_eq!(
            blocks[0].column,
            Some(ColumnLimits {
                min_x: f32::MIN,
                max_x: 300.0
            })
        );
        assert!(blocks[1].column.is_none());
    }

    /// Строки для детектора таблиц без заливок.
    fn probe_of(lines: &[Line]) -> Vec<regions::BorderlessRow> {
        let spans: Vec<Vec<WordSpan>> = lines.iter().map(words_of).collect();
        probe_rows(lines, &spans, Direction::Right)
    }

    #[test]
    fn an_abbreviations_list_keeps_its_terms() {
        let entries = [
            ("ACS", "Acute coronary syndromes"),
            ("ALT", "Alanine aminotransferase"),
            ("ApoB", "Apolipoprotein B"),
            ("ART", "Antiretroviral therapy"),
        ];
        let mut lines: Vec<Line> = Vec::new();
        for (index, &(token, definition)) in entries.iter().enumerate() {
            let y = 700.0 - index as f32 * 12.0;
            let left = line(token, 50.0, y, 9.0);
            let right = line(definition, 130.0, y, 9.0);
            lines.push(Line {
                glyphs: left.glyphs.into_iter().chain(right.glyphs).collect(),
                rect: union(left.rect, right.rect),
                baseline: y,
                size: 9.0,
                rtl: false,
                column: None,
            });
        }

        let found = regions::borderless_tables(&probe_of(&lines));
        assert_eq!(found.len(), 1, "список сокращений должен стать таблицей");

        let glyphs: Vec<Glyph> = lines.iter().flat_map(|line| line.glyphs.iter().cloned()).collect();
        let blocks = region_blocks(&found[0], glyphs, Direction::Right, 1);
        assert_eq!(blocks.len(), 8);

        // Аббревиатуры остаются как есть, расшифровки переводятся.
        let terms: Vec<&TextBlock> = blocks.iter().filter(|block| !block.translatable).collect();
        assert_eq!(terms.len(), 4);
        assert_eq!(terms[0].text, "ACS");
        assert_eq!(terms[0].skip_reason, Some("аббревиатура"));
        assert!(terms[0].cell.is_some());

        let definitions: Vec<&TextBlock> = blocks.iter().filter(|block| block.translatable).collect();
        assert_eq!(definitions.len(), 4);
        assert_eq!(definitions[0].text, "Acute coronary syndromes");
        assert!(definitions[0].cell.is_some());
    }

    #[test]
    fn a_row_crossing_the_columns_keeps_the_neighbour_out_of_the_cell() {
        // Коридор на странице не нашёлся: каждая строка списка сокращений
        // тянется в соседнюю колонку. Ячейки получают своё, а слова соседней
        // колонки уходят в обычные абзацы.
        let entries = [
            ("ACS", "Acute coronary syndromes"),
            ("ALT", "Alanine aminotransferase"),
            ("ApoB", "Apolipoprotein B"),
            ("ART", "Antiretroviral therapy"),
        ];
        let mut lines: Vec<Line> = Vec::new();
        for (index, &(token, definition)) in entries.iter().enumerate() {
            let y = 700.0 - index as f32 * 12.0;
            let left = line(token, 50.0, y, 9.0);
            let middle = line(definition, 130.0, y, 9.0);
            let right = line("соседняя колонка", 320.0, y, 9.0);
            lines.push(Line {
                glyphs: left
                    .glyphs
                    .into_iter()
                    .chain(middle.glyphs)
                    .chain(right.glyphs)
                    .collect(),
                rect: union(union(left.rect, middle.rect), right.rect),
                baseline: y,
                size: 9.0,
                rtl: false,
                column: None,
            });
        }

        let found = regions::borderless_tables(&probe_of(&lines));
        assert_eq!(found.len(), 1, "список сокращений должен стать таблицей");
        assert!(found[0].cells[1].rect.x1 < 300.0, "{:?}", found[0].cells[1].rect);

        let (buckets, loose) = bucket_lines(lines, &found, Direction::Right);
        let inside: String = buckets[0].iter().map(|glyph| glyph.ch).collect();
        assert!(!inside.contains("соседняя"), "{inside}");
        assert_eq!(loose.len(), 4);
        assert!(loose.iter().all(|line| line.rect.x0 >= 300.0));
    }

    // --- Рамки текста ---

    /// Строка для сборки рамок: знаки одной гарнитуры и кегля.
    fn frame_line(text: &str, x0: f32, x1: f32, baseline: f32, size: f32) -> FrameLine {
        FrameLine {
            chars: text
                .chars()
                .map(|ch| FrameChar::plain(ch, "Arial", size))
                .collect(),
            rect: Rect::new(x0, baseline, x1, baseline + size * 0.7),
            baseline,
            size,
            rtl: false,
            direction: Direction::Right,
            shows: Vec::new(),
            editable: true,
        }
    }

    #[test]
    fn lines_of_one_column_are_joined_into_a_paragraph() {
        let lines = [
            frame_line("первая строка абзаца", 50.0, 300.0, 700.0, 10.0),
            frame_line("вторая строка абзаца", 50.0, 280.0, 688.0, 10.0),
            frame_line("третья строка", 50.0, 170.0, 676.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 300.0)], &[]);
        assert_eq!(frames.len(), 1, "{:?}", frames.iter().map(|f| &f.text).collect::<Vec<_>>());
        assert_eq!(frames[0].kind, FrameKind::Paragraph);
        // Границы строк в тексте рамки — те же, что в документе: иначе набор
        // разложил бы абзац по ширине рамки заново и перенёс слова иначе.
        assert_eq!(
            frames[0].text,
            "первая строка абзаца\nвторая строка абзаца\nтретья строка"
        );
        assert!((frames[0].line_height - 12.0).abs() < 1e-4);
        assert_eq!(frames[0].lines, [0, 1, 2]);
    }

    #[test]
    fn neighbouring_columns_are_not_joined() {
        let lines = [
            frame_line("левая колонка", 50.0, 280.0, 700.0, 10.0),
            frame_line("правая колонка", 320.0, 550.0, 700.0, 10.0),
            frame_line("левая колонка 2", 50.0, 280.0, 688.0, 10.0),
            frame_line("правая колонка 2", 320.0, 550.0, 688.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 280.0), (320.0, 550.0)], &[]);
        assert_eq!(frames.len(), 2, "{:?}", frames.iter().map(|f| &f.text).collect::<Vec<_>>());
        // Внутри колонки границы строк сохраняются переводами строки: иначе
        // набор разложил бы колонку по ширине рамки заново и перенёс слова иначе.
        assert_eq!(frames[0].text, "левая колонка\nлевая колонка 2");
        assert_eq!(frames[1].text, "правая колонка\nправая колонка 2");
        assert_eq!(frames[0].column, (50.0, 280.0));
    }


    #[test]
    fn a_soft_hyphen_is_removed_and_a_visible_one_stays() {
        // Мягкий перенос не печатается — в тексте рамки его нет.
        let lines = [
            frame_line("подго\u{00ad}", 50.0, 280.0, 700.0, 10.0),
            frame_line("товка", 50.0, 120.0, 688.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 280.0)], &[]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].text, "подго\nтовка");

        // Видимый дефис остаётся: в документе он напечатан, и переписывать рамку
        // «тем же текстом» нельзя с другим знаком на конце строки.
        let lines = [
            frame_line("подго-", 50.0, 280.0, 700.0, 10.0),
            frame_line("товка", 50.0, 120.0, 688.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 280.0)], &[]);
        assert_eq!(frames[0].text, "подго-\nтовка");

        // Дефис после заглавной — часть слова: «Санкт-Петербург».
        let lines = [
            frame_line("Санкт-", 50.0, 280.0, 700.0, 10.0),
            frame_line("Петербург", 50.0, 200.0, 688.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 280.0)], &[]);
        assert_eq!(frames[0].text, "Санкт-\nПетербург");
    }

    #[test]
    fn all_four_alignments_are_recognised() {
        fn refs(lines: &[FrameLine]) -> Vec<&FrameLine> {
            lines.iter().collect()
        }
        let justify = [
            frame_line("а", 50.0, 300.0, 700.0, 10.0),
            frame_line("б", 50.0, 300.0, 688.0, 10.0),
            frame_line("в", 50.0, 120.0, 676.0, 10.0),
        ];
        assert_eq!(detect_frame_align(&refs(&justify)), TextAlign::Justify);
        let centre = [
            frame_line("а", 50.0, 200.0, 700.0, 10.0),
            frame_line("б", 70.0, 180.0, 688.0, 10.0),
            frame_line("в", 90.0, 160.0, 676.0, 10.0),
        ];
        assert_eq!(detect_frame_align(&refs(&centre)), TextAlign::Center);
        let right = [
            frame_line("а", 200.0, 300.0, 700.0, 10.0),
            frame_line("б", 150.0, 300.0, 688.0, 10.0),
            frame_line("в", 100.0, 300.0, 676.0, 10.0),
        ];
        assert_eq!(detect_frame_align(&refs(&right)), TextAlign::Right);
        let left = [
            frame_line("а", 50.0, 300.0, 700.0, 10.0),
            frame_line("б", 50.0, 200.0, 688.0, 10.0),
        ];
        assert_eq!(detect_frame_align(&refs(&left)), TextAlign::Left);
    }

    /// Отступ первой строки абзаца — «красная строка».
    ///
    /// Сдвинутая первая строка не должна ломать выключку по формату: иначе
    /// абзац с отступом читался бы как выключенный по левому краю, и правка
    /// переставила бы его строки.
    #[test]
    fn an_indented_paragraph_keeps_its_justification_and_its_indent() {
        fn refs(lines: &[FrameLine]) -> Vec<&FrameLine> {
            lines.iter().collect()
        }
        let lines = [
            frame_line("а", 90.0, 300.0, 700.0, 10.0),
            frame_line("б", 50.0, 300.0, 688.0, 10.0),
            frame_line("в", 50.0, 120.0, 676.0, 10.0),
        ];
        assert_eq!(detect_frame_align(&refs(&lines)), TextAlign::Justify);
        assert!((frame_indent(&refs(&lines), TextAlign::Justify) - 40.0).abs() < 1e-4);
        // Отступ хранится в рамке: перенабор читает его оттуда.
        let frames = build_frames(&lines, &[(50.0, 300.0)], &[]);
        assert_eq!(frames.len(), 1);
        assert!((frames[0].indent - 40.0).abs() < 1e-4);

        // Абзац без отступа отступа не имеет, а выключенный по центру — тем
        // более: там первая строка сдвинута сама по себе.
        let plain = [
            frame_line("а", 50.0, 300.0, 700.0, 10.0),
            frame_line("б", 50.0, 300.0, 688.0, 10.0),
            frame_line("в", 50.0, 120.0, 676.0, 10.0),
        ];
        assert_eq!(frame_indent(&refs(&plain), TextAlign::Justify), 0.0);
        let centred = [
            frame_line("а", 90.0, 260.0, 700.0, 10.0),
            frame_line("б", 50.0, 300.0, 688.0, 10.0),
            frame_line("в", 70.0, 280.0, 676.0, 10.0),
        ];
        assert_eq!(frame_indent(&refs(&centred), TextAlign::Center), 0.0);

        // Короткий абзац из двух строк с отступом — не выключка вправо: строки
        // раздвинула красная строка, а не выравнивание.
        let short = [
            frame_line("а", 90.0, 300.0, 700.0, 10.0),
            frame_line("б", 50.0, 300.0, 688.0, 10.0),
        ];
        assert_eq!(detect_frame_align(&refs(&short)), TextAlign::Left);
        assert!((frame_indent(&refs(&short), TextAlign::Left) - 40.0).abs() < 1e-4);
    }

    #[test]
    fn all_lines_of_a_table_cell_are_one_frame() {
        let cell = FrameRegion {
            rect: Rect::new(100.0, 600.0, 200.0, 640.0),
            padding: [2.0; 4],
            kind: FrameKind::TableCell,
        };
        let lines = [
            frame_line("первая", 110.0, 180.0, 630.0, 10.0),
            // Шаг вдвое больше обычного: по правилам абзаца строки не склеились бы.
            frame_line("вторая", 110.0, 170.0, 610.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 500.0)], &[cell]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].kind, FrameKind::TableCell);
        // Границы строк ячейки сохраняются переводами строки (см. правила выше).
        assert_eq!(frames[0].text, "первая\nвторая");
        assert_eq!(frames[0].column, (102.0, 198.0));
        assert_eq!(frames[0].clip, Some(Rect::new(100.0, 600.0, 200.0, 640.0)));
    }

    #[test]
    fn the_blocks_below_in_the_column_are_listed_in_reading_order() {
        let lines = [
            frame_line("верх", 50.0, 280.0, 700.0, 10.0),
            frame_line("середина", 50.0, 280.0, 650.0, 10.0),
            frame_line("низ", 50.0, 280.0, 600.0, 10.0),
        ];
        let frames = build_frames(&lines, &[(50.0, 280.0)], &[]);
        assert_eq!(frames.len(), 3);
        assert_eq!(following_in_column(&frames, 0), [1, 2]);
        assert_eq!(following_in_column(&frames, 1), [2]);
        assert!(following_in_column(&frames, 2).is_empty());
    }
    /// Строка с заданными краями: правый край выставляется точно, а знаки
    /// раскладываются по ширине.
    fn line_from_to(text: &str, x0: f32, x1: f32, baseline: f32, size: f32) -> Line {
        let mut result = line(text, x0, baseline, size);
        let count = result.glyphs.len().max(1) as f32;
        let width = (x1 - x0) / count;
        let mut x = x0;
        for glyph in result.glyphs.iter_mut() {
            glyph.rect = Rect::new(x, baseline, x + width, baseline + size * 0.7);
            x += width;
        }
        result.rect = Rect::new(x0, baseline, x1, baseline + size * 0.7);
        result
    }

    /// Знак заданного кегля на своей базовой линии — индекс или сноска.
    fn script_glyph(ch: char, x0: f32, x1: f32, baseline: f32, size: f32, order: usize) -> Glyph {
        Glyph {
            ch,
            rect: Rect::new(x0, baseline, x1, baseline + size * 0.7),
            baseline,
            size,
            font: "Arial".into(),
            bold: false,
            italic: false,
            serif: false,
            color: Rgb::default(),
            direction: Direction::Right,
            order,
        }
    }

    #[test]
    fn a_footnote_marker_joins_its_line() {
        // Издатель набирает индекс отдельным объектом: мельче и выше строки.
        // По базовой линии он уезжал в собственный абзац «нет слов», и снятие
        // текста его стирало.
        let mut glyphs = line("текст", 50.0, 700.0, 10.0).glyphs;
        glyphs.push(script_glyph('1', 75.0, 79.0, 704.0, 7.0, 5));
        let lines = lines_of(glyphs);
        assert_eq!(lines.len(), 1, "индекс должен присоединиться к своей строке");
        let refs = vec![&lines[0]];
        let (text, fragments, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "текст{v0}", "индекс уходит в плейсхолдер");
        assert_eq!(fragments.len(), 1);
        assert_eq!(fragments[0].text, "1");
        assert!(fragments[0].superscript, "верхний индекс");
        assert!(!fragments[0].subscript);
        assert!((fragments[0].size - 7.0).abs() < 0.01);
        assert!((fragments[0].rise - 4.0).abs() < 0.01, "подъём: {}", fragments[0].rise);
    }

    #[test]
    fn a_marker_on_the_same_baseline_keeps_its_rise() {
        // Подъём меньше трети кегля: индекс попадает в ту же строку, но её
        // базовая линия должна остаться линией основного текста.
        let mut glyphs = line("текст", 50.0, 700.0, 10.0).glyphs;
        glyphs.push(script_glyph('2', 75.0, 79.0, 703.0, 7.0, 5));
        let lines = lines_of(glyphs);
        assert_eq!(lines.len(), 1);
        assert!((lines[0].baseline - 700.0).abs() < 0.01, "базовая линия: {}", lines[0].baseline);
        let refs = vec![&lines[0]];
        let (text, fragments, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "текст{v0}");
        assert!((fragments[0].rise - 3.0).abs() < 0.01, "подъём: {}", fragments[0].rise);
    }

    #[test]
    fn a_subscript_keeps_its_drop() {
        // Нижний индекс: мельче и ниже строки.
        let mut glyphs = line("H", 50.0, 700.0, 10.0).glyphs;
        glyphs.push(script_glyph('2', 55.0, 59.0, 696.0, 7.0, 1));
        let lines = lines_of(glyphs);
        assert_eq!(lines.len(), 1);
        let refs = vec![&lines[0]];
        let (text, fragments, _, _) = assemble(&refs, 10.0);
        assert_eq!(text, "H{v0}");
        assert_eq!(fragments.len(), 1);
        assert!(fragments[0].subscript, "нижний индекс");
        assert!(!fragments[0].superscript);
        assert!((fragments[0].rise + 4.0).abs() < 0.01, "подъём: {}", fragments[0].rise);
    }

    #[test]
    fn a_line_of_another_size_is_not_an_index() {
        // Кегль вдвое меньше основного — это уже не индекс, а отдельная строка.
        let mut glyphs = line("текст", 50.0, 700.0, 10.0).glyphs;
        glyphs.push(script_glyph('1', 75.0, 78.0, 704.0, 4.0, 5));
        assert_eq!(lines_of(glyphs).len(), 2);
    }

    #[test]
    fn a_line_far_below_is_not_an_index() {
        // Смещение больше 0.6 кегля — это соседняя строка, а не индекс.
        let mut glyphs = line("текст", 50.0, 700.0, 10.0).glyphs;
        glyphs.push(script_glyph('1', 75.0, 79.0, 693.0, 7.0, 5));
        assert_eq!(lines_of(glyphs).len(), 2);
    }

    #[test]
    fn a_justified_paragraph_keeps_its_justification() {
        // Красная строка сдвинута, правый край ровный, последняя строка
        // короткая: это выключка по формату, а не по левому краю.
        let first = line_from_to("красная строка", 60.0, 300.0, 700.0, 10.0);
        let second = line_from_to("вторая строка", 50.0, 300.0, 688.0, 10.0);
        let third = line_from_to("третья строка", 50.0, 300.0, 676.0, 10.0);
        let last = line_from_to("конец", 50.0, 150.0, 664.0, 10.0);
        let refs = vec![&first, &second, &third, &last];
        let rect = refs.iter().map(|l| l.rect).reduce(union).unwrap();
        assert_eq!(detect_align(&refs, rect), Align::Justify);
    }

    #[test]
    fn a_right_aligned_paragraph_is_recognised() {
        // Правый край держится у всех строк, включая последнюю.
        let first = line_from_to("первая", 200.0, 300.0, 700.0, 10.0);
        let second = line_from_to("вторая строка", 150.0, 300.0, 688.0, 10.0);
        let last = line_from_to("третья", 120.0, 300.0, 676.0, 10.0);
        let refs = vec![&first, &second, &last];
        let rect = refs.iter().map(|l| l.rect).reduce(union).unwrap();
        assert_eq!(detect_align(&refs, rect), Align::Right);
    }

    #[test]
    fn a_centred_paragraph_is_recognised() {
        let first = line_from_to("первая", 100.0, 250.0, 700.0, 10.0);
        let second = line_from_to("вторая", 120.0, 230.0, 688.0, 10.0);
        let last = line_from_to("третья", 150.0, 200.0, 676.0, 10.0);
        let refs = vec![&first, &second, &last];
        let rect = refs.iter().map(|l| l.rect).reduce(union).unwrap();
        assert_eq!(detect_align(&refs, rect), Align::Center);
    }

    #[test]
    fn a_ragged_paragraph_stays_left() {
        let first = line_from_to("первая строка", 50.0, 300.0, 700.0, 10.0);
        let second = line_from_to("вторая", 50.0, 250.0, 688.0, 10.0);
        let last = line_from_to("третья", 50.0, 120.0, 676.0, 10.0);
        let refs = vec![&first, &second, &last];
        let rect = refs.iter().map(|l| l.rect).reduce(union).unwrap();
        assert_eq!(detect_align(&refs, rect), Align::Left);
    }

    #[test]
    fn a_hanging_hyphen_does_not_break_justification() {
        // Строка с переносом кончается раньше правого края на ширину дефиса.
        let first = line_from_to("первая строка", 50.0, 300.0, 700.0, 10.0);
        let second = line_from_to("prepar-", 50.0, 297.6, 688.0, 10.0);
        let last = line_from_to("третья", 50.0, 150.0, 676.0, 10.0);
        let refs = vec![&first, &second, &last];
        let rect = refs.iter().map(|l| l.rect).reduce(union).unwrap();
        assert_eq!(detect_align(&refs, rect), Align::Justify);
    }

    #[test]
    fn a_single_line_outside_a_cell_stays_left() {
        // Разброса краёв нет, контейнера нет — выравнивание не угадать.
        let only = line_from_to("единственная", 50.0, 200.0, 700.0, 10.0);
        let refs = vec![&only];
        assert_eq!(detect_align(&refs, only.rect), Align::Left);
    }

    #[test]
    fn a_cell_tells_the_alignment_of_a_short_line() {
        let content = Rect::new(100.0, 690.0, 300.0, 710.0);
        let cell = Rect::new(98.0, 688.0, 302.0, 712.0);
        // Заголовок столбца по центру ячейки.
        assert_eq!(
            align_in_cell(Rect::new(150.0, 700.0, 250.0, 707.0), content, cell),
            Align::Center
        );
        // Строка у правого края ячейки.
        assert_eq!(
            align_in_cell(Rect::new(200.0, 700.0, 300.0, 707.0), content, cell),
            Align::Right
        );
        // Строка у левого края ячейки.
        assert_eq!(
            align_in_cell(Rect::new(100.0, 700.0, 180.0, 707.0), content, cell),
            Align::Left
        );
    }
    #[test]
    fn a_marker_next_to_larger_text_joins_its_line() {
        // Строка склеена из двух колонок разного кегля: индекс сравнивается с
        // соседним текстом, а не с медианой всей строки.
        let mut glyphs = line("Guidelines", 50.0, 700.0, 9.0).glyphs;
        glyphs.extend(line("CVD, cardiovascular disease", 320.0, 700.0, 7.0).glyphs);
        glyphs.push(script_glyph('1', 96.0, 100.0, 704.0, 6.0, 20));
        let lines = lines_of(glyphs);
        assert_eq!(lines.len(), 1, "индекс должен присоединиться к своей строке");
        let refs = vec![&lines[0]];
        let (text, fragments, _, _) = assemble(&refs, 7.0);
        assert!(text.contains("{v0}"), "получили: {text}");
        assert_eq!(fragments.len(), 1);
        assert_eq!(fragments[0].text, "1");
        assert!((fragments[0].size - 6.0).abs() < 0.01);
        assert!((fragments[0].rise - 4.0).abs() < 0.01, "подъём: {}", fragments[0].rise);
    }

    #[test]
    fn a_marker_of_the_same_size_is_not_an_index() {
        // Кегль всего на 14 % меньше соседнего текста — по правилу «на 20–40 %
        // мельче» это не индекс, и он остаётся своей строкой.
        let mut glyphs = line("Guidelines", 50.0, 700.0, 7.0).glyphs;
        glyphs.push(script_glyph('1', 96.0, 100.0, 704.0, 6.0, 10));
        assert_eq!(lines_of(glyphs).len(), 2);
    }

}
