//! Свёрстанные строки → операторы PDF → страницы документа.
//!
//! [`lines_to_content`] превращает строки [`super::layout`] в текстовый
//! объект `BT … ET`: `Tf`, цвет, `Td` на каждую строку и то, что выдаёт
//! [`TextFont::show_in`] (`Tj`, а с кернингом — `TJ`). [`place_text`] кладёт
//! блок текста в рамку на странице и,
//! если текст не влез, продолжает его в той же рамке на новых листах — как
//! Word переносит абзац на следующую страницу.
//!
//! ## Почему `Td`, а не `Tm` на каждую строку
//!
//! После `BT` матрица строки единичная, поэтому первый `Td` ставит строку
//! прямо в координаты, а следующие сдвигают её относительно **начала
//! предыдущей строки**, а не конца напечатанного текста (PDF 32000-1, 9.4.2).
//! Выходит компактно, и в потоке видно то, что было свёрстано: шаг строки и
//! сдвиг выравнивания.
//!
//! ## Текст стоит прямо и на повёрнутой странице
//!
//! Блок верстается в экранном пространстве страницы ([`super::PageSpace`]), а
//! в пространство PDF его переводит одна матрица `cm` перед `BT`. Поэтому у
//! листа с `/Rotate 90` строки идут на экране слева направо, как их набрали,
//! а не снизу вверх.
//!
//! ## Новые листы, а не соседние
//!
//! Остаток уходит на **новый** лист того же размера сразу за исходным, а не
//! на следующий лист документа: у готового PDF на следующем листе своё
//! содержимое, и перенос туда лёг бы поверх чужого текста.

use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};

use super::layout::{layout_text_block, TextAlign, TextLine};
use super::{check_view_rect, matrix_operands, PageSpace, ViewRect};
use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::{FontFamily, TextFont, Writing};

/// Больше листов одной вставкой не создаётся. Книга в двести страниц одним
/// блоком — это скорее ошибка в рамке, чем намерение.
const MAX_NEW_PAGES: usize = 200;

// ---------------------------------------------------------------------------
// Строки → операторы
// ---------------------------------------------------------------------------

fn real(value: f32) -> Object {
    Object::Real(value)
}

/// Перо внутри `BT … ET`: `Td` считается от начала предыдущей строки.
struct Pen {
    at: Option<(f32, f32)>,
}

impl Pen {
    fn move_to(&mut self, ops: &mut Vec<Operation>, x: f32, y: f32) {
        let (dx, dy) = match self.at {
            None => (x, y),
            Some((px, py)) => (x - px, y - py),
        };
        ops.push(Operation::new("Td", vec![real(dx), real(dy)]));
        self.at = Some((x, y));
    }
}

/// Текстовый объект для свёрстанных строк.
///
/// Шрифт обязан быть подготовлен ([`TextFont::prepare`]) по всему тексту до
/// вызова: от этого зависит, в какой кодировке он запишет строки и какие
/// глифы попадут в подмножество.
///
/// Строку рисует [`TextFont::show_in`]: шейпинг, кернинг в `TJ`, подъём
/// диакритики `Ts`, порядок справа налево. Строка по формату ставится
/// **прогонами**, каждый своим `Td`: прогон начинается там, где кончился
/// предыдущий, плюс добавка к промежутку. Числа в `TJ` для этого не годятся —
/// там уже кернинг, и `show` за положение пера после строки не отвечает.
pub fn lines_to_content(
    lines: &[TextLine],
    font_resource: &str,
    font: &TextFont,
    font_size: f32,
    color: Rgb,
) -> Vec<Operation> {
    let mut ops = vec![
        Operation::new("BT", vec![]),
        Operation::new("Tf", vec![Object::Name(font_resource.as_bytes().to_vec()), real(font_size)]),
        Operation::new("rg", vec![real(color.r), real(color.g), real(color.b)]),
    ];
    let mut pen = Pen { at: None };
    for line in lines.iter().filter(|line| !line.text.is_empty()) {
        if line.word_spacing > 0.0 && line.runs.len() > 1 && !line.rtl {
            let mut x = line.x;
            for run in &line.runs {
                pen.move_to(&mut ops, x, line.baseline);
                ops.extend(font.show_in(run, font_size, Some(false)));
                // Ширина прогона — сумма его кусков, ровно та, что мерила
                // вёрстка: ширина у шрифта аддитивна.
                x += font.width(run, font_size) + line.word_spacing;
            }
        } else {
            pen.move_to(&mut ops, line.x, line.baseline);
            ops.extend(font.show_in(&line.text, font_size, Some(line.rtl)));
        }
    }
    ops.push(Operation::new("ET", vec![]));
    ops
}

