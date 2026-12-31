//! Регионы страницы: таблицы и плашки, найденные по заливкам потока содержимого.
//!
//! Текстовый слой не знает, что таблица — это таблица: строки двух соседних
//! ячеек стоят на одной базовой линии и склеиваются в один абзац, а цветная
//! плашка не отличает ячейку от фона. Регионы восстанавливаются по заливкам:
//! поток содержимого читается оператор за оператором, у каждой заливки берётся
//! её прямоугольник в координатах страницы (с учётом 'cm' и клипа 'W n'),
//! смежные заливки собираются в компоненты, а компоненты делятся на таблицы и
//! плашки.
//!
//! Модуль самодостаточен: кроме разбора потока и геометрии прямоугольника ему
//! ничего не нужно, поэтому проверяется модульными тестами на синтетических
//! потоках.
//!
//! Кроме заливок есть таблицы без плашек — списки сокращений: слева короткая
//! аббревиатура, справа расшифровка, между ними широкий зазор. Их находит
//! [`borderless_tables`] — по строкам текста, которые передаёт разбор страницы.

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::editor::content;
use crate::editor::tokens::{scan_operators, Operand};
use crate::error::AppResult;
use crate::ops::Rgb;
use crate::pdfdoc::{self, Rect};

/// Заливка прямоугольника в координатах страницы.
#[derive(Debug, Clone, Copy)]
pub struct Fill {
    pub rect: Rect,
    pub color: Rgb,
}

/// Что нарисовано на странице: заливки и линейки.
///
/// Линейки — тонкие длинные полосы: нарисованные границы таблиц. Заливок у
/// такой таблицы нет вовсе, и по одним заливкам её не видно: строки её ячеек
/// склеиваются в абзацы по колонке страницы, и каждая строка ячейки
/// становится своей рамкой.
#[derive(Debug, Default)]
pub struct Painted {
    /// Заливки прямоугольников: по ним ищутся ячейки таблиц и плашки.
    pub fills: Vec<Fill>,
    /// Тонкие длинные полосы — границы таблиц и подчёркивания.
    pub rulings: Vec<Rect>,
}

/// Что за регион.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionKind {
    /// Сетка ячеек: текст каждой ячейки переводится и вписывается отдельно.
    Table,
    /// Плашка: одна крупная заливка, внутри обычные абзацы.
    Callout,
}

/// Ячейка таблицы. У плашки ячейка одна — она сама.
#[derive(Debug, Clone, Copy)]
pub struct Cell {
    /// Рамка ячейки по её тексту: по ней слова относятся к ячейке. У ячейки,
    /// найденной по сетке, рамка идёт по тексту — иначе в таблицу попал бы
    /// соседний текст, стоящий в полосе столбца.
    pub rect: Rect,
    /// Полоса столбца: место, куда вписывается перевод. Рамка по тексту его
    /// не вместит, а по краю полосы видно, как ячейка выровнена.
    pub slot: Rect,
    pub fill: Rgb,
    /// Ячейку переводить нельзя: оригинал остаётся на месте. Так держится
    /// аббревиатура в списке сокращений — её перевод разрушил бы сам список.
    pub skip_translate: bool,
}

/// Регион страницы.
#[derive(Debug, Clone)]
pub struct Region {
    pub kind: RegionKind,
    /// Габарит региона вместе с полосами: по нему снимается оригинальный текст.
    pub rect: Rect,
    pub cells: Vec<Cell>,
}

/// Сторона тоньше этого — линейка, а не ячейка.
const RULING: f32 = 2.5;
/// Минимальная длина линейки, с которой она считается границей: короткая
/// полоска у края ячейки — штрих, а не сама граница.
///
/// Порог тут маленький и абсолютный: настоящую длину границы проверяют
/// отдельно, по высоте строки страницы (см. [`rule_length_of`]).
const RULE_MIN_LENGTH: f32 = 6.0;

/// Длина границы таблицы — в долях высоты строки.
///
/// Граница ячейки короткой строки (15.84 пункта при кегле 9) короче
/// полутора кеглей, и таблица выпадала из сетки целиком: границы строк
/// рисуют по одной, и вертикаль короткой строки не доходит до половины
/// кегля. Относительный порог переживает любой кегль: чем мельче шрифт,
/// тем короче граница.
const RULE_LENGTH_EM: f32 = 0.8;
/// Допуск, с которым две линейки считаются одной границей: двойная линия и
/// обводка ячейки дают по две-три полосы на одну границу.
const RULE_CLUSTER: f32 = 3.0;
/// Зазор между отрезками одной линии: край ячейки рисуют с отступом от линии,
/// и отрезки одного края рядом — одна граница.
const RULE_GAP: f32 = 5.0;
/// Допуск, с которым линейки считаются пересекающимися: границу ячейки рисуют
/// с зазором, и линии таблицы не достают друг до друга. Зазор бывает и в
/// несколько пунктов — внешняя линия таблицы на два-три пункта не доходит до
/// боковых, и без этого допуска таблица распадалась на две половины: верхняя
/// строка оставалась без ячеек, а строки ячеек читались по частям.
const CROSS_TOLERANCE: f32 = 4.0;
/// Допуск, с которым ячейки сетки считаются накрывающими друг друга.
///
/// Ячейки сетки не накрывают друг друга, и расхождение в пару пунктов —
/// это разные ячейки, а не одна большая.
const GRID_OVERLAP: f32 = 1.0;
/// Полоса: широкая и низкая заливка — шапка таблицы или разделитель.
const BAND_MIN_WIDTH: f32 = 30.0;
const BAND_MAX_HEIGHT: f32 = 12.0;
/// Допуск, с которым края заливок считаются совпавшими.
const EDGE_TOLERANCE: f32 = 1.5;
/// Доля габарита, которую должна занимать заливка, чтобы считаться прямоугольником.
const RECT_SHARE: f32 = 0.9;
/// Наименьшая площадь плашки.
const MIN_CALLOUT_AREA: f32 = 600.0;
/// Доля листа, которую должна покрывать заливка, чтобы считаться подложкой.
const PAGE_SHARE: f32 = 0.8;
/// Сколько форм можно вложить друг в друга.
const MAX_FORM_DEPTH: u32 = 8;
/// Сколько точек берётся с кривой Безье.
const CURVE_STEPS: usize = 8;

// ---------------------------------------------------------------------------
// Матрица
// ---------------------------------------------------------------------------

/// Матрица '[a b c d e f]' в обозначениях PDF.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Matrix {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Matrix {
    const IDENTITY: Matrix = Matrix {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// 'm' после 'self': точку сначала переводит 'm', потом 'self'.
    fn then(self, m: Matrix) -> Matrix {
        Matrix {
            a: self.a * m.a + self.c * m.b,
            b: self.b * m.a + self.d * m.b,
            c: self.a * m.c + self.c * m.d,
            d: self.b * m.c + self.d * m.d,
            e: self.a * m.e + self.c * m.f + self.e,
            f: self.b * m.e + self.d * m.f + self.f,
        }
    }

    fn apply(self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }
}

/// Числа-операнды оператора; 'None', если их меньше, чем нужно.
fn nums(operands: &[Operand], count: usize) -> Option<Vec<f32>> {
    let values: Vec<f32> = operands
        .iter()
        .filter_map(Operand::number)
        .take(count)
        .collect();
    (values.len() == count).then_some(values)
}

fn matrix_of(operands: &[Operand]) -> Option<Matrix> {
    let v = nums(operands, 6)?;
    Some(Matrix {
        a: v[0],
        b: v[1],
        c: v[2],
        d: v[3],
        e: v[4],
        f: v[5],
    })
}

fn gray(value: f32) -> Rgb {
    Rgb {
        r: value,
        g: value,
        b: value,
    }
}

fn cmyk(c: f32, m: f32, y: f32, k: f32) -> Rgb {
    Rgb {
        r: (1.0 - c) * (1.0 - k),
        g: (1.0 - m) * (1.0 - k),
        b: (1.0 - y) * (1.0 - k),
    }
}

/// Цвет по операндам 'g' / 'rg' / 'k' / 'sc' / 'scn'.
fn color_of(operands: &[Operand]) -> Option<Rgb> {
    let v: Vec<f32> = operands.iter().filter_map(Operand::number).collect();
    match v.len() {
        1 => Some(gray(v[0])),
        3 => Some(Rgb {
            r: v[0],
            g: v[1],
            b: v[2],
        }),
        4 => Some(cmyk(v[0], v[1], v[2], v[3])),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Путь
// ---------------------------------------------------------------------------

/// Путь в пользовательских координатах: список подпутей из точек.
#[derive(Debug, Default)]
struct Path {
    subpaths: Vec<Vec<(f32, f32)>>,
}

impl Path {
    fn start(&mut self, x: f32, y: f32) {
        self.subpaths.push(vec![(x, y)]);
    }

    fn line(&mut self, x: f32, y: f32) {
        match self.subpaths.last_mut() {
            Some(subpath) => subpath.push((x, y)),
            None => self.start(x, y),
        }
    }

    fn last(&self) -> Option<(f32, f32)> {
        self.subpaths.last().and_then(|subpath| subpath.last().copied())
    }

    /// Кривая Безье от текущей точки. Точки с кривой берутся выборкой: точный
    /// габарит кривой считать незачем, а на прямоугольность проверяется
    /// площадь, и скруглённые углы плашки её почти не меняют.
    fn curve(&mut self, p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)) {
        let Some(p0) = self.last() else {
            return;
        };
        for step in 1..=CURVE_STEPS {
            let t = step as f32 / CURVE_STEPS as f32;
            let u = 1.0 - t;
            let x = u * u * u * p0.0 + 3.0 * u * u * t * p1.0 + 3.0 * u * t * t * p2.0 + t * t * t * p3.0;
            let y = u * u * u * p0.1 + 3.0 * u * u * t * p1.1 + 3.0 * u * t * t * p2.1 + t * t * t * p3.1;
            self.line(x, y);
        }
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.subpaths
            .push(vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)]);
    }

    fn clear(&mut self) {
        self.subpaths.clear();
    }

    /// Габарит пути в координатах страницы.
    fn device_box(&self, ctm: Matrix) -> Option<Rect> {
        let mut out: Option<Rect> = None;
        for subpath in &self.subpaths {
            for &(x, y) in subpath {
                let (dx, dy) = ctm.apply(x, y);
                out = Some(match out {
                    None => Rect {
                        x0: dx,
                        y0: dy,
                        x1: dx,
                        y1: dy,
                    },
                    Some(rect) => Rect {
                        x0: rect.x0.min(dx),
                        y0: rect.y0.min(dy),
                        x1: rect.x1.max(dx),
                        y1: rect.y1.max(dy),
                    },
                });
            }
        }
        out
    }

    /// Площадь пути в координатах страницы — сумма площадей подпутей.
    fn device_area(&self, ctm: Matrix) -> f32 {
        let mut total = 0.0;
        for subpath in &self.subpaths {
            if subpath.len() < 3 {
                continue;
            }
            let points: Vec<(f32, f32)> = subpath
                .iter()
                .map(|&(x, y)| ctm.apply(x, y))
                .collect();
            let mut sum = 0.0;
            for index in 0..points.len() {
                let (x0, y0) = points[index];
                let (x1, y1) = points[(index + 1) % points.len()];
                sum += x0 * y1 - x1 * y0;
            }
            total += sum.abs() * 0.5;
        }
        total
    }
}

// ---------------------------------------------------------------------------
// Разбор потока
// ---------------------------------------------------------------------------

/// Графическое состояние, которое меняет вид заливки.
#[derive(Debug, Clone, Copy)]
struct State {
    ctm: Matrix,
    /// Клип в координатах страницы; 'None' — клипа нет.
    clip: Option<Rect>,
    fill: Rgb,
}

/// Форма XObject: её поток, матрица, ресурсы и собственная рамка.
struct Form {
    bytes: Vec<u8>,
    matrix: Matrix,
    resources: Option<Dictionary>,
    bbox: Option<Rect>,
}

fn deref_dict(doc: &Document, object: &Object) -> Option<Dictionary> {
    match object {
        Object::Dictionary(dictionary) => Some(dictionary.clone()),
        Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
        _ => None,
    }
}

fn numbers_of_object(doc: &Document, object: &Object, count: usize) -> Option<Vec<f32>> {
    let array = match object {
        Object::Reference(id) => doc.get_object(*id).ok()?.as_array().ok()?,
        other => other.as_array().ok()?,
    };
    let values: Vec<f32> = array
        .iter()
        .take(count)
        .filter_map(|item| match item {
            Object::Integer(value) => Some(*value as f32),
            Object::Real(value) => Some(*value),
            _ => None,
        })
        .collect();
    (values.len() == count).then_some(values)
}

/// Форма по имени ресурса. Имя ищется от верхнего словаря ресурсов к
/// странице: форма без своих ресурсов пользуется ресурсами страницы.
fn form_of(doc: &Document, resources: &[Dictionary], name: &[u8]) -> Option<Form> {
    for dictionary in resources.iter().rev() {
        let Ok(xobjects) = dictionary.get(b"XObject") else {
            continue;
        };
        let Some(xobjects) = deref_dict(doc, xobjects) else {
            continue;
        };
        let Ok(target) = xobjects.get(name) else {
            continue;
        };
        let Ok(id) = target.as_reference() else {
            continue;
        };
        let Ok(Object::Stream(stream)) = doc.get_object(id) else {
            continue;
        };
        let Ok(subtype) = stream.dict.get(b"Subtype").and_then(|value| value.as_name()) else {
            continue;
        };
        // Картинка формой не является — в её потоке нет операторов рисования.
        if subtype != b"Form" {
            continue;
        }
        let matrix = stream
            .dict
            .get(b"Matrix")
            .ok()
            .and_then(|value| numbers_of_object(doc, value, 6))
            .map(|v| Matrix {
                a: v[0],
                b: v[1],
                c: v[2],
                d: v[3],
                e: v[4],
                f: v[5],
            })
            .unwrap_or(Matrix::IDENTITY);
        let own = stream
            .dict
            .get(b"Resources")
            .ok()
            .and_then(|value| deref_dict(doc, value));
        let bbox = stream
            .dict
            .get(b"BBox")
            .ok()
            .and_then(|value| numbers_of_object(doc, value, 4))
            .map(|v| Rect {
                x0: v[0].min(v[2]),
                y0: v[1].min(v[3]),
                x1: v[0].max(v[2]),
                y1: v[1].max(v[3]),
            });
        let (bytes, _warnings) = content::read_stream(doc, stream, "форма").ok()?;
        return Some(Form {
            bytes,
            matrix,
            resources: own,
            bbox,
        });
    }
    None
}

/// Пересечение двух прямоугольников. У непересекающихся прямоугольник
/// вырожденный — по нему видно, что рисовать нечего.
fn cross(a: Rect, b: Rect) -> Rect {
    Rect {
        x0: a.x0.max(b.x0),
        y0: a.y0.max(b.y0),
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
    }
}

fn clipped(rect: Rect, clip: Option<Rect>) -> Option<Rect> {
    let out = match clip {
        Some(clip) => cross(rect, clip),
        None => rect,
    };
    (out.x1 > out.x0 && out.y1 > out.y0).then_some(out)
}

/// Заливка пути: прямоугольник в координатах страницы, обрезанный клипом.
/// Непрямоугольные заливки (круги, стрелки, косые плашки) отбрасываются.
fn paint_fill(state: &State, path: &Path, out: &mut Vec<Fill>) {
    let Some(rect) = path.device_box(state.ctm) else {
        return;
    };
    let box_area = rect.width() * rect.height();
    if box_area <= 0.0 || path.device_area(state.ctm) < box_area * RECT_SHARE {
        return;
    }
    if let Some(rect) = clipped(rect, state.clip) {
        out.push(Fill {
            rect,
            color: state.fill,
        });
    }
}

/// Тонкая длинная полоса — линейка: граница таблицы или подчёркивание.
///
/// Заливка линейки — прямоугольник, и берётся только он; обводка — линия без
/// площади, и у неё берётся габарит пути.
fn ruling_of(path: &Path, ctm: Matrix, filled: bool) -> Option<Rect> {
    let rect = path.device_box(ctm)?;
    let (width, height) = (rect.width(), rect.height());
    let thin = (width <= RULING && height >= RULE_MIN_LENGTH)
        || (height <= RULING && width >= RULE_MIN_LENGTH);
    if !thin {
        return None;
    }
    if filled {
        let area = width * height;
        if area <= 0.0 || path.device_area(ctm) < area * RECT_SHARE {
            return None;
        }
    }
    Some(rect)
}

/// Читает поток и собирает заливки и линейки. Формы ('Do') разбираются после
/// потока: их состояние на момент вызова запоминается.
fn scan_stream(
    doc: &Document,
    bytes: &[u8],
    resources: &[Dictionary],
    start: State,
    out: &mut Painted,
    depth: u32,
) -> AppResult<()> {
    let mut state = start;
    let mut stack: Vec<State> = Vec::new();
    let mut path = Path::default();
    let mut pending_clip = false;
    let mut deferred: Vec<(Vec<u8>, State)> = Vec::new();

    scan_operators(bytes, |operator, operands| {
        match operator {
            "q" => stack.push(state),
            "Q" => {
                if let Some(saved) = stack.pop() {
                    state = saved;
                }
            }
            "cm" => {
                if let Some(matrix) = matrix_of(operands) {
                    state.ctm = state.ctm.then(matrix);
                }
            }
            "g" | "rg" | "k" | "sc" | "scn" => {
                if let Some(color) = color_of(operands) {
                    state.fill = color;
                }
            }
            "m" => {
                if let Some(v) = nums(operands, 2) {
                    path.start(v[0], v[1]);
                }
            }
            "l" => {
                if let Some(v) = nums(operands, 2) {
                    path.line(v[0], v[1]);
                }
            }
            "c" => {
                if let Some(v) = nums(operands, 6) {
                    path.curve((v[0], v[1]), (v[2], v[3]), (v[4], v[5]));
                }
            }
            "v" => {
                if let Some(v) = nums(operands, 4) {
                    let from = path.last().unwrap_or((0.0, 0.0));
                    path.curve(from, (v[0], v[1]), (v[2], v[3]));
                }
            }
            "y" => {
                if let Some(v) = nums(operands, 4) {
                    path.curve((v[0], v[1]), (v[2], v[3]), (v[2], v[3]));
                }
            }
            "re" => {
                if let Some(v) = nums(operands, 4) {
                    path.rect(v[0], v[1], v[2], v[3]);
                }
            }
            "W" | "W*" => pending_clip = true,
            "n" | "f" | "F" | "f*" | "B" | "B*" | "b" | "b*" | "S" | "s" => {
                // Клип ставится по пути, который только что построен, и
                // действует на него самого.
                if pending_clip {
                    pending_clip = false;
                    if let Some(rect) = path.device_box(state.ctm) {
                        state.clip = Some(match state.clip {
                            Some(current) => cross(current, rect),
                            None => rect,
                        });
                    }
                }
                let filled = matches!(operator, "f" | "F" | "f*" | "B" | "B*" | "b" | "b*");
                if filled {
                    paint_fill(&state, &path, &mut out.fills);
                }
                // Границы таблиц рисуют и заливкой, и обводкой; и то и другое —
                // линейка, если полоса тонкая и длинная.
                if filled || matches!(operator, "S" | "s") {
                    if let Some(rect) = ruling_of(&path, state.ctm, filled) {
                        out.rulings.push(rect);
                    }
                }
                path.clear();
            }
            "Do" => {
                if let Some(Operand::Name(name)) = operands.first() {
                    deferred.push((name.clone(), state));
                }
            }
            _ => {}
        }
        false
    })?;

    for (name, at) in deferred {
        if depth >= MAX_FORM_DEPTH {
            continue;
        }
        let Some(form) = form_of(doc, resources, &name) else {
            continue;
        };
        let ctm = at.ctm.then(form.matrix);
        let mut clip = at.clip;
        if let Some(bbox) = form.bbox {
            let corners = [
                ctm.apply(bbox.x0, bbox.y0),
                ctm.apply(bbox.x1, bbox.y0),
                ctm.apply(bbox.x0, bbox.y1),
                ctm.apply(bbox.x1, bbox.y1),
            ];
            let device = Rect {
                x0: corners.iter().map(|c| c.0).fold(f32::MAX, f32::min),
                y0: corners.iter().map(|c| c.1).fold(f32::MAX, f32::min),
                x1: corners.iter().map(|c| c.0).fold(f32::MIN, f32::max),
                y1: corners.iter().map(|c| c.1).fold(f32::MIN, f32::max),
            };
            clip = Some(match clip {
                Some(current) => cross(current, device),
                None => device,
            });
        }
        let mut nested = resources.to_vec();
        if let Some(own) = form.resources {
            nested.push(own);
        }
        let _ = scan_stream(
            doc,
            &form.bytes,
            &nested,
            State {
                ctm,
                clip,
                fill: at.fill,
            },
            out,
            depth + 1,
        );
    }
    Ok(())
}

