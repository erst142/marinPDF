//! Редактор PDF: правка готового документа, а не наложение поверх него.
//!
//! Модуль отделён от `ops/*`: там — инструменты, которые переводят документ
//! из одного вида в другой (сжатие, конвертация, DjVu), а здесь — точечные
//! правки объектов внутри страницы. Принцип тот же, что у `ops`: про Tauri
//! модуль не знает, команды — тонкая прослойка в `commands.rs`.
//!
//! * [`image`] — замена картинки (`/XObject`) на странице;
//! * [`annot`] — аннотации `/FreeText` и `/Square` с собственным внешним видом;
//! * [`content`] — транспорт потока содержимого: распаковать, отдать,
//!   принять, запаковать;
//! * [`layout`] — вёрстка блока: перенос, выравнивание, разбиение на страницы;
//! * [`flow`] — свёрстанные строки в операторы PDF и на страницы документа;
//! * [`tokens`] — разбор потока на операторы с байтовыми границами;
//! * [`text`] — показы текста на странице и их замена;
//! * [`lines`] — строки и абзацы из показов (группировка текстового слоя) и
//!   замена строки с правкой всех её показов, в том числе другим шрифтом;
//! * [`review`] — рецензирование: пометки с комментариями, ответы и
//!   отметка «выполнено» стандартными аннотациями.
//!
//! ## Правило первое: страницу не пересобирать через `lopdf::Content`
//!
//! Проверено пробником на `lopdf` 0.44 и перепроверено на 0.47: оборот
//! `Content::decode` → `Content::encode` **теряет часть встроенных картинок**
//! (`BI … ID … EI`). Картинку с общепринятыми сокращениями (`/CS /G`) версия
//! 0.47 теперь хранит целиком, но картинку без `/CS` (или с фильтром, или с
//! незнакомым цветовым пространством) разборщик не понимает — и вместо отказа
//! проходит дальше, **молча выбросив её данные**. Дальше `Content::decode`
//! молча обрывается на первом непонятном операторе.
//!
//! Этим грешат и штатные помощники: `Document::insert_image`,
//! `replace_text` и `add_to_page_content` из примеров `lopdf` пересобирают всю
//! страницу ради четырёх новых операторов. Поэтому свои операторы здесь
//! **дописываются** отдельным потоком ([`crate::pdfdoc::overlay`]), а правка
//! чужого потока идёт байтами ([`content`]).
//!
//! ## Правило второе: общее не трогать на месте
//!
//! Картинка, поток содержимого, массив `/Annots` и словарь ресурсов бывают
//! общими у нескольких страниц: логотип на каждом листе, дубликат страницы из
//! «Организации». Правка на месте протекла бы на все. Поэтому правка страницы
//! копирует то, что меняет, и привязывает копию только к этой странице;
//! осиротевшие объекты вычищает `pdfdoc::save`.

pub mod annot;
pub mod content;
pub mod flow;
pub mod image;
pub mod layout;
pub mod lines;
pub mod review;
pub mod text;
pub mod tokens;

use lopdf::{Document, Object, ObjectId};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::pdfdoc::{self, Rect};

/// Идентификатор объекта страницы по её номеру (с единицы).
pub fn page_id(doc: &Document, page: u32) -> AppResult<ObjectId> {
    let pages = pdfdoc::page_ids(doc);
    if page == 0 || page as usize > pages.len() {
        return Err(AppError::msg(format!(
            "Страницы {page} нет: в документе их {}",
            pages.len()
        )));
    }
    Ok(pages[(page - 1) as usize])
}

// ---------------------------------------------------------------------------
// Геометрия видимой страницы
// ---------------------------------------------------------------------------

/// Матрица PDF `[a b c d e f]`: `x' = a·x + c·y + e`, `y' = b·x + d·y + f` —
/// тот же порядок, что у операнда `cm`.
pub type Matrix = [f32; 6];