// ---------------------------------------------------------------------------
// Блок текста на страницах
// ---------------------------------------------------------------------------

/// Что делать с текстом, который не влез в рамку.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Overflow {
    /// Продолжить в той же рамке на новых листах.
    #[default]
    NewPages,
    /// Оставить за рамкой и вернуть остаток.
    Clip,
}

/// Блок текста для вставки.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextFlow {
    pub page: u32,
    pub rect: ViewRect,
    pub text: String,
    /// Установленный шрифт (`Times New Roman|bold`) или обобщённая
    /// гарнитура (`serif-bold`) — как у заметок.
    #[serde(default = "default_font")]
    pub font_family: String,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    /// Межстрочный интервал **долями кегля**: 1,2 — обычный «одинарный».
    #[serde(default = "default_line_spacing")]
    pub line_spacing: f32,
    #[serde(default)]
    pub align: TextAlign,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default)]
    pub overflow: Overflow,
    /// Переносить строки по ширине рамки. `false` — «пишущая машинка»:
    /// строки рвутся только там, где нажат Enter, а рамка расширяется до
    /// самой длинной из них.
    #[serde(default = "default_wrap")]
    pub wrap: bool,
    /// Подложка блока: цвет, которым заливается рамка под текстом.
    ///
    /// `None` — не заливать. Слово «transparent» тоже означает «не заливать»:
    /// так его понимает и интерфейс, и `ops::annotate`.
    #[serde(default)]
    pub background: Option<String>,
}

fn default_wrap() -> bool {
    true
}

pub(crate) fn default_font() -> String {
    "sans".into()
}
pub(crate) fn default_font_size() -> f32 {
    12.0
}
pub(crate) fn default_line_spacing() -> f32 {
    1.2
}
pub(crate) fn default_color() -> String {
    "#000000".into()
}

/// Итог вставки блока.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlowReport {
    pub outcome: OpOutcome,
    /// Номера страниц, на которые лёг текст, после вставки новых.
    pub pages: Vec<u32>,
    pub added_pages: u32,
    pub lines: u32,
    /// Не влезший текст — только при [`Overflow::Clip`].
    pub remainder: Option<String>,
}

/// Результат раскладки по документу.
#[derive(Debug, Clone)]
pub struct Placed {
    pub pages: Vec<u32>,
    pub added_pages: u32,
    pub lines: u32,
    pub remainder: Option<String>,
}

/// Шрифт для текста по имени из интерфейса.
///
/// Названный шрифт (`Times New Roman|bold`) — какой назвали. Обобщённая
/// гарнитура — с поправкой на письменность: у Arial и Times нет ни одного
/// иероглифа, и китайский текст вышел бы рядами пустых прямоугольников.
pub(crate) fn font_for(name: &str, text: &str) -> TextFont {
    if name.contains('|') {
        TextFont::load_named(name)
    } else {
        TextFont::load_for(FontFamily::parse(name), Writing::of_text(text))
    }
}

/// Свёрстанное в экранном пространстве страницы — в поток, через `cm`.
fn block_content(
    space: &PageSpace,
    lines: &[TextLine],
    font_resource: &str,
    font: &TextFont,
    size: f32,
    color: Rgb,
    background: Option<Rgb>,
    frame: Rect,
) -> AppResult<Vec<u8>> {
    let mut ops = vec![
        Operation::new("q", vec![]),
        Operation::new("cm", matrix_operands(space.to_pdf)),
    ];
    // Подложка — прямоугольник рамки, залитый целиком. Текст идёт поверх неё.
    if let Some(background) = background {
        ops.push(Operation::new(
            "rg",
            vec![real(background.r), real(background.g), real(background.b)],
        ));
        ops.push(Operation::new(
            "re",
            vec![
                real(frame.x0),
                real(frame.y0),
                real(frame.width()),
                real(frame.height()),
            ],
        ));
        ops.push(Operation::new("f", vec![]));
    }
    ops.extend(lines_to_content(lines, font_resource, font, size, color));
    ops.push(Operation::new("Q", vec![]));
    Content { operations: ops }.encode().map_err(AppError::Pdf)
}