/// Заливки страницы. Поток, который не читается, регионов не даёт вовсе:
/// по недочитанному потоку таблицу не опознать, а ломать перевод нельзя.
pub fn page_fills(doc: &Document, page_id: ObjectId) -> Vec<Fill> {
    page_painted(doc, page_id).fills
}

/// Заливки и линейки страницы: по заливкам ищутся ячейки таблиц и плашки, по
/// линейкам — таблица, нарисованная линиями.
pub fn page_painted(doc: &Document, page_id: ObjectId) -> Painted {
    let Ok(raw) = content::read_raw(doc, page_id) else {
        return Painted::default();
    };
    let resources = vec![pdfdoc::effective_resources(doc, page_id)];
    let mut out = Painted::default();
    let start = State {
        ctm: Matrix::IDENTITY,
        clip: None,
        fill: Rgb::default(),
    };
    if scan_stream(doc, &raw.bytes, &resources, start, &mut out, 0).is_err() {
        return Painted::default();
    }
    out
}

/// Регионы страницы: таблицы и плашки.
pub fn page_regions(doc: &Document, page_id: ObjectId) -> Vec<Region> {
    regions_of(&page_fills(doc, page_id), pdfdoc::visible_box(doc, page_id))
}

// ---------------------------------------------------------------------------
// Компоненты и сетка
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FillClass {
    /// Кандидат в ячейки.
    Cell,
    /// Полоса: в сетку входит, ячейкой не является.
    Band,
    /// Линейка: разделитель, в сетку не входит.
    Ruling,
    /// Подложка во весь лист.
    Backdrop,
}

fn classify(fill: &Fill, page: Rect) -> FillClass {
    let (w, h) = (fill.rect.width(), fill.rect.height());
    if w <= RULING || h <= RULING {
        FillClass::Ruling
    } else if w >= BAND_MIN_WIDTH && h <= BAND_MAX_HEIGHT {
        FillClass::Band
    } else if w >= page.width() * PAGE_SHARE && h >= page.height() * PAGE_SHARE {
        FillClass::Backdrop
    } else {
        FillClass::Cell
    }
}

/// Касаются ли прямоугольники с допуском `gap`.
fn near(a: Rect, b: Rect, gap: f32) -> bool {
    a.x0 <= b.x1 + gap
        && b.x0 <= a.x1 + gap
        && a.y0 <= b.y1 + gap
        && b.y0 <= a.y1 + gap
}

fn union(a: Rect, b: Rect) -> Rect {
    Rect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
}

/// Связные компоненты прямоугольников: касание или перекрытие — одна группа.
fn components(rects: &[Rect]) -> Vec<Vec<usize>> {
    components_gap(rects, EDGE_TOLERANCE)
}

/// Связные компоненты прямоугольников с зазором.
///
/// Соседние ячейки таблицы разделены белым швом в несколько пунктов, и по
/// одному касанию они в разные группы попали бы: таблица рассыпалась бы на
/// отдельные прямоугольники, и сетки ячеек не было бы вовсе.
fn components_gap(rects: &[Rect], gap: f32) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..rects.len()).collect();

    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }

    for i in 0..rects.len() {
        for j in (i + 1)..rects.len() {
            if near(rects[i], rects[j], gap) {
                let (ri, rj) = (find(&mut parent, i), find(&mut parent, j));
                if ri != rj {
                    parent[ri] = rj;
                }
            }
        }
    }

    let roots: Vec<usize> = (0..rects.len()).map(|index| find(&mut parent, index)).collect();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        match groups.iter_mut().find(|group| roots[group[0]] == *root) {
            Some(group) => group.push(index),
            None => groups.push(vec![index]),
        }
    }
    groups
}

/// Схлопывает близкие значения в одно — первое в группе.
fn cluster(mut values: Vec<f32>, tolerance: f32) -> Vec<f32> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f32> = Vec::new();
    for value in values {
        match out.last() {
            Some(first) if value - *first <= tolerance => {}
            _ => out.push(value),
        }
    }
    out
}