pub(crate) fn transform(m: Matrix, x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

pub(crate) fn invert(m: Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-9 {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

/// Охватывающая рамка четырёх углов прямоугольника после преобразования.
pub(crate) fn transform_rect(m: Matrix, rect: Rect) -> Rect {
    let corners = [
        transform(m, rect.x0, rect.y0),
        transform(m, rect.x1, rect.y0),
        transform(m, rect.x0, rect.y1),
        transform(m, rect.x1, rect.y1),
    ];
    let xs = corners.map(|(x, _)| x);
    let ys = corners.map(|(_, y)| y);
    Rect::new(
        xs.into_iter().fold(f32::INFINITY, f32::min),
        ys.into_iter().fold(f32::INFINITY, f32::min),
        xs.into_iter().fold(f32::NEG_INFINITY, f32::max),
        ys.into_iter().fold(f32::NEG_INFINITY, f32::max),
    )
}

/// Прямоугольник так, как его видит интерфейс: начало — левый верхний угол
/// **видимой** страницы (с учётом `/Rotate`), ось Y вниз, пункты.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewRect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Видимая страница как система координат.
///
/// Всё, что редактор рисует, он рисует в «экранном» пространстве: начало в
/// левом нижнем углу **видимого** листа, ось Y вверх, размеры — те, что на
/// экране. В пространство страницы PDF его переводит одна матрица, `to_pdf`,
/// — она же уходит в поток операндом `cm` и в `/Matrix` внешнего вида
/// аннотации. Так текст на повёрнутой странице стоит на экране прямо, и
/// четыре случая `/Rotate` не расползаются по коду: это продолжение
/// [`crate::ops::annotate::display_to_pdf`], только матрицей, а не формулой
/// для точки.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSpace {
    /// Ширина видимой страницы.
    pub width: f32,
    /// Высота видимой страницы.
    pub height: f32,
    pub to_pdf: Matrix,
}

impl PageSpace {
    pub fn of(doc: &Document, page_id: ObjectId) -> PageSpace {
        PageSpace::new(pdfdoc::visible_box(doc, page_id), pdfdoc::page_rotation(doc, page_id))
    }

    pub fn new(area: Rect, rotation: i64) -> PageSpace {
        let (w, h) = (area.width(), area.height());
        let (x0, y0, x1, y1) = (area.x0, area.y0, area.x1, area.y1);
        // Выведено из `display_to_pdf`: верхний левый угол экрана при каждом
        // повороте попадает туда же, куда его ставит разметка.
        let (width, height, to_pdf) = match pdfdoc::normalize_rotation(rotation) {
            90 => (h, w, [0.0, 1.0, -1.0, 0.0, x1, y0]),
            180 => (w, h, [-1.0, 0.0, 0.0, -1.0, x1, y1]),
            270 => (h, w, [0.0, -1.0, 1.0, 0.0, x0, y1]),
            _ => (w, h, [1.0, 0.0, 0.0, 1.0, x0, y0]),
        };
        PageSpace { width, height, to_pdf }
    }

    /// Прямоугольник интерфейса → экранное пространство (ось Y вверх).
    pub fn from_view(&self, rect: ViewRect) -> Rect {
        Rect::new(
            rect.left,
            self.height - rect.top - rect.height,
            rect.left + rect.width,
            self.height - rect.top,
        )
    }

    /// Рамка в пространстве страницы PDF → прямоугольник интерфейса.
    pub fn view_of_pdf(&self, rect: Rect) -> ViewRect {
        let back = invert(self.to_pdf).unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let r = transform_rect(back, rect);
        ViewRect {
            left: r.x0,
            top: self.height - r.y1,
            width: r.width(),
            height: r.height(),
        }
    }

    /// Та же матрица без сдвига: поворот для `/Matrix` внешнего вида.
    pub fn rotation_only(&self) -> Matrix {
        let m = self.to_pdf;
        [m[0], m[1], m[2], m[3], 0.0, 0.0]
    }
}

/// Проверка прямоугольника из интерфейса: конечные числа и ненулевые стороны.
pub(crate) fn check_view_rect(rect: ViewRect, what: &str) -> AppResult<()> {
    let values = [rect.left, rect.top, rect.width, rect.height];
    if values.iter().any(|v| !v.is_finite()) || rect.width <= 0.0 || rect.height <= 0.0 {
        return Err(AppError::msg(format!("{what}: у рамки нет ширины или высоты")));
    }
    Ok(())
}

/// Операнды `cm` из матрицы.
pub(crate) fn matrix_operands(m: Matrix) -> Vec<Object> {
    m.iter().map(|v| Object::Real(*v)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::annotate::{display_to_pdf, MarkupRect};

    const AREA: Rect = Rect {
        x0: 10.0,
        y0: 20.0,
        x1: 210.0,
        y1: 420.0,
    };

    /// Матрица обязана совпадать с формулой разметки во всех четырёх
    /// поворотах: иначе текст редактора и маркер легли бы в разные места.
    #[test]
    fn page_space_agrees_with_markup_coordinates() {
        for rotation in [0, 90, 180, 270] {
            let space = PageSpace::new(AREA, rotation);
            for (dx, dy) in [(0.0, 0.0), (15.0, 40.0), (space.width, space.height)] {
                // Экранная точка сверху вниз → экранное пространство снизу вверх.
                let (x, y) = transform(space.to_pdf, dx, space.height - dy);
                let (ex, ey) = display_to_pdf(AREA, rotation, dx, dy);
                assert!(
                    (x - ex).abs() < 1e-3 && (y - ey).abs() < 1e-3,
                    "поворот {rotation}, точка ({dx}, {dy}): {x},{y} против {ex},{ey}"
                );
            }
        }
    }

    #[test]
    fn a_view_rect_survives_the_round_trip() {
        let rect = ViewRect {
            left: 12.0,
            top: 30.0,
            width: 50.0,
            height: 20.0,
        };
        for rotation in [0, 90, 180, 270] {
            let space = PageSpace::new(AREA, rotation);
            let pdf = transform_rect(space.to_pdf, space.from_view(rect));
            // Та же рамка, что даёт разметка.
            let markup = crate::ops::annotate::rect_to_pdf(
                AREA,
                rotation,
                MarkupRect {
                    left: rect.left,
                    top: rect.top,
                    width: rect.width,
                    height: rect.height,
                },
            );
            assert!((pdf.x0 - markup.x0).abs() < 1e-3 && (pdf.y1 - markup.y1).abs() < 1e-3);
            let back = space.view_of_pdf(pdf);
            assert!((back.left - rect.left).abs() < 1e-3, "{rotation}: {back:?}");
            assert!((back.top - rect.top).abs() < 1e-3, "{rotation}: {back:?}");
            assert!((back.width - rect.width).abs() < 1e-3);
            assert!((back.height - rect.height).abs() < 1e-3);
        }
    }

    #[test]
    fn a_page_out_of_range_is_an_error() {
        let doc = Document::with_version("1.7");
        assert!(page_id(&doc, 1).is_err());
        assert!(page_id(&doc, 0).is_err());
    }
}