/// Кладёт блок текста на страницу, остаток — на новые листы за ней.
pub fn place_text(doc: &mut Document, flow: &TextFlow) -> AppResult<Placed> {
    check_view_rect(flow.rect, "Блок текста")?;
    if !(flow.line_spacing.is_finite() && flow.line_spacing > 0.0) {
        return Err(AppError::msg("Межстрочный интервал должен быть положительным"));
    }
    let start = super::page_id(doc, flow.page)?;
    let order = pdfdoc::page_ids(doc);
    let space = PageSpace::of(doc, start);
    let mut frame = space.from_view(flow.rect);
    let size = flow.font_size;
    let leading = size * flow.line_spacing;
    let color = Rgb::parse(&flow.color);
    // Подложка: цвет, которым заливается рамка под текстом. Слово «нет
    // заливки» ядро понимает так же, как интерфейс.
    let background = flow
        .background
        .as_deref()
        .filter(|color| !crate::ops::annotate::is_no_fill(color))
        .map(Rgb::parse);
    // Текст не липнет к краю подложки: отступ тот же, что у заметки.
    let padding = if background.is_some() { size * 0.35 } else { 0.0 };
    if padding > 0.0 {
        frame = Rect::new(
            frame.x0 + padding,
            frame.y0 + padding,
            frame.x1 - padding,
            frame.y1 - padding,
        );
    }

    let mut font = font_for(&flow.font_family, &flow.text);
    font.prepare(&flow.text);
    // «Машинка»: рамка не переносит, а растёт. Ширину считает тот же шрифт,
    // что будет писать, — поле ввода на экране мерило браузерным, и разница
    // в доли пункта перенесла бы последнее слово на новую строку. Запас в
    // пункт — на округление ширин до тысячных кегля.
    if !flow.wrap {
        let widest = flow.text.split('\n').map(|line| font.width(line, size)).fold(0.0f32, f32::max);
        let needed = widest + 1.0;
        if needed > frame.width() {
            match flow.align {
                TextAlign::Right => frame.x0 = frame.x1 - needed,
                TextAlign::Center => {
                    let middle = (frame.x0 + frame.x1) / 2.0;
                    frame.x0 = middle - needed / 2.0;
                    frame.x1 = middle + needed / 2.0;
                }
                _ => frame.x1 = frame.x0 + needed,
            }
        }
    }
    // Подложка заливает рамку целиком: с отступом обратно, иначе текст лёг бы
    // прямо на её край.
    let painted = if padding > 0.0 {
        Rect::new(
            frame.x0 - padding,
            frame.y0 - padding,
            frame.x1 + padding,
            frame.y1 + padding,
        )
    } else {
        frame
    };
    let font_id = font.install(doc)?;

    // Размер и поворот нового листа — как у исходного: рамка задана в его
    // экранных координатах и должна лечь туда же.
    let media = pdfdoc::media_box(doc, start);
    let crop = pdfdoc::page_box(doc, start, b"CropBox");
    let rotation = pdfdoc::page_rotation(doc, start);

    let mut rest = flow.text.clone();
    let mut page = start;
    let mut created: Vec<ObjectId> = Vec::new();
    let mut lines = 0u32;
    let remainder = loop {
        let layout = layout_text_block(&rest, &font, size, frame, leading, flow.align)?;
        if layout.lines.is_empty() && layout.remainder.is_some() {
            return Err(AppError::msg(
                "Рамка ниже одной строки: в неё не помещается ни строки текста",
            ));
        }
        lines += layout.lines.iter().filter(|line| !line.text.is_empty()).count() as u32;

        let name = pdfdoc::free_resource_name(doc, page, "Font", "MPED");
        pdfdoc::add_page_resource(doc, page, "Font", &name, font_id)?;
        let bytes = block_content(
            &space,
            &layout.lines,
            &name,
            &font,
            size,
            color,
            background,
            painted,
        )?;
        pdfdoc::overlay(doc, page, bytes)?;

        let Some(next) = layout.remainder else {
            break None;
        };
        if flow.overflow == Overflow::Clip {
            break Some(next);
        }
        if created.len() >= MAX_NEW_PAGES {
            return Err(AppError::msg(format!(
                "Текст не уместился и на {MAX_NEW_PAGES} новых листах — проверьте размер рамки"
            )));
        }
        let content = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let mut sheet = dictionary! {
            "Type" => "Page",
            "MediaBox" => media.to_object(),
            "Resources" => lopdf::Dictionary::new(),
            "Contents" => Object::Reference(content),
        };
        if let Some(crop) = crop {
            sheet.set("CropBox", crop.to_object());
        }
        if rotation != 0 {
            sheet.set("Rotate", Object::Integer(rotation));
        }
        page = doc.add_object(sheet);
        created.push(page);
        rest = next;
    };

    let start_index = order.iter().position(|id| *id == start).unwrap_or(0);
    if !created.is_empty() {
        let mut with_new = order[..=start_index].to_vec();
        with_new.extend(created.iter().copied());
        with_new.extend(order[start_index + 1..].iter().copied());
        pdfdoc::rebuild_page_tree(doc, &with_new)?;
    }

    let pages = (0..=created.len() as u32).map(|i| flow.page + i).collect();
    Ok(Placed {
        pages,
        added_pages: created.len() as u32,
        lines,
        remainder,
    })
}