fn snap(value: f32, clusters: &[f32]) -> f32 {
    clusters
        .iter()
        .copied()
        .min_by(|a, b| {
            (a - value)
                .abs()
                .partial_cmp(&(b - value).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .filter(|nearest| (nearest - value).abs() <= EDGE_TOLERANCE)
        .unwrap_or(value)
}

fn same_rect(a: Rect, b: Rect) -> bool {
    (a.x0 - b.x0).abs() < 0.01
        && (a.y0 - b.y0).abs() < 0.01
        && (a.x1 - b.x1).abs() < 0.01
        && (a.y1 - b.y1).abs() < 0.01
}

fn contains(outer: Rect, inner: Rect) -> bool {
    outer.x0 <= inner.x0 + 0.5
        && outer.y0 <= inner.y0 + 0.5
        && outer.x1 >= inner.x1 - 0.5
        && outer.y1 >= inner.y1 - 0.5
}

/// Приводит ячейки к сетке: края притягиваются к общим границам, дубликаты
/// схлопываются, заливка поверх более крупной считается оформлением.
fn tidy(cells: Vec<Cell>) -> Vec<Cell> {
    let xs = cluster(
        cells.iter().flat_map(|cell| [cell.rect.x0, cell.rect.x1]).collect(),
        EDGE_TOLERANCE,
    );
    let ys = cluster(
        cells.iter().flat_map(|cell| [cell.rect.y0, cell.rect.y1]).collect(),
        EDGE_TOLERANCE,
    );

    let mut out: Vec<Cell> = Vec::new();
    for cell in cells {
        let rect = Rect {
            x0: snap(cell.rect.x0, &xs),
            y0: snap(cell.rect.y0, &ys),
            x1: snap(cell.rect.x1, &xs),
            y1: snap(cell.rect.y1, &ys),
        };
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            continue;
        }
        if out.iter().any(|other| same_rect(other.rect, rect)) {
            continue;
        }
        out.push(Cell {
            rect,
            slot: cell.slot,
            fill: cell.fill,
            skip_translate: cell.skip_translate,
        });
    }

    let mut keep = vec![true; out.len()];
    for (index, cell) in out.iter().enumerate() {
        for (other_index, other) in out.iter().enumerate() {
            if index != other_index
                && !same_rect(other.rect, cell.rect)
                && contains(other.rect, cell.rect)
            {
                keep[index] = false;
                break;
            }
        }
    }
    out.into_iter()
        .zip(keep)
        .filter_map(|(cell, keep)| keep.then_some(cell))
        .collect()
}

/// Регионы по заливкам страницы.
///
/// 'page' — видимая часть листа: заливка, покрывающая её целиком, считается
/// подложкой и в разбор не идёт.
pub fn regions_of(fills: &[Fill], page: Rect) -> Vec<Region> {
    let members: Vec<(Fill, FillClass)> = fills
        .iter()
        .map(|fill| (*fill, classify(fill, page)))
        .filter(|(_, class)| matches!(class, FillClass::Cell | FillClass::Band))
        .collect();
    let rects: Vec<Rect> = members.iter().map(|(fill, _)| fill.rect).collect();

    let mut regions: Vec<Region> = Vec::new();
    for group in components(&rects) {
        let cells = tidy(
            group
                .iter()
                .filter(|&&index| members[index].1 == FillClass::Cell)
                .map(|&index| Cell {
                    rect: members[index].0.rect,
                    slot: members[index].0.rect,
                    fill: members[index].0.color,
                    skip_translate: false,
                })
                .collect(),
        );
        let Some(first) = cells.first().cloned() else {
            continue;
        };
        // Число столбцов — по левым краям ячеек. Считать
        // вместе левый и правый края нельзя: у таблицы с одним столбцом их
        // как раз два, и такая таблица выглядит как настоящая. А по одному
        // столбцу текст не выравнивается по ячейкам — это рамка, и текст в
        // ней идёт абзацами.
        //
        // Число строк — по обоим краям, как было: строка в одну линию строк
        // одна, но края у неё два, и таблица из одной строки таблицей и
        // остаётся.
        let columns = cluster(
            cells.iter().map(|cell| cell.rect.x0).collect(),
            EDGE_TOLERANCE,
        )
        .len();
        let rows = cluster(
            cells.iter().flat_map(|cell| [cell.rect.y0, cell.rect.y1]).collect(),
            EDGE_TOLERANCE,
        )
        .len();
        let mut rect = cells
            .iter()
            .map(|cell| cell.rect)
            .reduce(union)
            .expect("ячейки есть");
        for &index in &group {
            if members[index].1 == FillClass::Band {
                rect = union(rect, members[index].0.rect);
            }
        }
        let area = rect.width() * rect.height();
        let kind = if cells.len() >= 2 && columns >= 2 && rows >= 2 {
            RegionKind::Table
        } else if area >= MIN_CALLOUT_AREA {
            // Рамка: один столбец или одна ячейка. Ячейка у неё одна — вся
            // область: иначе текст в ней читался бы по ячейкам, а не
            // абзацами.
            RegionKind::Callout
        } else {
            continue;
        };
        let cells = if kind == RegionKind::Callout {
            vec![Cell {
                rect,
                slot: rect,
                fill: first.fill,
                skip_translate: false,
            }]
        } else {
            cells
        };
        regions.push(Region { kind, rect, cells });
    }

    // Сверху вниз, слева направо — порядок чтения страницы.
    regions.sort_by(|a, b| {
        b.rect
            .y1
            .partial_cmp(&a.rect.y1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.rect
                    .x0
                    .partial_cmp(&b.rect.x0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    regions
}

/// Ячейка региона, в которой лежит точка. Край расширен на полпункта: знак на
/// границе ячейки относится к ней, а не к соседу.
pub fn cell_at(region: &Region, x: f32, y: f32) -> Option<usize> {
    region.cells.iter().position(|cell| {
        x >= cell.rect.x0 - 0.5
            && x <= cell.rect.x1 + 0.5
            && y >= cell.rect.y0 - 0.5
            && y <= cell.rect.y1 + 0.5
    })
}
// ---------------------------------------------------------------------------
// Настоящие ячейки: сетка по заливкам
// ---------------------------------------------------------------------------

/// Прямоугольник заливки — вход для построения сетки ячеек.
///
/// Отдельное имя нужно, чтобы по сигнатуре функции было видно: на входе
/// именно прямоугольники заливки, а не произвольные области страницы.
pub type FillRect = Fill;

/// Белый шов между соседними ячейками — до этого размера он считается швом
/// одной таблицы, а не разрывом между двумя таблицами.
const MERGE_GAP: f32 = 4.5;

/// Допуск, с которым совпадающие края заливок считаются одним краем.
const CELL_EDGE: f32 = 1.0;

/// Ниже этого прямоугольник — линейка, а не ячейка: подчёркивание строки.
const MIN_CELL_HEIGHT: f32 = 6.0;

/// Уже этого — тонкая линейка, а не ячейка: вертикальный разделитель.
const MIN_CELL_WIDTH: f32 = 12.0;

/// Доля листа, которую занимает заливка, — и она считается подложкой.
const BACKDROP_SHARE: f32 = 0.85;

/// Ячейка таблицы, найденной по заливкам.
///
/// В отличие от ячейки, найденной по выравниванию, у неё есть настоящие
/// границы: прямоугольник заливки, расширенный до середины белого шва с
/// соседями. По этим границам слово относится к ячейке однозначно, и
/// внутри ячейки не ищется ни межколонников, ни виртуальных столбцов.
#[derive(Debug, Clone, Copy)]
pub struct TableCellBox {
    /// Номер строки сетки — сверху вниз.
    pub row: usize,
    /// Номер столбца сетки — слева направо.
    pub col: usize,
    /// Сколько строк сетки занимает ячейка.
    pub row_span: usize,
    /// Сколько столбцов сетки занимает ячейка.
    pub col_span: usize,
    /// Рамка ячейки — до середины белого шва с соседями.
    pub rect: Rect,
}

/// Таблица, найденная по заливкам: сетка настоящих ячеек.
#[derive(Debug, Clone)]
pub struct TableRegion {
    /// Габарит таблицы.
    pub bbox: Rect,
    /// Ячейки в порядке строк и столбцов.
    pub cells: Vec<TableCellBox>,
}

/// Ячейки таблицы, нарисованной линиями.
///
/// Линии дают настоящие, видимые границы: рамка ячейки совпадает с
/// нарисованной сеткой. Заливок у такой таблицы нет вовсе, и по заливкам она
/// для просмотрщика не отличима от обычного текста: слова её ячеек
/// склеиваются в одну строку, а курсор в пустом поле ячейки утягивает
/// выделение в соседнюю строку.
///
/// Сетка строится по полосам между линиями. Ячейка, в которой нет слов, ячейкой
/// не считается: пустых пересечений сетки на странице бывает много, и
/// оставлять их в таблице значит завалить слой пустыми контейнерами.
/// Ячейки таблицы, нарисованной линиями.
///
/// Ячейки считаются по полосам строк: полосу делят вертикали, до неё
/// доходящие. У таблиц Word границы строк разные — строка заголовка и строки
/// данных рисуются по своим колонкам, — и общая сетка из всех вертикалей
/// разрезала бы ячейку заголовка пополам, а таблица распалась бы на куски.
///
/// Слова относятся к ячейке по центру слова, а ячейка без слов таблицей не
/// считается: рамка без текста — это просто рамка.
pub fn detect_ruled_grid_cells(
    verticals: &[GridLine],
    horizontals: &[GridLine],
    words: &[Rect],
) -> Vec<TableRegion> {
    if verticals.len() < 3 || horizontals.len() < 3 {
        return Vec::new();
    }
    let mut tables: Vec<TableRegion> = Vec::new();
    let mut filled = 0usize;
    for (vs, hs) in ruling_groups(verticals, horizontals) {
        let group_verticals: Vec<GridLine> = vs.iter().map(|&index| verticals[index]).collect();
        let group_horizontals: Vec<GridLine> = hs.iter().map(|&index| horizontals[index]).collect();
        // Слова соседней таблицы в сетку этой не попадают: строка, чей центр
        // случайно сюда упал, заняла бы ячейку и увела её текст.
        let x0 = group_verticals
            .iter()
            .map(|line| line.at)
            .fold(f32::MAX, f32::min);
        let x1 = group_verticals
            .iter()
            .map(|line| line.at)
            .fold(f32::MIN, f32::max);
        let y0 = group_horizontals
            .iter()
            .map(|line| line.at)
            .fold(f32::MAX, f32::min);
        let y1 = group_horizontals
            .iter()
            .map(|line| line.at)
            .fold(f32::MIN, f32::max);
        let inside: Vec<Rect> = words
            .iter()
            .copied()
            .filter(|word| {
                let cx = (word.x0 + word.x1) / 2.0;
                let cy = (word.y0 + word.y1) / 2.0;
                cx >= x0 - 1.0 && cx <= x1 + 1.0 && cy >= y0 - 1.0 && cy <= y1 + 1.0
            })
            .collect();
        let (group_tables, count) = cells_of_group(&group_verticals, &group_horizontals, &inside);
        tables.extend(group_tables);
        filled += count;
    }
    // Меньше четырёх ячеек с текстом — это не таблица, а рамка или
    // подчёркивание.
    if filled < 4 {
        return Vec::new();
    }
    tables
}

/// Угол сетки: пересечение вертикали и горизонтали.
#[derive(Debug, Clone, Copy)]
struct GridPoint {
    /// X угла: положение вертикали.
    x: f32,
    /// Y угла: положение горизонтали.
    y: f32,
}

/// Ячейка сетки: прямоугольник и число слов в нём.
#[derive(Debug, Clone, Copy)]
struct GridCell {
    rect: Rect,
    /// Сколько слов в ячейке.
    words: usize,
}

/// Ячейки группы линий: замкнутые прямоугольники.
///
/// Ячейка ищется от угла: из левого верхнего угла идём вправо по своей
/// горизонтали и вниз по своей вертикали до ближайших углов, и прямоугольник
/// считается ячейкой, только если он замкнут — нарисованы все четыре стороны.
///
/// Объединённая ячейка получается сама: у шапки на два столбца вертикаль между
/// столбцами не доходит до низа, и замкнутым выходит прямоугольник шире. Общая
/// сетка из всех линий такой шапку разрезала бы пополам.
fn cells_of_group(
    verticals: &[GridLine],
    horizontals: &[GridLine],
    words: &[Rect],
) -> (Vec<TableRegion>, usize) {
    let points = grid_points(verticals, horizontals);
    let mut found: Vec<GridCell> = Vec::new();
    for origin in points.iter() {
        let Some(rect) = smallest_cell(verticals, horizontals, &points, *origin) else {
            continue;
        };
        found.push(GridCell { rect, words: 0 });
    }
    if found.is_empty() {
        return (Vec::new(), 0);
    }
    // Ячейки не накрывают друг друга: из двух накрывающихся берём меньшую,
    // иначе широкая рамка накрыла бы несколько столбцов сразу.
    let mut order: Vec<usize> = (0..found.len()).collect();
    order.sort_by(|&a, &b| {
        area(found[a].rect)
            .partial_cmp(&area(found[b].rect))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut cells: Vec<GridCell> = Vec::new();
    for index in order {
        let rect = found[index].rect;
        if cells.iter().any(|cell| overlaps(cell.rect, rect)) {
            continue;
        }
        cells.push(GridCell { rect, words: 0 });
    }
    // Слова — в ячейки, по центру слова.
    for word in words {
        let cx = (word.x0 + word.x1) / 2.0;
        let cy = (word.y0 + word.y1) / 2.0;
        for cell in cells.iter_mut() {
            if cx >= cell.rect.x0
                && cx <= cell.rect.x1
                && cy >= cell.rect.y0
                && cy <= cell.rect.y1
            {
                cell.words += 1;
                break;
            }
        }
    }
    let tables = tables_of_cells(&cells);
    let filled: usize = tables.iter().map(|table| table.cells.len()).sum();
    (tables, filled)
}

/// Углы сетки: пересечения вертикалей и горизонталей.
fn grid_points(verticals: &[GridLine], horizontals: &[GridLine]) -> Vec<GridPoint> {
    let mut points: Vec<GridPoint> = Vec::new();
    for vertical in verticals {
        for horizontal in horizontals {
            if !crosses(vertical, horizontal) {
                continue;
            }
            let point = GridPoint {
                x: vertical.at,
                y: horizontal.at,
            };
            // Обводка ячейки даёт две линии одной границы, и угол на их
            // пересечении — один.
            if points.iter().any(|other| {
                (other.x - point.x).abs() <= CROSS_TOLERANCE
                    && (other.y - point.y).abs() <= CROSS_TOLERANCE
            }) {
                continue;
            }
            points.push(point);
        }
    }
    // Обход сверху вниз, слева направо.
    points.sort_by(|a, b| b.y.total_cmp(&a.y).then(a.x.total_cmp(&b.x)));
    points
}

/// Ячейка от угла: ближайший замкнутый прямоугольник.
///
/// От угла идём вправо по своей горизонтали и вниз по своей вертикали. Пары
/// «нижний угол, правый угол» перебираются от ближайших к дальним, и берётся
/// первая, у которой замкнуты все четыре стороны.
fn smallest_cell(
    verticals: &[GridLine],
    horizontals: &[GridLine],
    points: &[GridPoint],
    origin: GridPoint,
) -> Option<Rect> {
    // Нижние углы: тот же столбец, ниже. Ближний — первым.
    let mut below: Vec<GridPoint> = points
        .iter()
        .copied()
        .filter(|point| {
            (point.x - origin.x).abs() <= CROSS_TOLERANCE && point.y < origin.y - CROSS_TOLERANCE
        })
        .collect();
    below.sort_by(|a, b| b.y.total_cmp(&a.y));
    // Правые углы: та же строка, правее.
    let mut right: Vec<GridPoint> = points
        .iter()
        .copied()
        .filter(|point| {
            (point.y - origin.y).abs() <= CROSS_TOLERANCE && point.x > origin.x + CROSS_TOLERANCE
        })
        .collect();
    right.sort_by(|a, b| a.x.total_cmp(&b.x));
    for bottom in below.iter() {
        for side in right.iter() {
            let corner = GridPoint {
                x: side.x,
                y: bottom.y,
            };
            // Угол прямоугольника — настоящий угол сетки.
            if !points.iter().any(|point| {
                (point.x - corner.x).abs() <= CROSS_TOLERANCE
                    && (point.y - corner.y).abs() <= CROSS_TOLERANCE
            }) {
                continue;
            }
            if !edge_connects(verticals, horizontals, origin, *side)
                || !edge_connects(verticals, horizontals, origin, *bottom)
                || !edge_connects(verticals, horizontals, *side, corner)
                || !edge_connects(verticals, horizontals, *bottom, corner)
            {
                continue;
            }
            return Some(Rect::new(origin.x, bottom.y, side.x, origin.y));
        }
    }
    None
}

/// Соединяет ли линия две точки.
///
/// Две точки одного столбца соединяет вертикаль, две точки одной строки —
/// горизонталь. Линия должна покрывать весь промежуток между точками: обрывок
/// границы ячейку не замыкает.
fn edge_connects(
    verticals: &[GridLine],
    horizontals: &[GridLine],
    a: GridPoint,
    b: GridPoint,
) -> bool {
    if (a.x - b.x).abs() <= CROSS_TOLERANCE {
        let (low, high) = (a.y.min(b.y), a.y.max(b.y));
        return verticals.iter().any(|line| {
            (line.at - a.x).abs() <= CROSS_TOLERANCE
                && line.from <= low + CROSS_TOLERANCE
                && line.to >= high - CROSS_TOLERANCE
        });
    }
    if (a.y - b.y).abs() <= CROSS_TOLERANCE {
        let (low, high) = (a.x.min(b.x), a.x.max(b.x));
        return horizontals.iter().any(|line| {
            (line.at - a.y).abs() <= CROSS_TOLERANCE
                && line.from <= low + CROSS_TOLERANCE
                && line.to >= high - CROSS_TOLERANCE
        });
    }
    false
}

/// Таблицы группы: ячейки, соприкасающиеся краями.
///
/// Две ячейки одной таблицы делят границу: по вертикали или по горизонтали.
/// Ячейки разных таблиц не соприкасаются: между ними пустое поле или другая
/// таблица.
fn tables_of_cells(cells: &[GridCell]) -> Vec<TableRegion> {
    let count = cells.len();
    let mut parent: Vec<usize> = (0..count).collect();

    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }

    for i in 0..count {
        for j in (i + 1)..count {
            if !touches(cells[i].rect, cells[j].rect) {
                continue;
            }
            let (a, b) = (find(&mut parent, i), find(&mut parent, j));
            if a != b {
                parent[a] = b;
            }
        }
    }
    let mut roots: Vec<usize> = Vec::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for index in 0..count {
        let root = find(&mut parent, index);
        let position = match roots.iter().position(|&known| known == root) {
            Some(position) => position,
            None => {
                roots.push(root);
                groups.push(Vec::new());
                roots.len() - 1
            }
        };
        groups[position].push(index);
    }
    let mut tables: Vec<TableRegion> = Vec::new();
    for group in groups {
        let members: Vec<&GridCell> = group.iter().map(|&index| &cells[index]).collect();
        let built = grid_numbers(&members);
        if built.is_empty() {
            continue;
        }
        let mut bbox = built[0].rect;
        for cell in built.iter().skip(1) {
            bbox = Rect::new(
                bbox.x0.min(cell.rect.x0),
                bbox.y0.min(cell.rect.y0),
                bbox.x1.max(cell.rect.x1),
                bbox.y1.max(cell.rect.y1),
            );
        }
        tables.push(TableRegion { bbox, cells: built });
    }
    // Порядок чтения: сверху вниз, слева направо.
    tables.sort_by(|a, b| {
        b.bbox
            .y1
            .partial_cmp(&a.bbox.y1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    tables
}

/// Ячейки таблицы с номерами строк и столбцов.
///
/// Номера считаются по границам таблицы — по всем краям её ячеек. Объединённая
/// ячейка закрывает несколько слотов сетки, и её размах это показывает.
fn grid_numbers(cells: &[&GridCell]) -> Vec<TableCellBox> {
    let mut xs: Vec<f32> = Vec::new();
    let mut ys: Vec<f32> = Vec::new();
    for cell in cells {
        xs.push(cell.rect.x0);
        xs.push(cell.rect.x1);
        ys.push(cell.rect.y0);
        ys.push(cell.rect.y1);
    }
    let xs = cluster_edges(xs);
    let mut ys = cluster_edges(ys);
    ys.reverse();
    let mut out: Vec<TableCellBox> = Vec::new();
    for cell in cells {
        // Ячейка без слов ячейкой не считается: пустых пересечений сетки на
        // странице бывает много.
        if cell.words == 0 {
            continue;
        }
        let col = edge_index(&xs, cell.rect.x0);
        let col_end = edge_index(&xs, cell.rect.x1);
        let row = edge_index(&ys, cell.rect.y1);
        let row_end = edge_index(&ys, cell.rect.y0);
        out.push(TableCellBox {
            row,
            col,
            row_span: row_end.saturating_sub(row).max(1),
            col_span: col_end.saturating_sub(col).max(1),
            rect: cell.rect,
        });
    }
    // Порядок чтения: сверху вниз, слева направо.
    out.sort_by(|a, b| a.row.cmp(&b.row).then(a.col.cmp(&b.col)));
    out
}

/// Границы таблицы: близкие координаты — одна граница.
///
/// Края ячеек одной линии могут отличаться на пару пунктов: линия собрана из
/// отрезков, и у каждого свой край.
fn cluster_edges(mut values: Vec<f32>) -> Vec<f32> {
    values.sort_by(f32::total_cmp);
    let mut out: Vec<f32> = Vec::new();
    for value in values {
        match out.last() {
            Some(first) if value - *first <= CROSS_TOLERANCE => {}
            _ => out.push(value),
        }
    }
    out
}

/// Номер границы в списке: ближайшая к значению.
fn edge_index(values: &[f32], value: f32) -> usize {
    let mut best = 0usize;
    let mut delta = f32::MAX;
    for (index, &candidate) in values.iter().enumerate() {
        let distance = (candidate - value).abs();
        if distance < delta {
            delta = distance;
            best = index;
        }
    }
    best
}

/// Соприкасаются ли две ячейки: делят границу.
fn touches(a: Rect, b: Rect) -> bool {
    let vertical = ((a.x1 - b.x0).abs() <= CROSS_TOLERANCE
        || (b.x1 - a.x0).abs() <= CROSS_TOLERANCE)
        && a.y0 < b.y1 - CROSS_TOLERANCE
        && b.y0 < a.y1 - CROSS_TOLERANCE;
    let horizontal = ((a.y1 - b.y0).abs() <= CROSS_TOLERANCE
        || (b.y1 - a.y0).abs() <= CROSS_TOLERANCE)
        && a.x0 < b.x1 - CROSS_TOLERANCE
        && b.x0 < a.x1 - CROSS_TOLERANCE;
    vertical || horizontal
}

/// Накрывают ли два прямоугольника друг друга.
fn overlaps(a: Rect, b: Rect) -> bool {
    a.x0 < b.x1 - GRID_OVERLAP
        && b.x0 < a.x1 - GRID_OVERLAP
        && a.y0 < b.y1 - GRID_OVERLAP
        && b.y0 < a.y1 - GRID_OVERLAP
}

/// Площадь прямоугольника.
fn area(rect: Rect) -> f32 {
    (rect.width() * rect.height()).max(0.0)
}

/// Полоса, в которую попадает координата: между соседними линиями.


/// Линия сетки: положение и размах.
///
/// Положение: x у вертикали, y у горизонтали. Размах нужен, чтобы знать, до
/// какой полосы строк линия доходит: у таблиц Word границы строк разные, и
/// вертикаль одной строки не делит соседнюю.
#[derive(Debug, Clone, Copy)]
pub struct GridLine {
    /// Положение: x у вертикали, y у горизонтали.
    pub at: f32,
    /// Размах по другой оси: от и до.
    pub from: f32,
    pub to: f32,
}

/// Длина границы таблицы — по высоте строки страницы.
///
/// За основу берётся медиана высоты строк: у страницы с мелким шрифтом и
/// границы короче, и абсолютный порог в пунктах мелкий шрифт отсекал.
pub fn rule_length_of(words: &[Rect]) -> f32 {
    let mut heights: Vec<f32> = words
        .iter()
        .filter(|word| word.height() > 0.0)
        .map(|word| word.height())
        .collect();
    if heights.is_empty() {
        return RULE_MIN_LENGTH;
    }
    heights.sort_by(f32::total_cmp);
    let median = heights[heights.len() / 2];
    (RULE_LENGTH_EM * median).max(RULE_MIN_LENGTH)
}

/// Вертикали и горизонтали страницы: линейки, собранные в линии.
///
/// Отрезки одного края ячейки рядом — одна линия: и размах её берётся их
/// объединением, и пересечения считаются с ней, а не с каждым отрезком.
///
/// Длина отрезка сравнивается с порогом страницы: короткий штрих у края
/// ячейки линией не считается.
fn ruling_lines(rulings: &[Rect], min_length: f32) -> (Vec<GridLine>, Vec<GridLine>) {
    let mut verticals: Vec<GridLine> = Vec::new();
    let mut horizontals: Vec<GridLine> = Vec::new();
    for rect in rulings {
        let (width, height) = (rect.width(), rect.height());
        if width <= RULING && height >= min_length {
            merge_axis(&mut verticals, (rect.x0 + rect.x1) / 2.0, rect.y0, rect.y1);
        } else if height <= RULING && width >= min_length {
            merge_axis(&mut horizontals, (rect.y0 + rect.y1) / 2.0, rect.x0, rect.x1);
        }
    }
    (verticals, horizontals)
}

/// Добавляет отрезок к линии того же положения: близкие полосы — одна
/// граница, а размах её — объединение отрезков.
///
/// Отрезок должен дотягиваться до линии: у таблиц на странице левая граница
/// одна и та же, и без проверки размаха таблицы слились бы в одну.
fn merge_axis(lines: &mut Vec<GridLine>, at: f32, from: f32, to: f32) {
    let mut best: Option<(usize, f32)> = None;
    for (index, line) in lines.iter().enumerate() {
        if (line.at - at).abs() > RULE_CLUSTER {
            continue;
        }
        let gap = if from > line.to {
            from - line.to
        } else if line.from > to {
            line.from - to
        } else {
            0.0
        };
        if gap > RULE_GAP {
            continue;
        }
        match best {
            Some((_, smallest)) if smallest <= gap => {}
            _ => best = Some((index, gap)),
        }
    }
    match best {
        Some((index, _)) => {
            let line = &mut lines[index];
            line.from = line.from.min(from);
            line.to = line.to.max(to);
        }
        None => lines.push(GridLine { at, from, to }),
    }
}

/// Пересекаются ли вертикаль и горизонталь.
///
/// Границы ячеек рисуют с зазором, и без допуска пересечение не считается:
/// линии ячейки не доходят до линий соседних.
fn crosses(vertical: &GridLine, horizontal: &GridLine) -> bool {
    vertical.at >= horizontal.from - CROSS_TOLERANCE
        && vertical.at <= horizontal.to + CROSS_TOLERANCE
        && horizontal.at >= vertical.from - CROSS_TOLERANCE
        && horizontal.at <= vertical.to + CROSS_TOLERANCE
}

/// Таблицы страницы: группы линий, пересекающихся друг с другом.
///
/// Линии одной таблицы пересекаются: горизонталь проходит от вертикали до
/// вертикали. Линии разных таблиц не пересекаются, и делить их надо по
/// пересечению, а не по положению: левая граница листа у всех таблиц одна,
/// и общая сетка разрезала бы ячейку одной таблицы колонкой другой.
/// Таблицы страницы: группы линий, пересекающихся друг с другом.
///
/// Линии одной таблицы пересекаются: горизонталь проходит от вертикали до
/// вертикали. Линии разных таблиц не пересекаются, и делить их надо по
/// пересечению, а не по положению: левая граница листа у всех таблиц одна,
/// и общая сетка разрезала бы ячейку одной таблицы колонкой другой.
fn ruling_groups(verticals: &[GridLine], horizontals: &[GridLine]) -> Vec<(Vec<usize>, Vec<usize>)> {
    let count = verticals.len() + horizontals.len();
    let mut parent: Vec<usize> = (0..count).collect();

    fn find(parent: &mut [usize], mut index: usize) -> usize {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    }

    for (i, vertical) in verticals.iter().enumerate() {
        for (j, horizontal) in horizontals.iter().enumerate() {
            if !crosses(vertical, horizontal) {
                continue;
            }
            let (a, b) = (find(&mut parent, i), find(&mut parent, verticals.len() + j));
            if a != b {
                parent[a] = b;
            }
        }
    }

    // Группы: корень объединения — номер группы.
    let mut roots: Vec<usize> = Vec::new();
    let mut groups: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for index in 0..count {
        let root = find(&mut parent, index);
        let position = match roots.iter().position(|&known| known == root) {
            Some(position) => position,
            None => {
                roots.push(root);
                groups.push((Vec::new(), Vec::new()));
                roots.len() - 1
            }
        };
        if index < verticals.len() {
            groups[position].0.push(index);
        } else {
            groups[position].1.push(index - verticals.len());
        }
    }

    let mut out: Vec<(Vec<usize>, Vec<usize>)> = Vec::new();
    for (vs, hs) in groups {
        if vs.len() < 2 || hs.len() < 2 {
            continue;
        }
        let xs = cluster_positions(vs.iter().map(|&index| verticals[index].at).collect());
        let ys = cluster_positions(hs.iter().map(|&index| horizontals[index].at).collect());
        if xs.len() < 2 || ys.len() < 2 {
            continue;
        }
        out.push((vs, hs));
    }
    out
}

/// Схлопывает близкие координаты в одну: двойная линия и обводка ячейки дают
/// по две-три полосы на одну границу.
fn cluster_positions(mut values: Vec<f32>) -> Vec<f32> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f32> = Vec::new();
    for value in values {
        match out.last() {
            Some(first) if value - *first <= RULE_CLUSTER => {}
            _ => out.push(value),
        }
    }
    out
}

/// Таблица, нарисованная линиями, — регион для редактора рамок.
///
/// Границы такой таблицы видимы, но заливок у неё нет: по одним заливкам её не
/// найти, строки её ячеек склеиваются в абзацы по колонке страницы, и каждая
/// строка ячейки становится своей рамкой. Ячейки берутся из сетки по
/// линейкам тем же приёмом, что и в текстовом слое.
/// Таблица, нарисованная линиями, — регион для редактора рамок.
///
/// Границы такой таблицы видимы, но заливок у неё нет: по одним заливкам её
/// не найти, строки её ячеек склеиваются в абзацы по колонке страницы, и каждая
/// строка ячейки становится своей рамкой. Ячейки берутся из сетки по
/// линейкам тем же приёмом, что и в текстовом слое.
pub fn ruled_regions(rulings: &[Rect], words: &[Rect]) -> Vec<Region> {
    grid_regions(&ruled_grids(rulings, words))
}

/// Ячейки таблиц, нарисованных линиями: сетка по линейкам страницы.
///
/// Сетку считают и слой страницы, и редактор рамок: обеим нужны одни и те же
/// ячейки, иначе слой разложит слова по одним границам, а рамки встанут по
/// другим.
pub fn ruled_grids(rulings: &[Rect], words: &[Rect]) -> Vec<TableRegion> {
    // Длина границы — по высоте строки страницы: у мелкого шрифта и границы
    // короче, и порог в пунктах их отсекал.
    let min_length = rule_length_of(words);
    let (verticals, horizontals) = ruling_lines(rulings, min_length);
    detect_ruled_grid_cells(&verticals, &horizontals, words)
}

/// Регионы таблиц по их ячейкам: тот же вид, что и у заливок.
pub fn grid_regions(grids: &[TableRegion]) -> Vec<Region> {
    let mut out: Vec<Region> = Vec::new();
    for table in grids {
        out.push(Region {
            kind: RegionKind::Table,
            rect: table.bbox,
            cells: table
                .cells
                .iter()
                .map(|cell| Cell {
                    rect: cell.rect,
                    slot: cell.rect,
                    fill: Rgb::default(),
                    skip_translate: false,
                })
                .collect(),
        });
    }
    out
}

/// Настоящие ячейки таблицы: прямоугольники заливки, собранные в сетку.
///
/// Обычная таблица в клинических рекомендациях нарисована цветными
/// прямоугольниками, а между ними идёт узкий белый шов. По одному касанию
/// такие прямоугольники в одну группу не попадают: шов шире полутора пунктов,
/// и таблица рассыпалась бы на отдельные ячейки без номеров строк и
/// столбцов. Здесь шов склеивается, и получается сетка — с настоящими
/// границами ячеек.
///
/// Границы важны и для порядка чтения: слова одной ячейки не должны
/// разбегаться по разным колонкам страницы (тогда строка читается зигзагом),
/// и совпадение X у знаков «>» внутри ячейки не должно рвать её на
/// виртуальные столбцы.
pub fn detect_filled_grid_cells(fills: &[FillRect], page_bbox: Rect) -> Vec<TableRegion> {
    let rects = cell_rects(fills, page_bbox);
    let mut tables: Vec<TableRegion> = Vec::new();
    for group in components_gap(&rects, MERGE_GAP) {
        let cells: Vec<Rect> = group.iter().map(|&index| rects[index]).collect();
        let Some(table) = grid_of_fills(&cells) else {
            continue;
        };
        tables.push(table);
    }
    // Порядок чтения: сверху вниз, слева направо.
    tables.sort_by(|a, b| {
        b.bbox
            .y1
            .partial_cmp(&a.bbox.y1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    tables
}

/// Прямоугольники, годные на роль ячейки.
///
/// Из заливок уходят подложка во весь лист, тонкие линейки и повторы одной
/// и той же ячейки: нарисованная дважды ячейка не должна стать двумя.
fn cell_rects(fills: &[FillRect], page: Rect) -> Vec<Rect> {
    let page_area = (page.width() * page.height()).max(1.0);
    let mut out: Vec<Rect> = Vec::new();
    for fill in fills {
        let rect = fill.rect;
        let (width, height) = (rect.width(), rect.height());
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        if width * height > BACKDROP_SHARE * page_area {
            continue;
        }
        if height < MIN_CELL_HEIGHT || width < MIN_CELL_WIDTH {
            continue;
        }
        if out.iter().any(|other| near_rect(*other, rect)) {
            continue;
        }
        out.push(rect);
    }
    out
}

/// Один и тот же прямоугольник — с допуском в пункт.
fn near_rect(a: Rect, b: Rect) -> bool {
    (a.x0 - b.x0).abs() <= CELL_EDGE
        && (a.y0 - b.y0).abs() <= CELL_EDGE
        && (a.x1 - b.x1).abs() <= CELL_EDGE
        && (a.y1 - b.y1).abs() <= CELL_EDGE
}

/// Сетка ячеек по прямоугольникам заливки.
fn grid_of_fills(rects: &[Rect]) -> Option<TableRegion> {
    if rects.is_empty() {
        return None;
    }
    let x_cuts = cuts_between(rects, true);
    let y_cuts = cuts_between(rects, false);
    let mut cells: Vec<TableCellBox> = Vec::with_capacity(rects.len());
    for rect in rects {
        // Полоса ячейки: сколько швов стоит левее неё.
        let col = x_cuts.iter().filter(|cut| **cut < rect.x0).count();
        let col_end = x_cuts.iter().filter(|cut| **cut < rect.x1).count();
        let band = y_cuts.iter().filter(|cut| **cut < rect.y0).count();
        let band_end = y_cuts.iter().filter(|cut| **cut < rect.y1).count();
        // Рамка — до середины белого шва с соседями: между ячейками не
        // остаётся «ничейной» полосы, и курсор в пустом поле ячейки не
        // проваливается в строку под ней.
        let left = x_cuts
            .iter()
            .rev()
            .find(|cut| **cut < rect.x0)
            .copied()
            .unwrap_or(rect.x0);
        let right = x_cuts
            .iter()
            .find(|cut| **cut > rect.x1)
            .copied()
            .unwrap_or(rect.x1);
        let bottom = y_cuts
            .iter()
            .rev()
            .find(|cut| **cut < rect.y0)
            .copied()
            .unwrap_or(rect.y0);
        let top = y_cuts
            .iter()
            .find(|cut| **cut > rect.y1)
            .copied()
            .unwrap_or(rect.y1);
        cells.push(TableCellBox {
            // Полосы идут снизу вверх, а строки нумеруются сверху вниз.
            row: y_cuts.len() - band,
            col,
            row_span: band_end - band + 1,
            col_span: col_end - col + 1,
            rect: Rect::new(left, bottom, right, top),
        });
    }
    cells.sort_by(|a, b| a.row.cmp(&b.row).then(a.col.cmp(&b.col)));
    let bbox = cells
        .iter()
        .map(|cell| cell.rect)
        .reduce(union)
        .expect("ячейки есть");
    Some(TableRegion { bbox, cells })
}

/// Швы между ячейками: места, где соседние ячейки разделены белой полосой.
///
/// Шов ищется между двумя прямоугольниками, стоящими рядом по своей оси и
/// перекрывающимися по другой: так находятся границы столбцов и строк.
/// Смежные швы склеиваются: у ячеек одного столбца шов может стоять на
/// полпункта левее или правее.
fn cuts_between(rects: &[Rect], by_x: bool) -> Vec<f32> {
    let mut out: Vec<f32> = Vec::new();
    for index in 0..rects.len() {
        for other in (index + 1)..rects.len() {
            let Some((gap, at, across, across_min)) = seam(rects[index], rects[other], by_x)
            else {
                continue;
            };
            // Не соседи: по другой оси они стоят в разных строках.
            if across <= 0.5 * across_min {
                continue;
            }
            if gap > MERGE_GAP {
                continue;
            }
            out.push(at);
        }
    }
    merge_cuts(out)
}

/// Зазор между двумя прямоугольниками по своей оси.
///
/// Возвращает зазор, его середину, перекрытие по другой оси и меньшую из
/// высот (или ширин) прямоугольников.
fn seam(a: Rect, b: Rect, by_x: bool) -> Option<(f32, f32, f32, f32)> {
    if by_x {
        let across = overlap(a.y0, a.y1, b.y0, b.y1);
        let across_min = (a.y1 - a.y0).min(b.y1 - b.y0);
        if a.x1 <= b.x0 {
            Some((b.x0 - a.x1, (a.x1 + b.x0) / 2.0, across, across_min))
        } else if b.x1 <= a.x0 {
            Some((a.x0 - b.x1, (b.x1 + a.x0) / 2.0, across, across_min))
        } else {
            None
        }
    } else {
        let across = overlap(a.x0, a.x1, b.x0, b.x1);
        let across_min = (a.x1 - a.x0).min(b.x1 - b.x0);
        if a.y1 <= b.y0 {
            Some((b.y0 - a.y1, (a.y1 + b.y0) / 2.0, across, across_min))
        } else if b.y1 <= a.y0 {
            Some((a.y0 - b.y1, (b.y1 + a.y0) / 2.0, across, across_min))
        } else {
            None
        }
    }
}

/// Длина перекрытия двух отрезков.
fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

/// Склейка близких швов: на месте группы остаётся её середина.
fn merge_cuts(mut values: Vec<f32>) -> Vec<f32> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<f32> = Vec::new();
    let mut group: Vec<f32> = Vec::new();
    for value in values {
        match group.first() {
            Some(first) if value - *first <= MERGE_GAP => group.push(value),
            _ => {
                if !group.is_empty() {
                    out.push(group.iter().sum::<f32>() / group.len() as f32);
                }
                group = vec![value];
            }
        }
    }
    if !group.is_empty() {
        out.push(group.iter().sum::<f32>() / group.len() as f32);
    }
    out
}

// ---------------------------------------------------------------------------
// Таблицы по сетке
// ---------------------------------------------------------------------------

/// Ячейка строки: слова от одного широкого промежутка до следующего.
#[derive(Debug, Clone)]
struct Segment {
    /// Левый край — по нему ячейка встаёт в свой столбец.
    x0: f32,
    /// Правый край.
    x1: f32,
    /// Слов в ячейке.
    words: usize,
    /// Первое слово сегмента в строке.
    first: usize,
    /// Слово за последним: полуинтервал слов сегмента.
    ///
    /// Границы слов нужны, чтобы разрезать слипшиеся ячейки: разрез идёт по
    /// промежутку между словами, и без рамок слов такой промежуток не найти.
    last: usize,
}

/// Промежуток, отделяющий одну ячейку от другой, — в кеглях.
const GRID_GAP_EM: f32 = 1.5;

/// Допуск, с которым центры и правые края ячеек считаются совпавшими, — в
/// долях кегля.
///
/// Ячейка, набитая по центру столбца, или прижатая к правому краю, имеет
/// левый край, который гуляет от строки к строке: по одному левому краю
/// столбцы не собираются, и таблица распадается на куски. По центру и по
/// правому краю столбец узнаётся.
const GRID_EM_TOLERANCE: f32 = 0.35;

/// Сколько слов в ячейке, после чего она считается текстом, а не ячейкой.
const MAX_CELL_WORDS: usize = 4;

/// Сколько строк должны подтвердить столбец таблицы.
const MIN_GRID_ROWS: usize = 2;

/// Какую долю строк столбцы должны иметь общих, чтобы быть соседями.
///
/// На странице могут стоять две таблицы рядом: список сокращений в левой
/// колонке и такой же в правой. Они пересекаются по паре строк, и по этим
/// строкам столбцы склеивались в одну таблицу — а колонки страницы пропадали:
/// весь текст страницы становился ячейкой.
const GRID_ROW_SHARE: f32 = 0.5;

/// Какую долю шага столбцов занимает ячейка колонки текста.
///
/// У колонки текста строка выключена по ширине и доходит до правого края
/// колонки: ячейка занимает почти весь шаг между столбцами. У ячейки
/// таблицы текст короткий, и шаг остаётся пустым. Это и отличает таблицу от
/// двух колонок страницы — расстояние между столбцами у них одинаковое.
const TEXT_COLUMN_FILL: f32 = 0.7;

/// Допуск базовых линий в строке таблицы, пункты.
///
/// У строки таблицы знаки стоят на одной базовой линии. У строк двух разных
/// колонок текста, случайно совпавших по высоте, базовые линии свои: такая
/// строка таблицей не является, а без этой проверки межколонник страницы
/// принимался за коридор между ячейками, и страница читалась как таблица.
const BASELINE_TOLERANCE: f32 = 1.2;

/// Стоят ли слова строки на одной базовой линии.
///
/// Знаки строки таблицы стоят на одной базовой линии; исключение — надстрочные
/// знаки и слова другим шрифтом, их единицы. Строка, где четверть знаков
/// стоит на своей базовой линии, — это две строки рядом, а не строка таблицы.
fn one_baseline(row: &BorderlessRow) -> bool {
    if row.words.len() < 2 {
        return true;
    }
    let mut bottoms: Vec<f32> = row.words.iter().map(|word| word.rect.y0).collect();
    bottoms.sort_by(f32::total_cmp);
    let middle = bottoms[bottoms.len() / 2];
    let near = bottoms
        .iter()
        .filter(|bottom| (**bottom - middle).abs() <= BASELINE_TOLERANCE)
        .count();
    near * 4 >= bottoms.len() * 3
}

/// Кегль строки: наибольший из кеглей её слов.
///
/// Ноль означает, что у текста нет кегля: так ведут себя буквы, повёрнутые
/// или сбитые матрицей. Такие строки разбирать на ячейки нельзя — каждая
/// буква сошла бы за отдельную ячейку, а столбцы букв — за таблицу.
fn row_size(row: &BorderlessRow) -> f32 {
    row.words.iter().map(|word| word.size).fold(0.0f32, f32::max)
}

impl Segment {
    /// Центр ячейки — по нему столбец узнаётся, когда ячейка набита по центру
    /// или прижата к правому краю столбца.
    fn center(&self) -> f32 {
        (self.x0 + self.x1) / 2.0
    }
}

/// Делит строку на ячейки: широкий промежуток — граница между ячейками.
fn segments_of(row: &BorderlessRow) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut start = 0usize;
    let size = row_size(row);
    if size <= 0.0 {
        // Кегля нет: строка — один блок, ячейками её не разобрать.
        let Some(first) = row.words.first() else {
            return out;
        };
        let Some(last) = row.words.last() else {
            return out;
        };
        out.push(Segment {
            x0: first.rect.x0,
            x1: last.rect.x1,
            words: row.words.len(),
            first: 0,
            last: row.words.len(),
        });
        return out;
    }
    for index in 1..row.words.len() {
        let gap = row.words[index].rect.x0 - row.words[index - 1].rect.x1;
        if gap < GRID_GAP_EM * size {
            continue;
        }
        out.push(Segment {
            x0: row.words[start].rect.x0,
            x1: row.words[index - 1].rect.x1,
            words: index - start,
            first: start,
            last: index,
        });
        start = index;
    }
    if start < row.words.len() {
        out.push(Segment {
            x0: row.words[start].rect.x0,
            x1: row.words[row.words.len() - 1].rect.x1,
            words: row.words.len() - start,
            first: start,
            last: row.words.len(),
        });
    }
    out
}

/// Таблицы по сетке: ячейки выровнены по столбцам.
///
/// Список сокращений, таблица без заливок и таблица с узкими правыми
/// столбцами находятся по одному признаку: границы ячеек повторяются из
/// строки в строку. Детектор смотрит в любую часть строки, а не только в её
/// начало: строка может быть слита с текстом соседней колонки — тогда
/// таблица всё равно находится, а слитый текст в неё не попадает.
///
/// Столбец считается ячейкой, если в нём короткий текст (не больше
/// MAX_CELL_WORDS слов) и он повторяется в MIN_GRID_ROWS строках. Таблица —
/// это два и более таких столбца, встречающихся рядом; хотя бы один из них
/// должен быть узким, иначе это просто две колонки текста.
pub fn grid_tables(rows: &[BorderlessRow]) -> Vec<Region> {
    // Ячейки каждой строки.
    let segments: Vec<Vec<Segment>> = rows.iter().map(segments_of).collect();

    // Короткие ячейки — кандидаты в столбцы. Ячейка приходит в столбец по
    // любому из трёх краёв: по левому, по центру или по правому.
    let mut columns: Vec<Column> = Vec::new();
    for (index, row) in segments.iter().enumerate() {
        let size = row_size(&rows[index]);
        if size <= 0.0 {
            // Кегля нет: буквы разъезжаются по странице, и каждая из них
            // сошла бы за ячейку. Такая строка столбцом не становится.
            continue;
        }
        // Строка таблицы стоит на одной базовой линии: две строки разных
        // колонок, случайно совпавшие по высоте, ячейками не становятся.
        if !one_baseline(&rows[index]) {
            continue;
        }
        for (position, segment) in row.iter().enumerate() {
            if segment.words > MAX_CELL_WORDS {
                continue;
            }
            match column_of(&columns, segment, size) {
                Some(column) => columns[column].cells.push((index, position)),
                None => columns.push(Column {
                    left: segment.x0,
                    center: segment.center(),
                    right: segment.x1,
                    cells: vec![(index, position)],
                }),
            }
        }
    }
    columns.retain(|column| column.cells.len() >= MIN_GRID_ROWS);
    // Столбцы по X: так цепочку соседей найти проще.
    columns.sort_by(|a, b| a.left.total_cmp(&b.left));

    // Правый край текста страницы: им меряется последний столбец.
    let right = rows
        .iter()
        .flat_map(|row| row.words.iter().map(|word| word.rect.x1))
        .fold(f32::MIN, f32::max);

    // Таблица — цепочка столбцов: соседние по X и встречающиеся в одних и
    // тех же строках. Цепочкой, а не парой: у таблицы столбцов бывает и три,
    // и шесть, и зазор между соседними столбцами таблицы межколонником быть
    // не должен — иначе узкие столбцы таблицы читаются как текстовые
    // колонки, а в выделение строки попадают заголовки столбцов.
    let mut tables: Vec<Region> = Vec::new();
    let mut used: Vec<bool> = vec![false; columns.len()];
    for first in 0..columns.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut group = vec![first];
        let mut last = first;
        while let Some(next) = next_of(&columns, &segments, last, &used, right) {
            used[next] = true;
            group.push(next);
            last = next;
        }
        if group.len() < 2 {
            continue;
        }

        // Ячейки таблицы: строки, где встречаются столбцы цепочки.
        //
        // Ячейка занимает полосу столбца, а не только свой текст: рамка
        // ячейки — это место, куда вписывается перевод. Рамка шириной в текст
        // перевод не вместит, и он вылез бы в соседнюю ячейку.
        let slots = slots_of(&columns, &segments, &group);
        let mut built: Vec<(usize, Cell)> = Vec::new();
        for (index, row) in segments.iter().enumerate() {
            // Ячейка принадлежит столбцу, в чьей полосе она стоит: так в
            // таблицу попадают и строки, чьи ячейки не совпали со столбцами
            // по допуску — число иной длины, год, разбитый пробелом.
            let mut found: Vec<(usize, f32, f32)> = Vec::new();
            for (slot, &column) in group.iter().enumerate() {
                let Some((_, position)) = columns[column]
                    .cells
                    .iter()
                    .find(|(row_index, _)| *row_index == index)
                else {
                    continue;
                };
                let Some(segment) = row.get(*position) else {
                    continue;
                };
                if segment.words > MAX_CELL_WORDS {
                    continue;
                }
                found.push((slot, segment.x0, segment.x1));
            }
            if found.len() < 2 {
                continue;
            }
            let Some(bounds) = row_rect(&rows[index]) else {
                continue;
            };
            for (slot, x0, x1) in found {
                built.push((
                    index,
                    Cell {
                        // Рамка ячейки — по её тексту: по ней слова относятся к
                        // ячейке, и в таблицу не попадёт соседний текст.
                        rect: Rect::new(x0, bounds.y0, x1, bounds.y1),
                        // Полоса столбца — место, куда вписывается перевод.
                        slot: Rect::new(slots[slot].0, bounds.y0, slots[slot].1, bounds.y1),
                        fill: Rgb::default(),
                        skip_translate: false,
                    },
                ));
            }
        }
        // Строки таблицы по вертикали: половина промежутка до соседней строки
        // с каждой стороны — перевод должен поместиться в строку, а не выпирать
        // за неё.
        let mut rows_of_table: Vec<usize> = built.iter().map(|(row, _)| *row).collect();
        rows_of_table.dedup();
        for (position, row_index) in rows_of_table.iter().enumerate() {
            let Some(bounds) = row_rect(&rows[*row_index]) else {
                continue;
            };
            let top = match position.checked_sub(1) {
                None => bounds.y0,
                Some(previous) => match row_rect(&rows[rows_of_table[previous]]) {
                    Some(previous) => (previous.y1 + bounds.y0) / 2.0,
                    None => bounds.y0,
                },
            };
            let bottom = match rows_of_table.get(position + 1) {
                None => bounds.y1,
                Some(next) => match row_rect(&rows[*next]) {
                    Some(next) => (bounds.y1 + next.y0) / 2.0,
                    None => bounds.y1,
                },
            };
            for (row, cell) in built.iter_mut() {
                if *row == *row_index {
                    cell.slot = Rect::new(cell.slot.x0, top, cell.slot.x1, bottom);
                }
            }
        }
        let mut cells: Vec<Cell> = Vec::with_capacity(built.len());
        let mut rect: Option<Rect> = None;
        for (_, cell) in built {
            let rect_cell = cell.rect;
            cells.push(cell);
            rect = Some(match rect {
                None => rect_cell,
                Some(outer) => union(outer, rect_cell),
            });
        }
        if cells.len() < MIN_GRID_ROWS * 2 {
            continue;
        }
        let Some(rect) = rect else {
            continue;
        };
        tables.push(Region {
            kind: RegionKind::Table,
            rect,
            cells,
        });
    }
    tables
}

/// Полосы столбцов таблицы: где начинается и кончается ячейка столбца.
///
/// Столбец занимает промежуток между соседями: левая граница полосы — середина
/// промежутка между прошлым столбцом и этим, правая — середина промежутка до
/// следующего. У первого и последнего столбцов внешней границы нет, и полоса
/// берётся от края текста с отступом: иначе рамка ячейки совпала бы с текстом,
/// и выравнивание по краю не определилось бы.
fn slots_of(columns: &[Column], segments: &[Vec<Segment>], group: &[usize]) -> Vec<(f32, f32)> {
    let mut ranges: Vec<(f32, f32)> = Vec::with_capacity(group.len());
    for &index in group {
        let mut min_x = f32::MAX;
        let mut max_x = f32::MIN;
        for (row, position) in &columns[index].cells {
            if let Some(segment) = segments[*row].get(*position) {
                min_x = min_x.min(segment.x0);
                max_x = max_x.max(segment.x1);
            }
        }
        ranges.push((min_x, max_x));
    }
    let mut slots = Vec::with_capacity(ranges.len());
    for index in 0..ranges.len() {
        let (min_x, max_x) = ranges[index];
        let left = match index.checked_sub(1) {
            None => min_x - CELL_PAD,
            Some(previous) => {
                let (_, previous_max) = ranges[previous];
                (previous_max + min_x) / 2.0
            }
        };
        let right = match ranges.get(index + 1) {
            None => max_x + CELL_PAD,
            Some(&(next_min, _)) => (max_x + next_min) / 2.0,
        };
        slots.push((left, right));
    }
    slots
}

/// Столбец таблицы: края его ячеек.
///
/// Ячейка приходит в столбец по любому из трёх краёв: по левому (он точен),
/// по центру (ячейка набита по центру столбца) или по правому (ячейка
/// прижата к правому краю столбца).
#[derive(Debug, Clone)]
struct Column {
    /// Левый край ячеек столбца.
    left: f32,
    /// Центр ячеек столбца.
    center: f32,
    /// Правый край ячеек столбца.
    right: f32,
    /// Строки и номера ячеек в них.
    cells: Vec<(usize, usize)>,
}

/// Столбец, к которому относится ячейка, — или `None`, если столбца нет.
///
/// Сначала ищется столбец по левому краю: он точен. Потом — по центру и по
/// правому краю: у ячейки, набитой по центру столбца, левый край гуляет от
/// строки к строке, и по одному левому краю такие столбцы не собираются.
fn column_of(columns: &[Column], segment: &Segment, size: f32) -> Option<usize> {
    if let Some(index) = columns
        .iter()
        .position(|column| (column.left - segment.x0).abs() <= ALIGN_TOLERANCE)
    {
        return Some(index);
    }
    let tolerance = GRID_EM_TOLERANCE * size;
    columns
        .iter()
        .enumerate()
        .filter(|(_, column)| {
            (column.center - segment.center()).abs() <= tolerance
                || (column.right - segment.x1).abs() <= tolerance
        })
        .min_by(|(_, a), (_, b)| {
            let da = (a.center - segment.center())
                .abs()
                .min((a.right - segment.x1).abs());
            let db = (b.center - segment.center())
                .abs()
                .min((b.right - segment.x1).abs());
            da.total_cmp(&db)
        })
        .map(|(index, _)| index)
}

/// Следующий столбец цепочки: справа от `last`, в тех же строках и не
/// похожий на колонку текста.
///
/// Два столбца — соседи таблицы, если они встречаются в одних и тех же
/// строках и хотя бы один из них — ячейка, а не колонка текста. Иначе это
/// две колонки страницы: их зазор — межколонник, и читать их надо по
/// колонкам, а не по строкам.
fn next_of(
    columns: &[Column],
    segments: &[Vec<Segment>],
    last: usize,
    used: &[bool],
    right: f32,
) -> Option<usize> {
    let rows_last: Vec<usize> = columns[last].cells.iter().map(|(row, _)| *row).collect();
    for (index, column) in columns.iter().enumerate() {
        if used[index] {
            continue;
        }
        if column.left <= columns[last].left {
            continue;
        }
        let together = column
            .cells
            .iter()
            .filter(|(row, _)| rows_last.contains(row))
            .count();
        if together < MIN_GRID_ROWS {
            continue;
        }
        // Общих строк должно быть не меньше половины: соседние столбцы таблицы
        // стоят в одних и тех же строках, а две разные таблицы пересекаются
        // по паре строк.
        let share = together as f32 / rows_last.len().min(column.cells.len()) as f32;
        if share < GRID_ROW_SHARE {
            continue;
        }
        if text_like(columns, segments, last, index, right) {
            continue;
        }
        return Some(index);
    }
    None
}

/// Похожи ли оба столбца на колонки текста.
fn text_like(
    columns: &[Column],
    segments: &[Vec<Segment>],
    first: usize,
    second: usize,
    right: f32,
) -> bool {
    column_is_text(columns, segments, first, right)
        && column_is_text(columns, segments, second, right)
}

/// Похож ли столбец на колонку текста: ячейка занимает почти весь шаг между
/// столбцами.
fn column_is_text(
    columns: &[Column],
    segments: &[Vec<Segment>],
    index: usize,
    right: f32,
) -> bool {
    let width = column_width(columns, segments, index);
    let pitch = column_pitch(columns, index, right);
    if pitch <= 0.0 {
        return false;
    }
    width / pitch >= TEXT_COLUMN_FILL
}

/// Ширина ячеек столбца — медиана по его ячейкам.
fn column_width(
    columns: &[Column],
    segments: &[Vec<Segment>],
    index: usize,
) -> f32 {
    let mut widths: Vec<f32> = columns[index]
        .cells
        .iter()
        .filter_map(|(row, position)| {
            let cell = segments.get(*row)?.get(*position)?;
            Some(cell.x1 - cell.x0)
        })
        .collect();
    if widths.is_empty() {
        return 0.0;
    }
    widths.sort_by(f32::total_cmp);
    widths[widths.len() / 2]
}

/// Шаг между столбцами: до следующего столбца, а у последнего — до края
/// текста.
fn column_pitch(columns: &[Column], index: usize, right: f32) -> f32 {
    match columns.get(index + 1) {
        Some(column) => column.left - columns[index].left,
        None => right - columns[index].left,
    }
}

// ---------------------------------------------------------------------------
// Таблицы по коридорам
// ---------------------------------------------------------------------------

/// Коридор между столбцами таблицы: полоса, в которой нет текста.
///
/// Коридор находят строки, где текст разделён промежутком: промежуток между
/// соседними ячейками пуст, и в следующей строке он же пуст — значит, между
/// столбцами стоит коридор. По коридору строка режется на ячейки, и таблица
/// читается построчно.
#[derive(Debug, Clone, Copy)]
struct Corridor {
    /// Левая граница коридора.
    x0: f32,
    /// Правая граница коридора.
    x1: f32,
}

/// Сколько строк должны голосовать за коридор.
const MIN_CORRIDOR_VOTES: usize = 2;

/// Сколько строк должно быть в таблице, найденной по коридорам.
const MIN_CORRIDOR_ROWS: usize = 3;

/// Ячейка строки: полоса коридора и рамка по тексту.
#[derive(Debug, Clone, Copy)]
struct CorridorCell {
    /// Номер полосы коридора: полосы идут слева направо.
    band: usize,
    /// Левый край текста.
    x0: f32,
    /// Правый край текста.
    x1: f32,
}

/// Таблицы, найденные по коридорам между столбцами.
///
/// Отличие от детектора по сетке (`grid_tables`): ячейка здесь может быть
/// сколь угодно длинной. Длинный текст — не признак прозы: в журнальной
/// таблице столбец «авторы» состоит из длинных ячеек, и по правилу «ячейка —
/// короткий текст» такой столбец в таблицу не попадал. Тогда таблица читалась
/// по столбцам, и выделение по строке захватывало чужой столбец.
///
/// Коридоры нужны и там, где ячейки слиплись: в строке «Vinyals & Kaiser…
/// WSJ only, discriminative» промежуток между ячейками меньше полутора
/// кеглей, и без коридора ячейки не разойтись.
pub fn corridor_tables(rows: &[BorderlessRow]) -> Vec<Region> {
    // Ячейки каждой строки.
    let segments: Vec<Vec<Segment>> = rows.iter().map(segments_of).collect();
    let mut tables: Vec<Region> = Vec::new();
    for band in bands_of(rows, &segments) {
        let Some(corridors) = corridors_of(rows, &segments, &band) else {
            continue;
        };
        tables.extend(corridor_tables_of(rows, &segments, &band, &corridors));
    }
    tables
}

/// Полосы строк: подряд идущие строки, где текст разделён промежутком.
///
/// Строка с одним куском текста в полосу не входит: в ней нет промежутка, а
/// значит, нет и голоса за коридор.
fn bands_of(rows: &[BorderlessRow], segments: &[Vec<Segment>]) -> Vec<Vec<usize>> {
    let mut bands: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut extent: Option<(f32, f32)> = None;
    let mut previous: Option<f32> = None;
    for (index, row) in segments.iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        let Some(bounds) = row_rect(&rows[index]) else {
            continue;
        };
        let size = row_size(&rows[index]);
        // Большой вертикальный промежуток — другой блок; уход в сторону —
        // тоже: строка другого столбца или другой таблицы.
        let gap = previous.map(|bottom| bottom - bounds.y1).unwrap_or(0.0);
        let far = size > 0.0 && gap > size * BAND_GAP_EM;
        let sideways = extent
            .map(|(x0, x1)| bounds.x1 < x0 - size || bounds.x0 > x1 + size)
            .unwrap_or(false);
        if !current.is_empty() && (far || sideways) {
            bands.push(std::mem::take(&mut current));
            extent = None;
        }
        current.push(index);
        previous = Some(bounds.y0);
        extent = Some(match extent {
            None => (bounds.x0, bounds.x1),
            Some((x0, x1)) => (x0.min(bounds.x0), x1.max(bounds.x1)),
        });
    }
    if current.len() >= MIN_CORRIDOR_ROWS {
        bands.push(current);
    }
    bands
}

/// Коридоры полосы: промежутки между ячейками, повторяющиеся из строки в строку.
///
/// Промежуток голосует за коридор, если он встретился в нескольких строках
/// полосы. Коридор — пересечение промежутков: полоса, пустая во всех строках,
/// которые за неё голосовали. Пересечение ищется по общей пустой части, а не
/// по середине: у строки с широким промежутком середина гуляет, а пустая
/// полоса остаётся на месте.
fn corridors_of(
    rows: &[BorderlessRow],
    segments: &[Vec<Segment>],
    band: &[usize],
) -> Option<Vec<Corridor>> {
    // Кегль полосы: без него буквы разъезжаются по странице, и промежутки
    // между ними ничего не значат.
    let size = band
        .iter()
        .map(|&index| row_size(&rows[index]))
        .fold(0.0f32, f32::max);
    if size <= 0.0 {
        return None;
    }
    // Голоса: промежуток между соседними ячейками строки.
    let mut votes: Vec<(f32, f32)> = Vec::new();
    for &index in band {
        for pair in segments[index].windows(2) {
            votes.push((pair[0].x1, pair[1].x0));
        }
    }
    if votes.is_empty() {
        return None;
    }
    votes.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Кластеры голосов: промежутки с общей пустой полосой — один коридор.
    let mut clusters: Vec<Vec<(f32, f32)>> = Vec::new();
    for vote in votes {
        let mut target: Option<usize> = None;
        let mut best = 0.0f32;
        for (index, cluster) in clusters.iter().enumerate() {
            let (x0, x1) = common_of(cluster);
            let overlap = (x1.min(vote.1) - x0.max(vote.0)).max(0.0);
            if overlap > 0.0 && overlap > best {
                best = overlap;
                target = Some(index);
            }
        }
        match target {
            Some(index) => clusters[index].push(vote),
            None => clusters.push(vec![vote]),
        }
    }
    let mut out: Vec<Corridor> = Vec::new();
    for cluster in clusters {
        if cluster.len() < MIN_CORRIDOR_VOTES {
            continue;
        }
        let (x0, x1) = common_of(&cluster);
        if x1 <= x0 {
            // Пересечение пусто: промежутки не совпали ни в одной строке.
            continue;
        }
        out.push(Corridor { x0, x1 });
    }
    if out.is_empty() {
        return None;
    }
    out.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    Some(out)
}

/// Общая пустая полоса промежутков: пересечение их границ.
fn common_of(votes: &[(f32, f32)]) -> (f32, f32) {
    let mut x0 = f32::MIN;
    let mut x1 = f32::MAX;
    for vote in votes.iter() {
        x0 = x0.max(vote.0);
        x1 = x1.min(vote.1);
    }
    (x0, x1)
}

/// Ячейки строки: сегменты, разрезанные по коридорам.
///
/// Разрез идёт только там, где коридор попадает в промежуток между словами:
/// резать ячейку по букве нельзя, и ячейка распалась бы на части.
fn cells_of(row: &BorderlessRow, segments: &[Segment], corridors: &[Corridor]) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    for segment in segments {
        // Части сегмента: полуинтервалы слов.
        let mut parts: Vec<(usize, usize)> = vec![(segment.first, segment.last)];
        for corridor in corridors {
            let mut next: Vec<(usize, usize)> = Vec::new();
            for (first, last) in parts {
                match cut_of(row, first, last, *corridor) {
                    Some(middle) => {
                        next.push((first, middle));
                        next.push((middle, last));
                    }
                    None => next.push((first, last)),
                }
            }
            parts = next;
        }
        for (first, last) in parts {
            if last <= first || last > row.words.len() {
                continue;
            }
            out.push((row.words[first].rect.x0, row.words[last - 1].rect.x1));
        }
    }
    out
}

/// Номер слова, после которого сегмент режется, — если коридор попадает в
/// промежуток между словами сегмента.
fn cut_of(row: &BorderlessRow, first: usize, last: usize, corridor: Corridor) -> Option<usize> {
    // Коридор не должен накрывать слово: тогда разрез прошёл бы по буквам.
    for word in &row.words[first..last] {
        if word.rect.x1 > corridor.x0 + 0.1 && word.rect.x0 < corridor.x1 - 0.1 {
            return None;
        }
    }
    let middle = (corridor.x0 + corridor.x1) / 2.0;
    for index in first..last.saturating_sub(1) {
        let left = row.words[index].rect.x1;
        let right = row.words[index + 1].rect.x0;
        if left <= middle && middle <= right {
            return Some(index + 1);
        }
    }
    None
}

/// Таблицы полосы: ячейки строк, разрезанные по коридорам.
fn corridor_tables_of(
    rows: &[BorderlessRow],
    segments: &[Vec<Segment>],
    band: &[usize],
    corridors: &[Corridor],
) -> Vec<Region> {
    // Ячейки строк полосы.
    let mut per_row: Vec<(usize, Vec<CorridorCell>)> = Vec::new();
    for &index in band {
        // Строка таблицы стоит на одной базовой линии: две строки разных
        // колонок, случайно совпавшие по высоте, таблицей не являются.
        if !one_baseline(&rows[index]) {
            continue;
        }
        // Коридор, накрывший слово, — не промежуток между ячейками.
        //
        // Промежуток между ячейками пуст: в него не заходит ни одна буква.
        // Если коридор накрыл слово, то строка не строка таблицы: это две
        // строки разных колонок, вставшиеся на одну базовую линию. Такая
        // строка в таблицу не идёт — иначе таблицей становился бы весь текст
        // страницы, а межколонник между колонками — границей ячеек.
        if corridor_over_word(&rows[index], corridors) {
            continue;
        }
        let cells = cells_of(&rows[index], &segments[index], corridors);
        if cells.len() < 2 {
            // Строка без ячеек — не строка таблицы.
            continue;
        }
        let mut row_cells: Vec<CorridorCell> = Vec::with_capacity(cells.len());
        for (x0, x1) in cells {
            let middle = (x0 + x1) / 2.0;
            let band = corridors.iter().filter(|c| c.x1 <= middle).count();
            row_cells.push(CorridorCell { band, x0, x1 });
        }
        per_row.push((index, row_cells));
    }
    if per_row.len() < MIN_CORRIDOR_ROWS {
        return Vec::new();
    }
    // Строки делятся на таблицы: у строк одной таблицы ячейки стоят рядом по
    // X. Две таблицы рядом по вертикали иначе слились бы в одну, и ячейки
    // читались бы зигзагом.
    let mut tables: Vec<Region> = Vec::new();
    for group in groups_of(&per_row) {
        for block in blocks_of(rows, &group) {
            if let Some(table) = corridor_table(rows, &block, corridors) {
                tables.push(table);
            }
        }
    }
    tables
}

/// Коридор, накрывающий слово строки, — не промежуток между ячейками.
fn corridor_over_word(row: &BorderlessRow, corridors: &[Corridor]) -> bool {
    corridors.iter().any(|corridor| {
        row.words.iter().any(|word| {
            word.rect.x1 > corridor.x0 + 0.1 && word.rect.x0 < corridor.x1 - 0.1
        })
    })
}

/// Строки группы делятся на блоки: строки одной таблицы идут подряд.
///
/// Между строками таблицы промежуток мал — строка стоит вплотную к соседней.
/// Большой промежуток означает другой блок страницы: в одну таблицу такие
/// строки не собираются. Без этого правила таблицей становилась бы вся
/// страница с двумя колонками текста: строки колонок попадали в неё из
/// разных мест, и порядок чтения на странице рассыпался.
fn blocks_of(
    rows: &[BorderlessRow],
    group: &[(usize, Vec<CorridorCell>)],
) -> Vec<Vec<(usize, Vec<CorridorCell>)>> {
    let mut blocks: Vec<Vec<(usize, Vec<CorridorCell>)>> = Vec::new();
    let mut current: Vec<(usize, Vec<CorridorCell>)> = Vec::new();
    let mut previous: Option<Rect> = None;
    for (index, cells) in group.iter() {
        let Some(bounds) = row_rect(&rows[*index]) else {
            continue;
        };
        let size = row_size(&rows[*index]);
        let gap = previous.map(|prev| prev.y0 - bounds.y1).unwrap_or(0.0);
        let far = size > 0.0 && gap > size * BAND_GAP_EM;
        if !current.is_empty() && far {
            blocks.push(std::mem::take(&mut current));
        }
        current.push((*index, cells.clone()));
        previous = Some(bounds);
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

/// Группы строк: строки одной таблицы стоят рядом по X.
///
/// Сравнивается последняя строка группы: таблица идёт сверху вниз, и строка
/// другой таблицы рядом по X не должна к ней присоединиться.
fn groups_of(per_row: &[(usize, Vec<CorridorCell>)]) -> Vec<Vec<(usize, Vec<CorridorCell>)>> {
    let mut groups: Vec<Vec<(usize, Vec<CorridorCell>)>> = Vec::new();
    for (index, cells) in per_row.iter() {
        let mut target: Option<usize> = None;
        for (position, group) in groups.iter().enumerate() {
            let last = &group[group.len() - 1].1;
            let near = cells
                .iter()
                .any(|cell| last.iter().any(|other| cell.x0 < other.x1 && other.x0 < cell.x1));
            if near {
                target = Some(position);
                break;
            }
        }
        match target {
            Some(position) => groups[position].push((*index, cells.clone())),
            None => groups.push(vec![(*index, cells.clone())]),
        }
    }
    groups
}

/// Таблица группы строк: ячейки по полосам коридоров.
fn corridor_table(
    rows: &[BorderlessRow],
    group: &[(usize, Vec<CorridorCell>)],
    corridors: &[Corridor],
) -> Option<Region> {
    if group.len() < MIN_CORRIDOR_ROWS {
        return None;
    }
    // Полосы, занятые ячейками группы: по ним считаются полосы столбцов.
    let mut stripes: Vec<usize> = group
        .iter()
        .flat_map(|(_, cells)| cells.iter().map(|cell| cell.band))
        .collect();
    stripes.sort_unstable();
    stripes.dedup();
    if stripes.len() < 2 {
        // Один столбец — это не таблица, а список.
        return None;
    }
    // Края текста группы: по ним ограничены крайние полосы столбцов.
    let left = group
        .iter()
        .flat_map(|(_, cells)| cells.iter().map(|cell| cell.x0))
        .fold(f32::MAX, f32::min);
    let right = group
        .iter()
        .flat_map(|(_, cells)| cells.iter().map(|cell| cell.x1))
        .fold(f32::MIN, f32::max);
    // Полосы столбцов: между коридорами, а по краям — текст группы.
    let slots: Vec<(f32, f32)> = stripes
        .iter()
        .enumerate()
        .map(|(position, stripe)| {
            let x0 = match position {
                0 => left - CELL_PAD,
                _ => corridors
                    .get(stripe - 1)
                    .map(|corridor| corridor.x1)
                    .unwrap_or(left - CELL_PAD),
            };
            let x1 = match stripes.get(position + 1) {
                Some(next) => corridors
                    .get(*next)
                    .map(|corridor| corridor.x0)
                    .unwrap_or(right + CELL_PAD),
                None => right + CELL_PAD,
            };
            (x0, x1)
        })
        .collect();
    // Ячейки таблицы: рамка по тексту, полоса столбца — по коридору.
    let mut fragments: Vec<Cell> = Vec::new();
    for (index, row_cells) in group.iter() {
        let Some(bounds) = row_rect(&rows[*index]) else {
            continue;
        };
        for cell in row_cells.iter() {
            let position = match stripes.iter().position(|stripe| *stripe == cell.band) {
                Some(position) => position,
                None => continue,
            };
            let (slot_x0, slot_x1) = slots[position];
            fragments.push(Cell {
                rect: Rect::new(cell.x0, bounds.y0, cell.x1, bounds.y1),
                slot: Rect::new(slot_x0, bounds.y0, slot_x1, bounds.y1),
                fill: Rgb::default(),
                skip_translate: false,
            });
        }
    }
    // Ячейка, занятая несколькими строками, — одна ячейка: строки ячейки
    // склеиваются, иначе слова ячейки разойдутся по странице, а между ними
    // встанут слова соседнего столбца.
    let rows_of_cells: Vec<Cell> = fragments.clone();
    let mut cells = merge_fragments(fragments);
    // Колонка текста от ячейки таблицы отличается заполнением: у колонки
    // текста строка выключена по ширине и доходит до правого края колонки,
    // ячейка таблицы короткая, и шаг между столбцами остаётся пустым. Если
    // колонками текста стали все столбцы — это не таблица, а колонки
    // страницы: читать их надо по колонкам, а не по строкам.
    //
    // Заполнение меряется по строкам, а не по склеенным ячейкам: строка
    // колонки текста выключена по ширине, даже когда ячейка собрана из
    // нескольких строк. По склеенной ячейке две колонки прозы проходили как
    // таблица: ячейка из двух строк выглядит широкой, и проверка её
    // пропускала, а читался текст по ячейкам — кусками.
    let text_columns = stripes.iter().enumerate().all(|(position, _stripe)| {
        let widths: Vec<f32> = rows_of_cells
            .iter()
            .filter(|cell| (cell.slot.x0 - slots[position].0).abs() <= 1.0)
            .map(|cell| cell.rect.x1 - cell.rect.x0)
            .collect();
        let width = median_of(&widths);
        let (slot_x0, slot_x1) = slots[position];
        let pitch = match slots.get(position + 1) {
            Some((next, _)) => next - slot_x0,
            None => slot_x1 - slot_x0,
        };
        pitch > 0.0 && width / pitch >= TEXT_COLUMN_FILL
    });
    if text_columns {
        return None;
    }
    let Some(rect) = cells.iter().map(|cell| cell.rect).reduce(union) else {
        return None;
    };
    if cells.len() < MIN_CORRIDOR_ROWS * 2 {
        return None;
    }
    // Строки таблицы по вертикали: половина промежутка до соседней строки с
    // каждой стороны — перевод должен поместиться в строку, а не выпирать
    // за неё.
    let rows = cell_rows(&cells);
    let rows_of_table: Vec<f32> = rows
        .iter()
        .map(|row| {
            row.iter()
                .map(|index| cells[*index].rect.y0)
                .fold(f32::MAX, f32::min)
        })
        .collect();
    for (position, y) in rows_of_table.iter().enumerate() {
        let top = match position.checked_sub(1) {
            None => *y,
            Some(previous) => (rows_of_table[previous] + y) / 2.0,
        };
        let bottom = match rows_of_table.get(position + 1) {
            Some(next) => (y + next) / 2.0,
            None => *y,
        };
        for index in &rows[position] {
            cells[*index].slot =
                Rect::new(cells[*index].slot.x0, top, cells[*index].slot.x1, bottom);
        }
    }
    Some(Region {
        kind: RegionKind::Table,
        rect,
        cells,
    })
}

/// Промежуток, с которого начинается другой блок страницы, — в долях кегля.
///
/// Между строками таблицы зазор есть, но он небольшой: строка таблицы идёт
/// вплотную к соседней. А вот между абзацем и таблицей или между таблицами
/// промежуток большой.
const BAND_GAP_EM: f32 = 3.0;

/// Во сколько раз промежуток между строками таблицы больше промежутка
/// между строками внутри ячейки.
///
/// Внутри ячейки строки стоят подряд, а между строками таблицы есть зазор.
/// Разница видна по самим промежуткам: если её нет (таблица с короткими
/// ячейками, строки подряд), склеивать нечего.
const GAP_JUMP: f32 = 1.25;

/// Две ячейки считаются одной строкой таблицы, если они пересекаются по
/// вертикали. Допуск — на толщину линий и округление координат.
const CELL_OVERLAP: f32 = 0.5;

/// Доля площади, которую две области занимают друг в друге.
const OVERLAP_SHARE: f32 = 0.5;

/// Склейка фрагментов ячейки.
///
/// Ячейка таблицы может занимать несколько строк: длинный текст переносится
/// по строкам, и каждая строка — отдельный фрагмент ячейки. Если такие
/// фрагменты не склеить, слова ячейки разойдутся по странице, а между ними
/// встанут слова соседнего столбца: таблица прочитается зигзагом.
///
/// Склейка идёт по вертикальным промежуткам внутри столбца: строки одной ячейки
/// стоят подряд, а между строками таблицы промежуток больше. Если промежутки
/// внутри столбца одинаковы, склеивать нечего — каждая строка своя ячейка.
pub fn merge_fragments(fragments: Vec<Cell>) -> Vec<Cell> {
    if fragments.len() < 2 {
        return fragments;
    }
    // Столбцы таблицы: по левому краю полосы.
    let mut lefts: Vec<f32> = Vec::new();
    let mut bands: Vec<Vec<Cell>> = Vec::new();
    for fragment in fragments {
        let left = fragment.slot.x0;
        match lefts.iter().position(|known| (*known - left).abs() <= 1.0) {
            Some(position) => bands[position].push(fragment),
            None => {
                lefts.push(left);
                bands.push(vec![fragment]);
            }
        }
    }
    // Промежутки между фрагментами внутри столбца.
    let mut gaps: Vec<f32> = Vec::new();
    for band in &mut bands {
        band.sort_by(|a, b| b.rect.y1.total_cmp(&a.rect.y1));
        for pair in band.windows(2) {
            gaps.push((pair[0].rect.y1 - pair[1].rect.y0).max(0.0));
        }
    }
    let Some(limit) = split_limit(&gaps) else {
        // Промежутки одинаковые: каждая строка — своя ячейка.
        let mut out: Vec<Cell> = Vec::new();
        for band in bands {
            out.extend(band);
        }
        return out;
    };
    // Склейка: фрагмент продолжает ячейку, пока промежуток до него мал.
    let mut cells: Vec<Cell> = Vec::new();
    for band in bands {
        let mut open: Option<Cell> = None;
        for fragment in band {
            match open {
                Some(mut cell) if cell.rect.y1 - fragment.rect.y0 <= limit => {
                    cell.rect = Rect::new(
                        cell.rect.x0.min(fragment.rect.x0),
                        cell.rect.y0.min(fragment.rect.y0),
                        cell.rect.x1.max(fragment.rect.x1),
                        cell.rect.y1.max(fragment.rect.y1),
                    );
                    cell.slot = Rect::new(
                        cell.slot.x0,
                        cell.slot.y0.min(fragment.slot.y0),
                        cell.slot.x1,
                        cell.slot.y1.max(fragment.slot.y1),
                    );
                    open = Some(cell);
                }
                _ => {
                    if let Some(cell) = open.take() {
                        cells.push(cell);
                    }
                    open = Some(fragment);
                }
            }
        }
        if let Some(cell) = open.take() {
            cells.push(cell);
        }
    }
    cells
}

/// Порог, по которому вертикальный промежуток считается разрывом между
/// строками таблицы, а не переносом внутри ячейки.
///
/// Промежутки делятся на два сорта: строки внутри ячейки стоят подряд, а
/// между строками таблицы промежуток больше. Если разницы нет — порога нет:
/// таблица с короткими ячейками, и каждая строка своя ячейка.
fn split_limit(gaps: &[f32]) -> Option<f32> {
    let mut values: Vec<f32> = gaps.iter().copied().filter(|gap| *gap > 0.0).collect();
    if values.len() < 2 {
        return None;
    }
    values.sort_by(f32::total_cmp);
    values.dedup_by(|a, b| (*a - *b).abs() <= 0.5);
    if values.len() < 2 {
        return None;
    }
    // Первый резкий скачок: ниже него строки внутри ячейки, выше — строки
    // таблицы.
    for pair in values.windows(2) {
        let (low, high) = (pair[0], pair[1]);
        if high / low >= GAP_JUMP {
            return Some((low * high).sqrt());
        }
    }
    None
}

/// Строки ячеек: ячейки, стоящие на одной высоте, — одна строка таблицы.
///
/// Ячейка, занятая несколькими строками, выше соседних и по середине не
/// совпадает ни с одной: строки считаются по пересечению, а не по середине.
pub fn cell_rows(cells: &[Cell]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by(|a, b| cells[*b].rect.y1.total_cmp(&cells[*a].rect.y1));
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut bounds: Vec<(f32, f32)> = Vec::new();
    for index in order {
        let rect = cells[index].rect;
        let mut placed = false;
        for (position, bound) in bounds.iter_mut().enumerate() {
            if rect.y0 <= bound.1 + CELL_OVERLAP && rect.y1 >= bound.0 - CELL_OVERLAP {
                rows[position].push(index);
                bound.0 = bound.0.min(rect.y0);
                bound.1 = bound.1.max(rect.y1);
                placed = true;
                break;
            }
        }
        if !placed {
            rows.push(vec![index]);
            bounds.push((rect.y0, rect.y1));
        }
    }
    rows
}

/// Доля площади одной области, лежащая в другой.
fn overlap_share(a: &Rect, b: &Rect) -> f32 {
    let width = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let height = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    let smaller = (a.width() * a.height()).min(b.width() * b.height());
    if smaller <= 0.0 {
        return 0.0;
    }
    width * height / smaller
}

/// Таблицы страницы: коридоры прежде сетки.
///
/// Коридор режет строки по настоящим промежуткам между ячейками, а сетка — по
/// совпадению левых краёв. Поэтому, когда обе нашли одно и то же место, верит
/// коридор: у него ячейка целиком, а у сетки — по кускам.
pub fn page_tables(rows: &[BorderlessRow]) -> Vec<Region> {
    let mut found = corridor_tables(rows);
    for region in grid_tables(rows) {
        let shadowed = found
            .iter()
            .any(|known| overlap_share(&known.rect, &region.rect) >= OVERLAP_SHARE);
        if !shadowed {
            found.push(region);
        }
    }
    found
}

/// Медиана чисел: ширина ячеек столбца.
fn median_of(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted[sorted.len() / 2]
}

// ---------------------------------------------------------------------------
// Таблицы без заливок
// ---------------------------------------------------------------------------

/// Слово строки для детектора таблиц без заливок.
#[derive(Debug, Clone, Copy)]
pub struct BorderlessWord {
    pub rect: Rect,
    /// Кегль слова.
    pub size: f32,
    /// Сколько знаков в слове.
    pub chars: usize,
}

/// Строка текста для детектора таблиц без заливок: слова одной базовой линии,
/// слева направо.
#[derive(Debug, Clone)]
pub struct BorderlessRow {
    pub words: Vec<BorderlessWord>,
    /// Весь текст строки — по нему ищется заголовок списка.
    pub text: String,
}

/// Наибольшая длина аббревиатуры, знаков.
const MAX_TOKEN: usize = 12;
/// Наименьший зазор между аббревиатурой и расшифровкой, в кеглях.
const MIN_GAP_EM: f32 = 1.5;
/// Зазор, за которым начинается соседняя колонка, в кеглях.
const COLUMN_GAP_EM: f32 = 3.0;
/// Допуск, с которым края строк считаются выровненными.
const ALIGN_TOLERANCE: f32 = 2.0;
/// Сколько строк с одним рисунком нужно, чтобы считать его таблицей.
const MIN_ROWS: usize = 4;
/// Под заголовком списка хватает и двух строк.
const MIN_ROWS_UNDER_HEADING: usize = 2;
/// Насколько заголовок может стоять выше первой строки, в кеглях.
const HEADING_REACH_EM: f32 = 4.0;
/// Отступ ячейки от текста.
const CELL_PAD: f32 = 2.0;

/// Строка списка: аббревиатура, зазор и расшифровка.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    x_left: f32,
    x_def: f32,
    x_right: f32,
    y0: f32,
    y1: f32,
    size: f32,
}

fn row_rect(row: &BorderlessRow) -> Option<Rect> {
    row.words.iter().map(|word| word.rect).reduce(union)
}

/// Кандидат строки: первое слово — короткая аббревиатура, дальше зазор не уже
/// MIN_GAP_EM кеглей и расшифровка.
fn candidate_of(row: &BorderlessRow) -> Option<Candidate> {
    let token = row.words.first()?;
    let definition = row.words.get(1)?;
    if token.chars == 0 || token.chars > MAX_TOKEN {
        return None;
    }
    let size = token.size.max(definition.size).max(0.1);
    if definition.rect.x0 - token.rect.x1 < MIN_GAP_EM * size {
        return None;
    }
    // Строка может идти через колонки: коридор на странице не нашёлся, и
    // слова соседней колонки попали в ту же строку. Зазор после расшифровки
    // шире COLUMN_GAP_EM кеглей — граница колонки: дальше не наша ячейка.
    let mut rest = definition.rect;
    let mut edge = definition.rect.x1;
    for word in &row.words[2..] {
        if word.rect.x0 - edge >= COLUMN_GAP_EM * size {
            break;
        }
        rest = union(rest, word.rect);
        edge = word.rect.x1;
    }
    Some(Candidate {
        x_left: token.rect.x0,
        x_def: definition.rect.x0,
        x_right: rest.x1,
        y0: token.rect.y0.min(rest.y0),
        y1: token.rect.y1.max(rest.y1),
        size,
    })
}

fn is_heading(text: &str) -> bool {
    let text = text.to_lowercase();
    text.contains("abbreviations") || text.contains("список сокращений")
}

/// Заголовок списка сокращений над первой строкой таблицы.
fn has_heading(rows: &[BorderlessRow], first: usize, candidate: &Candidate) -> bool {
    rows[..first].iter().any(|row| {
        let Some(rect) = row_rect(row) else {
            return false;
        };
        let gap = rect.y0 - candidate.y1;
        gap >= -0.5
            && gap <= HEADING_REACH_EM * candidate.size
            && rect.x0 <= candidate.x_left + ALIGN_TOLERANCE
            && is_heading(&row.text)
    })
}

/// Таблица по строкам списка: две ячейки на строку.
fn table_of(rows: &[Candidate]) -> Region {
    let right = rows.iter().map(|row| row.x_right).fold(f32::MIN, f32::max);
    let mut cells: Vec<Cell> = Vec::with_capacity(rows.len() * 2);
    for (index, row) in rows.iter().enumerate() {
        // Граница между строками — середина просвета: ячейки соседних строк не
        // перекрываются, а каждый знак лежит в своей.
        let top = if index == 0 {
            row.y1 + CELL_PAD
        } else {
            (rows[index - 1].y0 + row.y1) / 2.0
        };
        let bottom = match rows.get(index + 1) {
            Some(below) => (row.y0 + below.y1) / 2.0,
            None => row.y0 - CELL_PAD,
        };
        let token = Rect::new(row.x_left - CELL_PAD, bottom, row.x_def - CELL_PAD, top);
        let definition = Rect::new(row.x_def - CELL_PAD, bottom, right + CELL_PAD, top);
        cells.push(Cell {
            rect: token,
            slot: token,
            fill: Rgb::default(),
            skip_translate: true,
        });
        cells.push(Cell {
            rect: definition,
            slot: definition,
            fill: Rgb::default(),
            skip_translate: false,
        });
    }
    let rect = cells
        .iter()
        .map(|cell| cell.rect)
        .reduce(union)
        .expect("ячейки есть");
    Region {
        kind: RegionKind::Table,
        rect,
        cells,
    }
}

/// Таблицы без заливок: списки сокращений.
///
/// Строка подходит, когда слева стоит короткая аббревиатура (не длиннее
/// MAX_TOKEN знаков), за ней — зазор не уже MIN_GAP_EM кеглей, а дальше
/// расшифровка. Строки подряд с общим левым краем и общей границей расшифровки
/// — одна таблица; четырёх таких строк хватает, а под заголовком
/// «Abbreviations» / «Список сокращений» — двух.
///
/// Каждая строка даёт две ячейки: аббревиатура с Cell::skip_translate и
/// расшифровка, которую перевод вписывает в свою колонку. Так термин не
/// потеряется, а колонки не съедут.
///
/// Строки приходят уже разбитыми по колонкам: строка, тянущаяся в соседнюю
/// колонку, кандидатом не станет.
pub fn borderless_tables(rows: &[BorderlessRow]) -> Vec<Region> {
    let candidates: Vec<Option<Candidate>> = rows.iter().map(candidate_of).collect();
    let mut regions: Vec<Region> = Vec::new();

    let mut start = 0;
    while start < rows.len() {
        let Some(first) = candidates[start] else {
            start += 1;
            continue;
        };
        let mut end = start + 1;
        while let Some(next) = candidates.get(end).copied().flatten() {
            if (next.x_left - first.x_left).abs() > ALIGN_TOLERANCE
                || (next.x_def - first.x_def).abs() > ALIGN_TOLERANCE
            {
                break;
            }
            end += 1;
        }
        let needed = if has_heading(rows, start, &first) {
            MIN_ROWS_UNDER_HEADING
        } else {
            MIN_ROWS
        };
        if end - start >= needed {
            let run: Vec<Candidate> = candidates[start..end].iter().filter_map(|row| *row).collect();
            regions.push(table_of(&run));
        }
        start = end;
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    fn scan(bytes: &[u8]) -> Vec<Fill> {
        painted(bytes).fills
    }

    /// Заливки и линейки потока: тем же чтением, что и страница.
    fn painted(bytes: &[u8]) -> Painted {
        let mut out = Painted::default();
        let start = State {
            ctm: Matrix::IDENTITY,
            clip: None,
            fill: Rgb::default(),
        };
        scan_stream(&Document::new(), bytes, &[], start, &mut out, 0).expect("поток");
        out
    }

    fn fill(x0: f32, y0: f32, x1: f32, y1: f32) -> Fill {
        Fill {
            rect: Rect { x0, y0, x1, y1 },
            color: Rgb::default(),
        }
    }

    fn a4() -> Rect {
        Rect::new(0.0, 0.0, 595.0, 842.0)
    }

    #[test]
    fn a_filled_rectangle_lands_in_page_coordinates() {
        let fills = scan(b"q 1 0 0 1 100 200 cm 0 0 50 40 re f Q");
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].rect, Rect::new(100.0, 200.0, 150.0, 240.0));
    }

    #[test]
    fn the_colour_of_the_fill_is_kept() {
        let fills = scan(b"0.2 0.4 0.6 rg 10 10 30 30 re f");
        assert_eq!(fills.len(), 1);
        assert!((fills[0].color.r - 0.2).abs() < 0.001);
        assert!((fills[0].color.g - 0.4).abs() < 0.001);
        assert!((fills[0].color.b - 0.6).abs() < 0.001);
    }

    #[test]
    fn a_fill_is_cut_by_the_clip() {
        // Клип 200×100, заливка 300×150 — за клипом хвост не нужен.
        let fills = scan(b"q 0 0 200 100 re W n 0 0 300 150 re f Q");
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].rect, Rect::new(0.0, 0.0, 200.0, 100.0));
    }

    #[test]
    fn a_clip_narrows_the_fill_to_nothing() {
        let fills = scan(b"q 0 0 100 100 re W n 200 200 50 50 re f Q");
        assert!(fills.is_empty());
    }

    #[test]
    fn a_slanted_fill_is_not_a_rectangle() {
        // Поворот на 45°: габарит вдвое больше площади.
        let fills = scan(b"q 0.7071 0.7071 -0.7071 0.7071 100 100 cm 0 0 100 100 re f Q");
        assert!(fills.is_empty());
    }

    #[test]
    fn a_rounded_box_is_still_a_rectangle() {
        let stream = b"q 100 100 m 190 100 l 200 110 l 200 190 l 190 200 l 110 200 l 100 190 l 100 110 l h f Q";
        let fills = scan(stream);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].rect, Rect::new(100.0, 100.0, 200.0, 200.0));
    }

    #[test]
    fn a_stroke_is_not_a_fill() {
        assert!(scan(b"0 0 100 100 re S").is_empty());
    }

    #[test]
    fn a_thin_rect_is_a_ruling_and_not_a_cell() {
        // Граница таблицы — тонкая полоса: заливкой она не считается, но
        // линейкой — да.
        let painted = painted(b"0 0 100 100 re f 0 0 0.5 100 re f");
        assert_eq!(painted.fills.len(), 2, "обе полосы — заливки");
        assert_eq!(painted.rulings.len(), 1, "тонкая полоса — линейка");
        assert_eq!(painted.rulings[0], Rect::new(0.0, 0.0, 0.5, 100.0));
    }

    #[test]
    fn a_stroked_line_is_a_ruling() {
        // Границу рисуют и обводкой: у линии площади нет вовсе, и берётся
        // только габарит пути.
        let painted = painted(b"0 50 m 200 50 l S");
        assert!(painted.fills.is_empty(), "обводка — не заливка");
        assert_eq!(painted.rulings.len(), 1, "линия — линейка");
    }

    #[test]
    fn a_table_drawn_with_lines_gets_its_regions() {
        // Сетка 2×2: три вертикали и три горизонтали.
        let painted = painted(
            b"0 0 0.5 200 re f 100 0 0.5 200 re f 200 0 0.5 200 re f 0 0 200 0.5 re f 0 100 200 0.5 re f 0 200 200 0.5 re f",
        );
        let words = vec![
            Rect::new(10.0, 10.0, 40.0, 20.0),
            Rect::new(110.0, 10.0, 140.0, 20.0),
            Rect::new(10.0, 110.0, 40.0, 120.0),
            Rect::new(110.0, 110.0, 140.0, 120.0),
        ];
        let regions = ruled_regions(&painted.rulings, &words);
        assert_eq!(regions.len(), 1, "таблица одна: {regions:?}");
        assert_eq!(regions[0].kind, RegionKind::Table);
        assert_eq!(regions[0].cells.len(), 4, "у таблицы четыре ячейки");
    }

    #[test]
    fn a_table_whose_borders_do_not_meet_still_gets_its_cells() {
        // Границу ячейки рисуют с зазором: боковые линии не достают до
        // горизонталей на пару пунктов. Без допуска на зазор линии не считались
        // пересекающимися, таблица распадалась на половины, и крайние строки
        // оставались без ячеек.
        let painted = painted(
            b"0 3 0.5 194 re f 100 3 0.5 194 re f 200 3 0.5 194 re f 0 0 200 0.5 re f 0 100 200 0.5 re f 0 200 200 0.5 re f",
        );
        let words = vec![
            Rect::new(10.0, 10.0, 40.0, 20.0),
            Rect::new(110.0, 10.0, 140.0, 20.0),
            Rect::new(10.0, 110.0, 40.0, 120.0),
            Rect::new(110.0, 110.0, 140.0, 120.0),
        ];
        let regions = ruled_regions(&painted.rulings, &words);
        assert_eq!(regions.len(), 1, "таблица одна: {regions:?}");
        assert_eq!(regions[0].cells.len(), 4, "у таблицы четыре ячейки");
    }

    /// Линия сетки: положение и размах.
    fn line(at: f32, from: f32, to: f32) -> GridLine {
        GridLine { at, from, to }
    }

    #[test]
    fn a_table_drawn_with_lines_gets_its_cells() {
        // Сетка 2×2: вертикали на 10 и 50, горизонтали на 10 и 30.
        let verticals = [
            line(10.0, 10.0, 50.0),
            line(50.0, 10.0, 50.0),
            line(90.0, 10.0, 50.0),
        ];
        let horizontals = [
            line(10.0, 10.0, 90.0),
            line(30.0, 10.0, 90.0),
            line(50.0, 10.0, 90.0),
        ];
        let words = vec![
            Rect::new(20.0, 35.0, 40.0, 45.0),
            Rect::new(60.0, 35.0, 80.0, 45.0),
            Rect::new(20.0, 15.0, 40.0, 25.0),
            Rect::new(60.0, 15.0, 80.0, 25.0),
        ];
        let tables = detect_ruled_grid_cells(&verticals, &horizontals, &words);
        assert_eq!(tables.len(), 1, "таблица одна");
        assert_eq!(tables[0].cells.len(), 4, "у таблицы четыре ячейки");
    }

    /// Строки, нарисованные по разным колонкам, — разные ячейки.
    ///
    /// В отчёте шапку и строку данных рисуют по своим границам: колонки не
    /// совпадают, и общая сетка из всех вертикалей разрезала бы ячейку шапки
    /// пополам, а таблица распалась бы на куски.
    #[test]
    fn rows_with_own_borders_keep_their_cells() {
        // Шапка: колонки 10-50-90. Строка данных: 10-70-120.
        let verticals = [
            line(10.0, 0.0, 50.0),
            line(50.0, 10.0, 50.0),
            line(90.0, 10.0, 50.0),
            line(70.0, 0.0, 10.0),
            line(120.0, 0.0, 10.0),
        ];
        let horizontals = [
            line(50.0, 10.0, 90.0),
            line(10.0, 10.0, 120.0),
            line(0.0, 10.0, 120.0),
        ];
        let words = vec![
            Rect::new(20.0, 35.0, 40.0, 45.0),
            Rect::new(60.0, 35.0, 80.0, 45.0),
            Rect::new(20.0, 2.0, 40.0, 8.0),
            Rect::new(80.0, 2.0, 100.0, 8.0),
        ];
        let tables = detect_ruled_grid_cells(&verticals, &horizontals, &words);
        assert_eq!(tables.len(), 1, "таблица одна: {tables:?}");
        assert_eq!(tables[0].cells.len(), 4, "по две ячейки в строке");
        // Ячейка шапки не разрезана границей строки данных.
        let head = tables[0]
            .cells
            .iter()
            .find(|cell| cell.row == 0 && cell.rect.x0 > 40.0)
            .expect("вторая ячейка шапки");
        assert!((head.rect.x1 - 90.0).abs() < 0.01, "{}", head.rect.x1);
    }

    /// Объединённая ячейка — одна ячейка.
    ///
    /// У шапки на три столбца вертикали между столбцами в шапку не доходят:
    /// шапка одна и шире, а строки под ней — по своим границам. Общая сетка
    /// разрезала бы шапку пополам.
    #[test]
    fn a_merged_cell_stays_one_cell() {
        // Шапка: 10..90, вертикали строк данных в шапку не доходят.
        let verticals = [
            line(10.0, 0.0, 50.0),
            line(50.0, 0.0, 10.0),
            line(70.0, 0.0, 10.0),
            line(90.0, 0.0, 50.0),
        ];
        let horizontals = [
            line(50.0, 10.0, 90.0),
            line(10.0, 10.0, 90.0),
            line(0.0, 10.0, 90.0),
        ];
        let words = vec![
            Rect::new(20.0, 35.0, 40.0, 45.0),
            Rect::new(20.0, 2.0, 40.0, 8.0),
            Rect::new(55.0, 2.0, 65.0, 8.0),
            Rect::new(75.0, 2.0, 85.0, 8.0),
        ];
        let tables = detect_ruled_grid_cells(&verticals, &horizontals, &words);
        assert_eq!(tables.len(), 1, "таблица одна: {tables:?}");
        assert_eq!(tables[0].cells.len(), 4, "шапка и три ячейки строки");
        let head = tables[0]
            .cells
            .iter()
            .find(|cell| cell.row == 0)
            .expect("ячейка шапки");
        assert!((head.rect.x0 - 10.0).abs() < 0.01, "{}", head.rect.x0);
        assert!((head.rect.x1 - 90.0).abs() < 0.01, "{}", head.rect.x1);
        assert_eq!(head.col_span, 3, "шапка закрывает три столбца");
    }

    #[test]
    fn two_tables_on_a_page_stay_apart() {
        let verticals = [
            line(10.0, 10.0, 50.0),
            line(50.0, 10.0, 50.0),
            line(90.0, 10.0, 50.0),
            line(200.0, 100.0, 120.0),
            line(240.0, 100.0, 120.0),
            line(280.0, 100.0, 120.0),
        ];
        let horizontals = [
            line(10.0, 10.0, 90.0),
            line(30.0, 10.0, 90.0),
            line(50.0, 10.0, 90.0),
            line(100.0, 200.0, 280.0),
            line(120.0, 200.0, 280.0),
        ];
        let words = vec![
            Rect::new(20.0, 15.0, 40.0, 25.0),
            Rect::new(60.0, 15.0, 80.0, 25.0),
            Rect::new(210.0, 105.0, 230.0, 115.0),
            Rect::new(250.0, 105.0, 270.0, 115.0),
        ];
        let tables = detect_ruled_grid_cells(&verticals, &horizontals, &words);
        assert_eq!(tables.len(), 2, "две таблицы остаются двумя");
    }

    #[test]
    fn a_ruled_frame_without_words_is_not_a_table() {
        let verticals = [line(10.0, 10.0, 50.0), line(50.0, 10.0, 50.0), line(90.0, 10.0, 50.0)];
        let horizontals = [line(10.0, 10.0, 90.0), line(30.0, 10.0, 90.0), line(50.0, 10.0, 90.0)];
        assert!(detect_ruled_grid_cells(&verticals, &horizontals, &[]).is_empty());
    }

    #[test]
    fn a_grid_of_fills_is_a_table_with_a_merged_header() {
        // Шапка на два столбца высотой 20 пт: полосой считается заливка не выше
        // 12 пт, а ячейка с текстом шапки должна остаться ячейкой.
        let fills = vec![
            fill(100.0, 80.0, 300.0, 100.0),
            fill(100.0, 50.0, 200.0, 80.0),
            fill(200.0, 50.0, 300.0, 80.0),
            fill(100.0, 0.0, 200.0, 50.0),
            fill(200.0, 0.0, 300.0, 50.0),
        ];
        let regions = regions_of(&fills, a4());
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].kind, RegionKind::Table);
        assert_eq!(regions[0].cells.len(), 5);
        assert_eq!(regions[0].rect, Rect::new(100.0, 0.0, 300.0, 100.0));
    }

    #[test]
    fn rulings_between_cells_are_not_cells() {
        let fills = vec![
            fill(100.0, 0.0, 200.0, 50.0),
            fill(200.0, 0.0, 300.0, 50.0),
            fill(100.0, 50.0, 200.0, 100.0),
            fill(200.0, 50.0, 300.0, 100.0),
            // Белые разделители шириной в пункт внутри ячеек.
            fill(199.0, 0.0, 200.0, 50.0),
            fill(199.0, 50.0, 200.0, 100.0),
            fill(100.0, 49.0, 200.0, 50.0),
            fill(200.0, 49.0, 300.0, 50.0),
        ];
        let regions = regions_of(&fills, a4());
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].cells.len(), 4);
    }

    #[test]
    fn a_wide_low_fill_is_a_band_and_not_a_region() {
        let fills = vec![fill(36.0, 382.0, 552.0, 385.0)];
        assert!(regions_of(&fills, a4()).is_empty());
    }

    #[test]
    fn a_band_beside_cells_belongs_to_the_table() {
        let fills = vec![
            fill(100.0, 50.0, 200.0, 100.0),
            fill(200.0, 50.0, 300.0, 100.0),
            fill(100.0, 100.0, 300.0, 103.0),
        ];
        let regions = regions_of(&fills, a4());
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].kind, RegionKind::Table);
        assert_eq!(regions[0].cells.len(), 2);
        assert_eq!(regions[0].rect, Rect::new(100.0, 50.0, 300.0, 103.0));
    }

    #[test]
    fn a_page_wide_backdrop_is_ignored() {
        let fills = vec![fill(0.0, 0.0, 595.0, 842.0)];
        assert!(regions_of(&fills, a4()).is_empty());
    }

    #[test]
    fn one_large_fill_is_a_callout() {
        let fills = vec![fill(309.0, 69.0, 558.0, 313.0)];
        let regions = regions_of(&fills, a4());
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].kind, RegionKind::Callout);
        assert_eq!(regions[0].cells.len(), 1);
    }

    #[test]
    fn a_fill_under_another_one_is_not_a_cell() {
        let fills = vec![fill(100.0, 100.0, 300.0, 200.0), fill(120.0, 120.0, 180.0, 160.0)];
        let regions = regions_of(&fills, a4());
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].kind, RegionKind::Callout);
        assert_eq!(regions[0].cells.len(), 1);
    }

    #[test]
    fn a_tiny_fill_is_not_a_region() {
        assert!(regions_of(&[fill(10.0, 10.0, 30.0, 25.0)], a4()).is_empty());
    }

    #[test]
    fn two_tables_far_apart_stay_apart() {
        let fills = vec![
            fill(100.0, 500.0, 200.0, 600.0),
            fill(200.0, 500.0, 300.0, 600.0),
            fill(100.0, 100.0, 200.0, 200.0),
            fill(200.0, 100.0, 300.0, 200.0),
        ];
        let regions = regions_of(&fills, a4());
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].rect.y1, 600.0);
        assert_eq!(regions[1].rect.y1, 200.0);
    }

    #[test]
    fn a_cell_is_found_by_a_point_inside_it() {
        let fills = vec![fill(100.0, 0.0, 200.0, 50.0), fill(200.0, 0.0, 300.0, 50.0)];
        let regions = regions_of(&fills, a4());
        assert_eq!(cell_at(&regions[0], 150.0, 25.0), Some(0));
        assert_eq!(cell_at(&regions[0], 250.0, 25.0), Some(1));
        assert_eq!(cell_at(&regions[0], 250.0, 75.0), None);
    }

    /// Документ из одной страницы с потоком 'content' и, по желанию, формой.
    fn page_with(content: &[u8], form: Option<&[u8]>) -> (Document, ObjectId) {
        let mut doc = Document::new();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.to_vec()));
        let mut resources = Dictionary::new();
        if let Some(bytes) = form {
            let form_id = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Form",
                    "BBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(200), Object::Integer(200)],
                },
                bytes.to_vec(),
            ));
            let mut xobjects = Dictionary::new();
            xobjects.set("Fm0", Object::Reference(form_id));
            resources.set("XObject", Object::Dictionary(xobjects));
        }
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(595), Object::Integer(842)],
            "Resources" => resources,
            "Contents" => content_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![Object::Reference(page_id)],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);
        (doc, page_id)
    }

    #[test]
    fn a_fill_inside_a_form_is_found_on_the_page() {
        let (doc, page_id) = page_with(b"q 1 0 0 1 300 400 cm /Fm0 Do Q", Some(b"0 0 100 100 re f"));
        let fills = page_fills(&doc, page_id);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].rect, Rect::new(300.0, 400.0, 400.0, 500.0));
    }

    #[test]
    fn a_form_is_cut_by_its_own_box() {
        let (doc, page_id) = page_with(b"/Fm0 Do", Some(b"0 0 300 300 re f"));
        let fills = page_fills(&doc, page_id);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].rect, Rect::new(0.0, 0.0, 200.0, 200.0));
    }

    #[test]
    fn regions_of_a_page_come_from_its_stream() {
        let (doc, page_id) = page_with(
            b"0 0 595 842 re f 100 100 100 100 re f 200 100 100 100 re f",
            None,
        );
        let regions = page_regions(&doc, page_id);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].kind, RegionKind::Table);
        assert_eq!(regions[0].cells.len(), 2);
    }

    // --- Таблицы без заливок ---

    /// Слово шириной в полкегля на знак.
    fn word(text: &str, x: f32, y: f32, size: f32) -> BorderlessWord {
        BorderlessWord {
            rect: Rect::new(x, y, x + text.chars().count() as f32 * size * 0.5, y + size * 0.7),
            size,
            chars: text.chars().count(),
        }
    }

    /// Строка списка сокращений: аббревиатура от x = 42, расшифровка от x = 126.
    fn entry(y: f32, token: &str, definition: &str) -> BorderlessRow {
        let size = 9.0;
        let mut words = vec![word(token, 42.0, y, size)];
        let mut x = 126.0;
        for part in definition.split(' ') {
            words.push(word(part, x, y, size));
            x += (part.chars().count() + 1) as f32 * size * 0.5;
        }
        BorderlessRow {
            text: format!("{token} {definition}"),
            words,
        }
    }

    /// Обычная строка абзаца: слова через один пробел, широкого зазора нет.
    fn prose(y: f32, text: &str) -> BorderlessRow {
        let size = 9.0;
        let mut words = Vec::new();
        let mut x = 42.0;
        for part in text.split(' ') {
            words.push(word(part, x, y, size));
            x += (part.chars().count() + 1) as f32 * size * 0.5;
        }
        BorderlessRow {
            text: text.to_string(),
            words,
        }
    }

    fn list() -> Vec<BorderlessRow> {
        vec![
            entry(700.0, "ACS", "Acute coronary syndromes"),
            entry(688.0, "ALT", "Alanine aminotransferase"),
            entry(676.0, "ApoB", "Apolipoprotein B"),
            entry(664.0, "ART", "Antiretroviral therapy"),
        ]
    }

    #[test]
    fn an_abbreviations_list_becomes_a_table() {
        let regions = borderless_tables(&list());
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].kind, RegionKind::Table);
        assert_eq!(regions[0].cells.len(), 8);

        // Аббревиатура не переводится, расшифровка переводится.
        assert!(regions[0].cells[0].skip_translate);
        assert!(!regions[0].cells[1].skip_translate);
        assert_eq!(regions[0].cells[0].rect.x0, 40.0);
        assert_eq!(regions[0].cells[0].rect.x1, 124.0);
        assert_eq!(regions[0].cells[1].rect.x0, 124.0);
    }

    #[test]
    fn the_cells_of_neighbouring_rows_do_not_overlap() {
        let regions = borderless_tables(&list());
        let cells = &regions[0].cells;
        for pair in cells.chunks(2).collect::<Vec<_>>().windows(2) {
            assert!(
                pair[0][0].rect.y0 >= pair[1][0].rect.y1,
                "{:?} против {:?}",
                pair[0][0].rect,
                pair[1][0].rect
            );
        }
    }

    #[test]
    fn a_heading_allows_a_list_of_two_rows() {
        let mut rows = vec![prose(712.0, "Abbreviations and acronyms")];
        rows.extend(list().into_iter().take(2));
        assert_eq!(borderless_tables(&rows).len(), 1);
        // Без заголовка двух строк мало.
        assert!(borderless_tables(&rows[1..]).is_empty());
    }

    #[test]
    fn ordinary_text_is_not_a_table() {
        let rows = vec![
            prose(700.0, "The quick brown fox jumps over the lazy dog"),
            prose(688.0, "and the second line of the same paragraph"),
            prose(676.0, "with a third line to make the pattern look regular"),
            prose(664.0, "and a fourth one just in case"),
            prose(652.0, "plus a fifth line for good measure"),
        ];
        assert!(borderless_tables(&rows).is_empty());
    }

    #[test]
    fn a_long_first_word_is_not_an_abbreviation() {
        let rows = vec![
            entry(700.0, "Electrocardiography", "Acute coronary syndromes"),
            entry(688.0, "Electrocardiography", "Alanine aminotransferase"),
            entry(676.0, "Electrocardiography", "Apolipoprotein B"),
            entry(664.0, "Electrocardiography", "Antiretroviral therapy"),
        ];
        assert!(borderless_tables(&rows).is_empty());
    }

    /// Строка таблицы: первый столбец прижат к левому краю, второй набит по
    /// центру, третий — по правому краю.
    ///
    /// Ширина ячеек в столбце меняется от строки к строке: именно поэтому
    /// левые края и не совпадают, а столбцы всё равно должны собраться.
    fn centred_row(y: f32, first: &str, second: &str, third: &str) -> BorderlessRow {
        shifted_row(y, 40.0, first, second, third)
    }

    /// Та же строка, но сдвинутая вправо: так вторая таблица на странице не
    /// делит столбцы с первой.
    fn shifted_row(y: f32, offset: f32, first: &str, second: &str, third: &str) -> BorderlessRow {
        let size = 9.0;
        let width = |text: &str| text.chars().count() as f32 * size * 0.5;
        let words = vec![
            word(first, offset, y, size),
            word(second, offset + 170.0 - width(second) / 2.0, y, size),
            word(third, offset + 280.0 - width(third), y, size),
        ];
        BorderlessRow {
            text: format!("{first} {second} {third}"),
            words,
        }
    }

    /// Абзац из слов, стоящих вплотную, таблицей не становится: полосы между
    /// краями не разрывают строку, где между словами обычный пробел.
    #[test]
    fn a_paragraph_of_tight_words_is_not_a_table() {
        let size = 9.0;
        let lines = [
            "Первая строка абзаца идёт по всей ширине",
            "Вторая строка абзаца тоже идёт по ширине",
            "Третья строка абзаца ничем не отличается",
            "Четвёртая строка абзаца заканчивает мысль",
        ];
        let rows: Vec<BorderlessRow> = lines
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let y = 700.0 - index as f32 * 12.0;
                let mut x = 40.0;
                let mut words = Vec::new();
                for part in text.split(' ') {
                    words.push(word(part, x, y, size));
                    // Пробел между словами — четверть кегля.
                    x += part.chars().count() as f32 * size * 0.5 + 2.5;
                }
                BorderlessRow {
                    text: (*text).to_string(),
                    words,
                }
            })
            .collect();
        assert!(grid_tables(&rows).is_empty(), "абзац — не таблица");
    }

    /// Таблица со столбцами, набитыми по центру и по правому краю.
    ///
    /// Левый край у таких ячеек гуляет от строки к строке: по одному левому
    /// краю столбцы не собираются, и таблица распадается на куски. Узнаются
    /// они по центру и по правому краю — с допуском в треть кегля.
    #[test]
    fn a_table_with_centred_columns_is_found() {
        let rows = vec![
            centred_row(700.0, "I", "12", "A"),
            centred_row(688.0, "II", "34567", "BBBB"),
            centred_row(676.0, "III", "890123", "CC"),
        ];
        let regions = grid_tables(&rows);
        assert_eq!(regions.len(), 1, "таблица должна найтись: {regions:?}");
        assert_eq!(regions[0].kind, RegionKind::Table);
        assert_eq!(regions[0].cells.len(), 9, "по три ячейки в строке");
    }

    /// У ячейки таблицы два прямоугольника: рамка по тексту и полоса столбца.
    ///
    /// По рамке слова относятся к ячейке — иначе в таблицу попал бы соседний
    /// текст, стоящий в полосе столбца. По полосе вписывается перевод: рамка
    /// шириной в текст его не вместит, а по отступу от края полосы видно, как
    /// ячейка выровнена.
    #[test]
    fn a_grid_cell_keeps_the_text_frame_and_the_column_band() {
        let rows = vec![
            centred_row(700.0, "I", "12", "A"),
            centred_row(688.0, "II", "34567", "BBBB"),
            centred_row(676.0, "III", "890123", "CC"),
        ];
        let regions = grid_tables(&rows);
        assert_eq!(regions.len(), 1, "таблица должна найтись: {regions:?}");
        for cell in &regions[0].cells {
            assert!(
                cell.slot.x0 <= cell.rect.x0 && cell.slot.x1 >= cell.rect.x1,
                "полоса столбца шире рамки по тексту: {:?} против {:?}",
                cell.slot,
                cell.rect
            );
        }
        let first = &regions[0].cells[0];
        assert!(
            first.slot.x1 - first.slot.x0 > first.rect.x1 - first.rect.x0,
            "в полосу столбца помещается перевод: {:?} против {:?}",
            first.slot,
            first.rect
        );
    }

    /// Две таблицы, пересекающиеся по паре строк, не склеиваются в одну.
    ///
    /// Общих строк мало: соседние столбцы должны иметь их не меньше половины
    /// (`GRID_ROW_SHARE`), иначе таблицы на странице стали бы одной.
    #[test]
    fn two_tables_in_different_rows_stay_apart() {
        let mut rows = vec![
            centred_row(700.0, "I", "12", "A"),
            centred_row(688.0, "II", "34567", "BBBB"),
            centred_row(676.0, "III", "890123", "CC"),
            centred_row(664.0, "IV", "1", "DDD"),
            centred_row(652.0, "V", "22", "E"),
            centred_row(640.0, "VI", "333", "FF"),
        ];
        // Вторая таблица — правее и ниже; общие с первой только две строки.
        let mut other: Vec<BorderlessRow> = vec![
            shifted_row(700.0, 450.0, "X", "77", "Q"),
            shifted_row(688.0, 450.0, "Y", "88", "RR"),
            shifted_row(500.0, 450.0, "P", "99", "SSS"),
            shifted_row(488.0, 450.0, "O", "1010", "T"),
            shifted_row(476.0, 450.0, "N", "1111", "UU"),
        ];
        rows.append(&mut other);
        let regions = grid_tables(&rows);
        assert_eq!(regions.len(), 2, "две таблицы должны остаться двумя");
    }

    // --- Таблицы по коридорам ---

    /// Строка из статьи: слова с готовыми X.
    ///
    /// Позиции взяты из настоящей таблицы: первый столбец набит по центру, и
    /// его правый край гуляет от строки к строке; второй столбец то прижат к
    /// 303, то отодвинут до 320.
    fn row_at(y: f32, words: &[(&str, f32)]) -> BorderlessRow {
        let size = 10.0;
        let mut out = Vec::new();
        for (text, x) in words {
            out.push(word(text, *x, y, size));
        }
        BorderlessRow {
            text: words
                .iter()
                .map(|(text, _)| *text)
                .collect::<Vec<&str>>()
                .join(" "),
            words: out,
        }
    }

    /// Строки таблицы из статьи: пять строк, три столбца.
    ///
    /// В первой и второй строках промежуток между первым и вторым столбцами —
    /// 13 пунктов, а это меньше полутора кеглей: слова столбцов слипаются в
    /// одну ячейку. Разводит их коридор — полоса, пустая в строках таблицы.
    fn article_rows() -> Vec<BorderlessRow> {
        vec![
            // Заголовок: первый столбец прижат к 290, второй — к 303.
            row_at(
                700.0,
                &[
                    ("Parser", 260.0),
                    ("Training", 303.0),
                    ("WSJ", 429.0),
                    ("23", 455.0),
                    ("F1", 470.0),
                ],
            ),
            // Длинная ячейка первого столбца: семь слов, правый край 290.
            row_at(
                688.0,
                &[
                    ("Vinyals", 105.0),
                    ("and", 145.0),
                    ("Kaiser", 165.0),
                    ("el", 200.0),
                    ("al.", 215.0),
                    ("(2014)", 235.0),
                    ("[37]", 270.0),
                    ("WSJ", 303.0),
                    ("only,", 323.0),
                    ("88.3", 429.0),
                ],
            ),
            // Первый столбец короткий: промежуток до второго — 38 пунктов.
            row_at(
                676.0,
                &[
                    ("Petrov", 200.0),
                    ("et", 235.0),
                    ("al.", 250.0),
                    ("WSJ", 303.0),
                    ("only,", 330.0),
                    ("90.4", 429.0),
                ],
            ),
            // Второй столбец отодвинут до 320: промежуток — 29 пунктов.
            row_at(
                664.0,
                &[
                    ("Wang", 221.0),
                    ("and", 246.0),
                    ("Huang", 266.0),
                    ("semi-supervised", 320.0),
                    ("91.3", 429.0),
                ],
            ),
            row_at(
                652.0,
                &[
                    ("Zhu", 225.0),
                    ("et", 245.0),
                    ("al.", 260.0),
                    ("semi-supervised", 320.0),
                    ("91.3", 429.0),
                ],
            ),
        ]
    }

    /// Таблица с длинным столбцом находится по коридорам.
    ///
    /// Столбец «авторы» состоит из длинных ячеек, и по правилу «ячейка —
    /// короткий текст» он в таблицу не попадал: таблица не находилась вовсе,
    /// и слой шёл по столбцам — выделение по строке захватывало чужой столбец.
    #[test]
    fn a_table_with_a_long_column_is_found_by_its_corridors() {
        let rows = article_rows();
        let regions = corridor_tables(&rows);
        assert_eq!(regions.len(), 1, "таблица должна найтись: {regions:?}");
        assert_eq!(regions[0].cells.len(), 15, "по три ячейки в строке");
    }

    /// Слипшиеся ячейки коридор разделяет.
    ///
    /// В строке статьи промежуток между ячейками меньше полутора кеглей, и
    /// слова двух столбцов попадают в одну ячейку. Коридор их разводит: без
    /// него ячейка первого столбца накрывала бы второй.
    #[test]
    fn a_corridor_splits_cells_that_stuck_together() {
        let rows = article_rows();
        let regions = corridor_tables(&rows);
        let cells = &regions[0].cells;
        // Ячейка первого столбца кончается до начала второго.
        let first = cells
            .iter()
            .filter(|cell| cell.rect.x1 <= 300.0)
            .max_by(|a, b| a.rect.y1.total_cmp(&b.rect.y1))
            .expect("ячейка первого столбца");
        let second = cells
            .iter()
            .filter(|cell| cell.rect.x0 >= 300.0 && cell.rect.x0 < 400.0)
            .min_by(|a, b| a.rect.y1.total_cmp(&b.rect.y1))
            .expect("ячейка второго столбца");
        assert!(
            first.rect.x1 <= second.rect.x0,
            "ячейки столбцов накрывают друг друга: {:?} и {:?}",
            first.rect,
            second.rect
        );
    }

    /// Две колонки текста — не таблица.
    ///
    /// Строки статьи, у которых обе колонки стоят на одной базовой линии,
    /// склеиваются в одну строку с промежутком посередине. Такой промежуток —
    /// межколонник, а не коридор таблицы: читать надо по колонкам.
    ///
    /// Текст колонки выключен по ширине и доходит до края колонки — иначе это
    /// не колонка, а короткая строка, и таблицу от неё не отличить.
    #[test]
    fn two_text_columns_are_not_a_table() {
        let mut rows = Vec::new();
        for index in 0..5 {
            let y = 700.0 - index as f32 * 12.0;
            let mut words: Vec<(&str, f32)> = Vec::new();
            for (part, x) in [
                ("Left column", 42.0),
                ("line of", 89.0),
                ("running", 136.0),
                ("text that", 183.0),
                ("is justified", 230.0),
            ] {
                words.push((part, x));
            }
            for (part, x) in [
                ("Right column", 320.0),
                ("line of", 367.0),
                ("running", 414.0),
                ("text here", 461.0),
            ] {
                words.push((part, x));
            }
            rows.push(row_at(y, &words));
        }
        assert!(
            corridor_tables(&rows).is_empty(),
            "две колонки текста — не таблица"
        );
    }

    /// Две колонки текста, строки которых слиплись в ячейки, — не таблица.
    ///
    /// В журнальной статье между абзацами промежуток больше, чем между
    /// строками, и строки колонки склеиваются в многострочные ячейки. Проверка
    /// «колонка текста — не таблица» по склеенным ячейкам проходила мимо:
    /// ячейка из двух строк выглядит широкой, и две колонки прозы читались как
    /// таблица — кусками, а не по колонкам.
    #[test]
    fn two_text_columns_with_merged_cells_are_not_a_table() {
        let mut rows = Vec::new();
        for index in 0..6 {
            // Между третьей и четвёртой строкой — промежуток абзаца: строки
            // колонки склеиваются в ячейки, и проверка заполнения по ячейкам
            // прошла бы мимо.
            let y = 700.0 - index as f32 * 12.0 - if index > 2 { 6.0 } else { 0.0 };
            let mut words: Vec<(&str, f32)> = Vec::new();
            for (part, x) in [
                ("Left column", 42.0),
                ("line of", 89.0),
                ("running", 136.0),
                ("text that", 183.0),
                ("is justified", 230.0),
            ] {
                words.push((part, x));
            }
            for (part, x) in [
                ("Right column", 320.0),
                ("line of", 367.0),
                ("running", 414.0),
                ("text here", 461.0),
            ] {
                words.push((part, x));
            }
            rows.push(row_at(y, &words));
        }
        assert!(
            corridor_tables(&rows).is_empty(),
            "две колонки текста — не таблица"
        );
    }

    #[test]
    fn a_row_crossing_into_the_next_column_is_cut() {
        // Коридор на странице не нашёлся, и слова соседней колонки попали в ту
        // же строку: ячейка расшифровки кончается перед ними.
        let mut rows = list();
        for row in rows.iter_mut() {
            let last = row.words.last().expect("слово").rect;
            row.words.push(word("соседняя", 320.0, last.y0, 9.0));
        }
        let regions = borderless_tables(&rows);
        assert_eq!(regions.len(), 1);
        assert!(regions[0].cells[1].rect.x1 < 320.0, "{:?}", regions[0].cells[1].rect);
        // Аббревиатура и расшифровка на месте.
        assert_eq!(regions[0].cells[0].rect.x0, 40.0);
        assert_eq!(regions[0].cells[0].rect.x1, 124.0);
    }

    /// Сетка из цветных прямоугольников: белый шов в полтора пункта не
    /// разрывает таблицу, и ячейки получают номера строк и столбцов.
    ///
    /// Шов и по вертикали, и по горизонтали — полтора пункта: столько
    /// остаётся между цветными прямоугольниками в настоящей таблице. Шов
    /// шире `MERGE_GAP` — это уже другая таблица, и она разъезжается на
    /// ряд самостоятельных ячеек.
    #[test]
    fn filled_cells_make_a_grid_across_white_seams() {
        let mut fills = Vec::new();
        for row in 0..3 {
            let bottom = 100.0 + row as f32 * 51.5;
            for column in 0..6 {
                let left = 40.0 + column as f32 * 86.5;
                fills.push(fill(left, bottom, left + 85.0, bottom + 50.0));
            }
        }
        let tables = detect_filled_grid_cells(&fills, a4());
        assert_eq!(tables.len(), 1, "сетка — одна таблица");
        let cells = &tables[0].cells;
        assert_eq!(cells.len(), 18, "ячеек: {}", cells.len());
        // Левая верхняя ячейка сетки.
        assert_eq!((cells[0].row, cells[0].col), (0, 0));
        // Рамка доходит до середины белого шва: между ячейками не остаётся
        // «ничейной» полосы.
        assert!((cells[0].rect.x1 - 125.75).abs() < 0.01, "{}", cells[0].rect.x1);
        let second = cells
            .iter()
            .find(|cell| cell.row == 0 && cell.col == 1)
            .expect("ячейка второго столбца");
        assert!((second.rect.x0 - 125.75).abs() < 0.01);
        assert!((second.rect.x1 - 212.25).abs() < 0.01);
        // По вертикали шов тоже делится пополам: нижний край верхнего ряда —
        // середина белой полосы под ним.
        assert!((cells[0].rect.y0 - 202.25).abs() < 0.01, "{}", cells[0].rect.y0);
    }

    /// Широкая закрашенная плашка — одна ячейка, а не набор столбцов.
    #[test]
    fn a_wide_filled_cell_is_one_cell() {
        let fills = vec![fill(30.0, 600.0, 570.0, 760.0)];
        let tables = detect_filled_grid_cells(&fills, a4());
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].cells.len(), 1);
        let cell = tables[0].cells[0];
        assert_eq!((cell.row, cell.col), (0, 0));
        assert_eq!(cell.row_span, 1);
        assert_eq!(cell.col_span, 1);
        assert_eq!(cell.rect, Rect::new(30.0, 600.0, 570.0, 760.0));
    }

    /// Шапка во всю ширину — ячейка на несколько столбцов.
    #[test]
    fn a_wide_header_spans_the_columns() {
        let mut fills = vec![fill(40.0, 152.0, 557.5, 190.0)];
        for column in 0..6 {
            let left = 40.0 + column as f32 * 86.5;
            fills.push(fill(left, 100.0, left + 85.0, 150.0));
        }
        let tables = detect_filled_grid_cells(&fills, a4());
        assert_eq!(tables.len(), 1, "шапка и строки — одна таблица");
        let head = tables[0]
            .cells
            .iter()
            .find(|cell| cell.row == 0)
            .expect("шапка");
        assert_eq!(head.col, 0);
        assert_eq!(head.col_span, 6, "шапка на всю ширину");
    }
}