/// Вставляет блок текста и пишет результат в новый файл.
pub fn insert(source: &SourceRef, flow: &TextFlow, output: &Path) -> AppResult<FlowReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let placed = place_text(&mut doc, flow)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;

    let mut outcome = OpOutcome::single(output, total, timer.ms());
    if placed.added_pages > 0 {
        outcome = outcome.note(format!("Текст не уместился — добавлено листов: {}", placed.added_pages));
    }
    if placed.remainder.is_some() {
        outcome = outcome.note("Текст не уместился в рамку — остаток не вставлен");
    }
    Ok(FlowReport {
        outcome,
        pages: placed.pages,
        added_pages: placed.added_pages,
        lines: placed.lines,
        remainder: placed.remainder,
    })
}

/// Рамка внутри внешнего вида аннотации: `/BBox` за вычетом полей.
pub(crate) fn inset(width: f32, height: f32, padding: f32) -> Rect {
    Rect::new(padding, padding, width - padding, height - padding)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: f32, baseline: f32) -> TextLine {
        TextLine {
            text: text.into(),
            x,
            baseline,
            width: 0.0,
            runs: vec![text.into()],
            word_spacing: 0.0,
            rtl: false,
        }
    }

    fn operators(ops: &[Operation]) -> Vec<&str> {
        ops.iter().map(|op| op.operator.as_str()).collect()
    }

    fn moves(ops: &[Operation]) -> Vec<Vec<f32>> {
        ops.iter()
            .filter(|op| op.operator == "Td")
            .map(|op| op.operands.iter().map(|o| o.as_float().unwrap()).collect())
            .collect()
    }

    /// Строки, которые нарисует поток: строки `Tj` и строки внутри `TJ`.
    fn shown(ops: &[Operation]) -> Vec<Vec<u8>> {
        ops.iter()
            .filter_map(|op| match op.operator.as_str() {
                "Tj" => Some(op.operands[0].as_str().unwrap().to_vec()),
                "TJ" => Some(
                    op.operands[0]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(|o| o.as_str().ok())
                        .flatten()
                        .copied()
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn lines_become_bt_tf_td_show_et() {
        let mut font = TextFont::load(FontFamily::Sans);
        font.prepare("Hello World");
        let ops = lines_to_content(
            &[line("Hello", 72.0, 700.0), line("", 72.0, 686.0), line("World", 80.0, 672.0)],
            "F1",
            &font,
            12.0,
            Rgb::default(),
        );
        let names = operators(&ops);
        assert_eq!(names[..4], ["BT", "Tf", "rg", "Td"]);
        assert_eq!(names.last(), Some(&"ET"));
        // Первый `Td` — абсолютный, второй — от начала предыдущей строки:
        // пустая строка пропущена, но её шаг учтён.
        assert_eq!(moves(&ops), [vec![72.0, 700.0], vec![8.0, -28.0]]);
        // Латиница без внедрения — коды символов базового шрифта; кернинг,
        // если он есть, — числами между ними.
        assert_eq!(shown(&ops), [b"Hello".to_vec(), b"World".to_vec()]);
    }

    /// Строка по формату ставится прогонами: каждый следующий начинается там,
    /// где кончился предыдущий, плюс добавка к промежутку.
    #[test]
    fn a_justified_line_places_each_run_with_its_own_td() {
        let mut font = TextFont::load(FontFamily::Sans);
        font.prepare("раз два три");
        let mut justified = line("раз два три", 100.0, 500.0);
        justified.runs = vec!["раз ".into(), "два ".into(), "три".into()];
        justified.word_spacing = 3.0;
        let ops = lines_to_content(&[justified], "F1", &font, 10.0, Rgb::default());
        let steps = moves(&ops);
        assert_eq!(steps.len(), 3, "по `Td` на прогон");
        assert_eq!(steps[0], [100.0, 500.0]);
        let first = font.width("раз ", 10.0) + 3.0;
        let second = font.width("два ", 10.0) + 3.0;
        assert!((steps[1][0] - first).abs() < 1e-3 && steps[1][1] == 0.0, "{steps:?}");
        assert!((steps[2][0] - second).abs() < 1e-3, "{steps:?}");
        // Кириллица — номера глифов, по два байта на знак.
        assert_eq!(shown(&ops)[0].len(), "раз ".chars().count() * 2);
    }

    #[test]
    fn the_content_round_trips_through_the_lopdf_parser() {
        // Наш поток встроенных картинок не содержит — разбор ему не страшен.
        let mut font = TextFont::load(FontFamily::Sans);
        font.prepare("Строка (со скобками) и \\ косой");
        let space = PageSpace::new(Rect::A4, 90);
        let bytes = block_content(
            &space,
            &[line("Строка (со скобками) и \\ косой", 10.0, 20.0)],
            "F1",
            &font,
            11.0,
            Rgb::default(),
            None,
            Rect::new(0.0, 0.0, 100.0, 50.0),
        )
        .unwrap();
        let decoded = Content::decode_strict(&bytes).expect("поток обязан разбираться целиком");
        assert_eq!(operators(&decoded.operations)[..3], ["q", "cm", "BT"]);
    }

    /// Подложка блока — прямоугольник рамки, залитый целиком.
    ///
    /// Без неё блок остаётся голым текстом, а «наклейка» с подложкой —
    /// главное, ради чего заметку когда-то и выделили в отдельный инструмент.
    #[test]
    fn a_background_is_painted_under_the_text() {
        let mut font = TextFont::load(FontFamily::Sans);
        font.prepare("Строка");
        let space = PageSpace::new(Rect::A4, 0);
        let bytes = block_content(
            &space,
            &[line("Строка", 10.0, 20.0)],
            "F1",
            &font,
            11.0,
            Rgb::default(),
            Some(Rgb {
                r: 1.0,
                g: 0.9,
                b: 0.5,
            }),
            Rect::new(10.0, 10.0, 110.0, 60.0),
        )
        .unwrap();
        let decoded = Content::decode_strict(&bytes).expect("поток обязан разбираться целиком");
        let ops = operators(&decoded.operations);
        assert_eq!(ops[..5], ["q", "cm", "rg", "re", "f"]);
        // Подложка ложится под текст, а не поверх.
        let text = ops.iter().position(|op| *op == "BT").expect("текст есть");
        let fill = ops.iter().position(|op| *op == "f").expect("заливка есть");
        assert!(fill < text, "подложка должна идти раньше текста");
    }

    #[test]
    fn hieroglyphs_get_a_font_that_has_them() {
        // Обобщённая гарнитура под китайский текст — шрифт иероглифов, а не
        // Arial, у которого их нет.
        let text = "你好世界";
        let font = font_for("sans", text);
        let arial = TextFont::load(FontFamily::Sans);
        assert!(font.width(text, 10.0) > 0.0);
        assert_ne!(font.width(text, 10.0), arial.width(text, 10.0), "взят тот же Arial");
    }
}
