//! Извлечение таблиц из PDF в чистые CSV и JSON.
//!
//! ## Задача
//!
//! В PDF нет таблиц. Есть отдельно нарисованные линии и отдельно расставленный
//! по координатам текст; «строка» и «столбец» существуют только в голове у
//! человека, который смотрит на страницу. Восстановить их — задача
//! геометрическая, и решается она двумя разными способами.
//!
//! ## Два метода — как в Camelot и Tabula
//!
//! * **Каркасный (lattice).** Если таблица разлинована, границы ячеек можно
//!   взять прямо из линий. Это самый точный путь: объединённые ячейки,
//!   многострочные заголовки и пустые клетки распознаются правильно.
//! * **Потоковый (stream).** Если линий нет, столбцы приходится искать по
//!   «просветам» — вертикальным полосам, где ни на одной строке нет текста.
//!
//! Метод выбирается автоматически: сначала ищем линии, при неудаче переходим к
//! просветам. Итог всегда сопровождается оценкой уверенности, чтобы
//! пользователь понимал, когда результат стоит перепроверить.
//!
//! ## Готовность к расчётам
//!
//! Данные отдаются не только строками, но и разобранными числами (`numeric`).
//! Разбор понимает русскую запись: неразрывные пробелы как разделитель тысяч,
//! запятую как десятичный знак, скобки как минус, знаки валют и процентов.
//! Поэтому результат можно сразу подавать в численные модели — например, в
//! симуляцию Монте-Карло — без ручной чистки.

use std::collections::HashMap;
use std::path::Path;

use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::regions;
use crate::ops::{BoxRect, SourceRef, Timer};
use crate::ops::info::TextLine;
use crate::pdfdoc::Rect;
use crate::util;

// ---------------------------------------------------------------------------
// Модель результата
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnKind {
    Text,
    Number,
    Currency,
    Percent,
    Date,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnMeta {
    pub index: usize,
    pub header: String,
    pub kind: ColumnKind,
    /// Доля непустых ячеек — помогает отсеять служебные колонки.
    pub fill_ratio: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractedTable {
    pub page: u32,
    pub rect: BoxRect,
    /// `lattice` — по линиям, `stream` — по просветам.
    pub method: String,
    pub columns: Vec<ColumnMeta>,
    /// Первая строка, опознанная как заголовок (если опознана).
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// Те же данные, но числами: `None` там, где число не распозналось.
    /// Готово к передаче в численные модели без дополнительной обработки.
    pub numeric: Vec<Vec<Option<f64>>>,
    /// Насколько ровной вышла сетка, 0…1.
    pub confidence: f32,
    /// Минимум столбцов, с которым таблица прошла отбор.
    pub min_columns: usize,
    /// Минимум строк, с которым таблица прошла отбор.
    pub min_rows: usize,
}

impl ExtractedTable {
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// Один столбец как вектор чисел — самая частая форма, в которой данные
    /// нужны расчётному модулю.
    pub fn numeric_column(&self, index: usize) -> Vec<f64> {
        self.numeric
            .iter()
            .filter_map(|row| row.get(index).copied().flatten())
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TableOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Ограничить поиск областью страницы.
    #[serde(default)]
    pub area: Option<BoxRect>,
    /// Принудительно выбрать метод: `lattice`, `stream` или пусто (авто).
    #[serde(default)]
    pub method: Option<String>,
    /// Считать первую строку заголовком.
    #[serde(default = "yes")]
    pub first_row_is_header: bool,
    /// Минимальное число столбцов, чтобы считать блок таблицей. `None` — «Авто»:
    /// минимум подбирается по найденной сетке страницы.
    #[serde(default)]
    pub min_columns: Option<usize>,
    /// Минимальное число строк. `None` — «Авто».
    #[serde(default)]
    pub min_rows: Option<usize>,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for TableOptions {
    fn default() -> Self {
        TableOptions {
            pages: Default::default(),
            area: Default::default(),
            method: Default::default(),
            first_row_is_header: yes(),
            min_columns: None,
            min_rows: None,
        }
    }
}

fn yes() -> bool {
    true
}

/// Меньше двух столбцов или двух строк таблицей не бывает: это нижняя граница
/// любого минимума — и ручного, и подобранного автоматически.
const MIN_SIZE: usize = 2;

/// Сколько рядов подряд должно идти в сетке, чтобы она считалась найденной, а
/// не случайным совпадением слов в тексте.
const SOLID_RUN: usize = 3;

// ---------------------------------------------------------------------------
// Разбор чисел
// ---------------------------------------------------------------------------

const CURRENCY_CHARS: &[char] = &['₽', '$', '€', '£', '¥', '₴', '₸', '₺'];

/// Превращает ячейку в число, понимая принятые в России и Европе записи.
///
/// Разбираются: `1 234,56` (в том числе с неразрывным и тонким пробелом),
/// `1,234.56`, `1.234,56`, `(1 234)` как отрицательное, `−12` с типографским
/// минусом, суммы со знаком валюты и значения с процентом.
pub fn parse_number(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Скобки в финансовых таблицах означают отрицательную величину.
    let (body, mut negative) = if trimmed.starts_with('(') && trimmed.ends_with(')') {
        (&trimmed[1..trimmed.len() - 1], true)
    } else {
        (trimmed, false)
    };

    let mut cleaned = String::with_capacity(body.len());
    for ch in body.chars() {
        match ch {
            // Разные виды пробелов используются как разделитель разрядов.
            ' ' | '\u{00A0}' | '\u{202F}' | '\u{2009}' | '\'' => {}
            '−' | '–' | '—' => negative = true,
            '-' if cleaned.is_empty() => negative = true,
            '-' => {}
            '+' => {}
            '%' => {}
            c if CURRENCY_CHARS.contains(&c) => {}
            c if c.is_ascii_digit() || c == '.' || c == ',' => cleaned.push(c),
            // Хвосты вроде «руб.», «шт.» отбрасываем.
            _ => {}
        }
    }
    if cleaned.is_empty() || !cleaned.chars().any(|c| c.is_ascii_digit()) {
        return None;
    }

    let last_dot = cleaned.rfind('.');
    let last_comma = cleaned.rfind(',');

    let normalized = match (last_dot, last_comma) {
        // Есть оба знака — десятичным считается тот, что правее.
        (Some(d), Some(c)) => {
            if d > c {
                cleaned.replace(',', "")
            } else {
                cleaned.replace('.', "").replace(',', ".")
            }
        }
        (Some(_), None) => {
            // Одна точка — это дробь, а не разделитель тысяч.
            //
            // Раньше здесь стояло правило «три цифры после знака — значит
            // разряд», и «0.125» превращалось в 125, а «3.141» в 3141:
            // таблица врала в тысячу раз, и человек этого не видел — числа
            // просто выгружались в CSV. Разделитель тысяч с точкой без
            // запятой («1.234») от дроби неотличим, и выбор в пользу тысяч
            // портил числа чаще, чем помогал: в русских документах разряды
            // разделяют пробелом, а точка — почти всегда дробная часть.
            cleaned.clone()
        }
        (None, Some(c)) => {
            let tail = cleaned.len() - c - 1;
            let head = &cleaned[..c];
            // Запятая с тремя цифрами после — разделитель тысяч: «1,234» это
            // 1234. Но ведущий ноль говорит о дробной части: «0,125» — это
            // 0,125, а не 125.
            if tail == 3 && cleaned.len() > 4 && !head.starts_with('0') {
                cleaned.replace(',', "")
            } else {
                cleaned.replace(',', ".")
            }
        }
        (None, None) => cleaned.clone(),
    };

    normalized
        .parse::<f64>()
        .ok()
        .map(|v| if negative { -v } else { v })
}

fn looks_like_date(text: &str) -> bool {
    let digits = text.chars().filter(|c| c.is_ascii_digit()).count();
    let seps = text
        .chars()
        .filter(|c| *c == '.' || *c == '/' || *c == '-')
        .count();
    (6..=8).contains(&digits) && (1..=2).contains(&seps) && text.len() <= 12
}

fn classify_column(values: &[String]) -> ColumnKind {
    let meaningful: Vec<&String> = values.iter().filter(|v| !v.trim().is_empty()).collect();
    if meaningful.is_empty() {
        return ColumnKind::Text;
    }

    let dates = meaningful.iter().filter(|v| looks_like_date(v)).count();
    if dates * 2 > meaningful.len() {
        return ColumnKind::Date;
    }

    let numbers = meaningful
        .iter()
        .filter(|v| parse_number(v).is_some())
        .count();
    if numbers * 10 < meaningful.len() * 7 {
        return ColumnKind::Text;
    }

    let percents = meaningful.iter().filter(|v| v.contains('%')).count();
    if percents * 2 > meaningful.len() {
        return ColumnKind::Percent;
    }
    let currency = meaningful
        .iter()
        .filter(|v| v.chars().any(|c| CURRENCY_CHARS.contains(&c)))
        .count();
    if currency * 2 > meaningful.len() {
        return ColumnKind::Currency;
    }
    ColumnKind::Number
}

// ---------------------------------------------------------------------------
// Каркасный метод: границы из нарисованных линий
// ---------------------------------------------------------------------------

/// Линейка — тонкий и длинный графический объект.
///
/// Определяем её по габаритам, а не по содержимому пути: разделители в PDF
/// рисуют и линией, и узким закрашенным прямоугольником, и краем таблицы с
/// заливкой. Габариты одинаково хорошо ловят все три случая.
///
/// Здесь порог в пунктах — самый короткий штрих, который вообще похож на
/// границу. Длина линейки сверяется с высотой строки страницы, но это делает
/// вызывающий: см. [`regions::rule_length_of`].
pub fn find_rulings(page: &PdfPage, area: Rect) -> (Vec<regions::GridLine>, Vec<regions::GridLine>) {
    let mut verticals: Vec<regions::GridLine> = Vec::new();
    let mut horizontals: Vec<regions::GridLine> = Vec::new();

    for object in page.objects().iter() {
        if object.as_path_object().is_none() {
            continue;
        }
        let Ok(bounds) = object.bounds() else { continue };
        let rect = Rect::new(
            bounds.left().value,
            bounds.bottom().value,
            bounds.right().value,
            bounds.top().value,
        );
        if rect.x1 < area.x0 || rect.x0 > area.x1 || rect.y1 < area.y0 || rect.y0 > area.y1 {
            continue;
        }
        let (w, h) = (rect.width(), rect.height());
        if h <= 2.5 && w >= RULE_MIN_LENGTH {
            horizontals.push(regions::GridLine {
                at: (rect.y0 + rect.y1) / 2.0,
                from: rect.x0,
                to: rect.x1,
            });
        } else if w <= 2.5 && h >= RULE_MIN_LENGTH {
            verticals.push(regions::GridLine {
                at: (rect.x0 + rect.x1) / 2.0,
                from: rect.y0,
                to: rect.y1,
            });
        }
    }
    (merge_lines(verticals), merge_lines(horizontals))
}

/// Минимальная длина линейки: короче — штрих, а не граница.
const RULE_MIN_LENGTH: f32 = 6.0;

/// Схлопывает отрезки одной линии: близкие по положению — одна граница.
///
/// Размах при этом не теряется: по нему видно, до какой строки линия
/// доходит, а у таблиц Word границы строк разные.
fn merge_lines(mut lines: Vec<regions::GridLine>) -> Vec<regions::GridLine> {
    lines.sort_by(|a, b| a.at.total_cmp(&b.at));
    let mut out: Vec<regions::GridLine> = Vec::new();
    for line in lines {
        match out.last_mut() {
            Some(last)
                if (last.at - line.at).abs() <= 3.0
                    && line.from <= last.to + 5.0
                    && last.from <= line.to + 5.0 =>
            {
                last.at = (last.at + line.at) / 2.0;
                last.from = last.from.min(line.from);
                last.to = last.to.max(line.to);
            }
            _ => out.push(line),
        }
    }
    out
}

fn extract_lattice(
    lines: &[TextLine],
    verticals: &[f32],
    horizontals: &[f32],
) -> Option<(Vec<Vec<String>>, Rect)> {
    if verticals.len() < 3 || horizontals.len() < 3 {
        return None;
    }

    let area = Rect::new(
        *verticals.first()?,
        *horizontals.first()?,
        *verticals.last()?,
        *horizontals.last()?,
    );

    // Строки сетки идут сверху вниз, поэтому горизонтали переворачиваем.
    let mut row_bounds: Vec<(f32, f32)> = horizontals.windows(2).map(|w| (w[0], w[1])).collect();
    row_bounds.reverse();
    let col_bounds: Vec<(f32, f32)> = verticals.windows(2).map(|w| (w[0], w[1])).collect();

    let mut grid = vec![vec![String::new(); col_bounds.len()]; row_bounds.len()];

    for line in lines {
        for word in &line.words {
            let cx = (word.rect.x0 + word.rect.x1) / 2.0;
            let cy = (word.rect.y0 + word.rect.y1) / 2.0;
            let Some(col) = col_bounds.iter().position(|(a, b)| cx >= *a && cx <= *b) else {
                continue;
            };
            let Some(row) = row_bounds.iter().position(|(a, b)| cy >= *a && cy <= *b) else {
                continue;
            };
            let cell = &mut grid[row][col];
            if !cell.is_empty() {
                cell.push(' ');
            }
            cell.push_str(&word.text);
        }
    }

    // Уходят только совсем пустые строки: строка с одной пустой ячейкой —
    // обычная строка таблицы, и данные из неё терять нельзя.
    grid.retain(|row| row.iter().any(|c| !c.trim().is_empty()));
    if grid.is_empty() {
        return None;
    }
    Some((grid, area))
}

// ---------------------------------------------------------------------------
// Потоковый метод: столбцы по вертикальным просветам
// ---------------------------------------------------------------------------

/// Ищет вертикальные полосы, свободные от текста на всех строках блока.
///
/// Идея та же, что у Tabula: спроецировать все слова на горизонтальную ось,
/// получить «занятость» по X и найти достаточно широкие провалы. Порог
/// привязан к среднему кеглю, а не к абсолютному числу пунктов, — иначе
/// алгоритм разваливается на мелком или крупном тексте.
fn detect_column_gaps(lines: &[TextLine], area: Rect) -> Vec<f32> {
    if lines.is_empty() {
        return Vec::new();
    }

    let average_size = {
        let sizes: Vec<f32> = lines
            .iter()
            .flat_map(|l| l.words.iter().map(|w| w.font_size))
            .collect();
        if sizes.is_empty() {
            10.0
        } else {
            sizes.iter().sum::<f32>() / sizes.len() as f32
        }
    };
    let min_gap = (average_size * 1.1).max(6.0);

    // Дискретизация в полпункта — достаточная точность при разумной памяти.
    let step = 0.5f32;
    let width = (area.width() / step).ceil() as usize + 1;
    if width == 0 || width > 20_000 {
        return Vec::new();
    }
    let mut occupied = vec![false; width];

    for line in lines {
        for word in &line.words {
            let from = (((word.rect.x0 - area.x0) / step).floor().max(0.0)) as usize;
            let to = (((word.rect.x1 - area.x0) / step).ceil().max(0.0) as usize).min(width - 1);
            for slot in occupied.iter_mut().take(to + 1).skip(from) {
                *slot = true;
            }
        }
    }

    let mut boundaries = Vec::new();
    let mut run_start: Option<usize> = None;
    for (i, busy) in occupied.iter().enumerate() {
        match (busy, run_start) {
            (false, None) => run_start = Some(i),
            (true, Some(start)) => {
                let gap_width = (i - start) as f32 * step;
                // Просветы у самых краёв блока — это поля, а не границы столбцов.
                if gap_width >= min_gap && start > 0 && i < width - 1 {
                    boundaries.push(area.x0 + (start + i) as f32 / 2.0 * step);
                }
                run_start = None;
            }
            _ => {}
        }
    }
    boundaries
}

/// Собирает сетку блока по вертикальным просветам.
///
/// Второе число — самая длинная цепочка рядов подряд. У настоящей таблицы
/// строки блока почти целиком состоят из рядов, у случайного совпадения в
/// тексте — две-три строки из десятка, и они не соседние. По этой цепочке
/// «Авто» отличает найденную сетку от случайной.
fn extract_stream(
    lines: &[TextLine],
    area: Rect,
    min_columns: usize,
) -> Option<(Vec<Vec<String>>, usize)> {
    let boundaries = detect_column_gaps(lines, area);
    if boundaries.len() + 1 < min_columns {
        return None;
    }

    let mut edges = Vec::with_capacity(boundaries.len() + 2);
    edges.push(area.x0 - 1.0);
    edges.extend(boundaries.iter().copied());
    edges.push(area.x1 + 1.0);

    let mut grid: Vec<Vec<String>> = Vec::with_capacity(lines.len());
    let (mut run, mut longest) = (0usize, 0usize);
    for line in lines {
        let mut row = vec![String::new(); edges.len() - 1];
        for word in &line.words {
            let cx = (word.rect.x0 + word.rect.x1) / 2.0;
            let column = edges
                .windows(2)
                .position(|w| cx >= w[0] && cx < w[1])
                .unwrap_or(0);
            let cell = &mut row[column];
            if !cell.is_empty() {
                cell.push(' ');
            }
            cell.push_str(&word.text);
        }
        let filled = row.iter().filter(|c| !c.trim().is_empty()).count();
        if filled == 0 {
            // Пустая строка — не строка таблицы.
            run = 0;
            continue;
        }
        // Строка с одной пустой ячейкой — всё равно строка таблицы: итоги и
        // примечания часто оставляют пустую ячейку. Раньше такая строка
        // выпадала из таблицы целиком, вместе со своим числом.
        grid.push(row);
        // В цепочку идут только строки, заполненные целиком: иначе любой
        // текст подряд выглядел бы таблицей.
        if filled >= min_columns {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }

    if grid.is_empty() {
        return None;
    }
    Some((grid, longest))
}

// ---------------------------------------------------------------------------
// Сборка результата
// ---------------------------------------------------------------------------

/// Доля числовых ячеек в строке: считаются только непустые.
fn numeric_share(row: &[String]) -> f32 {
    let meaningful = row.iter().filter(|c| !c.trim().is_empty()).count();
    if meaningful == 0 {
        return 0.0;
    }
    row.iter()
        .filter(|c| parse_number(c).is_some())
        .count() as f32
        / meaningful as f32
}

/// Похожа ли первая строка на заголовок.
///
/// Признак — отличие от строк ниже: в шапке текст, а в строках данных числа.
/// Если первая строка числовая так же, как остальные, то это первая строка
/// данных, и её числа обязаны остаться в таблице. Иначе таблица без шапки
/// теряла бы первую строку целиком, а с ней — и числа, и сам факт, что
/// шапки нет.
fn looks_like_header(rows: &[Vec<String>]) -> bool {
    let Some(first) = rows.first() else {
        return false;
    };
    if rows.len() < 2 {
        // Сравнивать не с чем: оставляем как было.
        return true;
    }
    let head = numeric_share(first);
    let body: f32 = rows[1..]
        .iter()
        .map(|row| numeric_share(row))
        .sum::<f32>()
        / (rows.len() - 1) as f32;
    // Числовая строка над числовыми строками — это данные, а не шапка.
    !(head > 0.5 && body > 0.5)
}

fn build_table(
    page: u32,
    method: &str,
    grid: Vec<Vec<String>>,
    rect: Rect,
    minimum: (usize, usize),
    options: &TableOptions,
) -> Option<ExtractedTable> {
    let (min_columns, min_rows) = minimum;
    if grid.len() < min_rows {
        return None;
    }
    let column_count = grid.iter().map(Vec::len).max().unwrap_or(0);
    if column_count < min_columns {
        return None;
    }

    // Выравниваем ряды по самой длинной строке.
    let mut rows: Vec<Vec<String>> = grid
        .into_iter()
        .map(|mut row| {
            row.resize(column_count, String::new());
            row.iter_mut().for_each(|c| *c = c.trim().to_string());
            row
        })
        .collect();

    // Первая строка — заголовок только тогда, когда она им выглядит.
    // Числовая первая строка — это данные: объявлять её заголовком нельзя,
    // иначе её числа выпадали бы из `numeric` и из выгрузки без заголовков.
    let headers = if options.first_row_is_header && looks_like_header(&rows) {
        rows.remove(0)
    } else {
        (1..=column_count).map(|i| format!("Столбец {i}")).collect()
    };
    if rows.is_empty() {
        return None;
    }

    let mut columns = Vec::with_capacity(column_count);
    for index in 0..column_count {
        let values: Vec<String> = rows.iter().map(|r| r[index].clone()).collect();
        let filled = values.iter().filter(|v| !v.trim().is_empty()).count();
        columns.push(ColumnMeta {
            index,
            header: headers
                .get(index)
                .cloned()
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| format!("Столбец {}", index + 1)),
            kind: classify_column(&values),
            fill_ratio: filled as f32 / rows.len().max(1) as f32,
        });
    }

    let numeric: Vec<Vec<Option<f64>>> = rows
        .iter()
        .map(|row| row.iter().map(|c| parse_number(c)).collect())
        .collect();

    // Уверенность: насколько ровно заполнена сетка. Дырявая таблица — повод
    // показать пользователю предупреждение, а не молча отдать мусор.
    let total_cells = rows.len() * column_count;
    let filled_cells: usize = rows
        .iter()
        .map(|r| r.iter().filter(|c| !c.trim().is_empty()).count())
        .sum();
    let fill = filled_cells as f32 / total_cells.max(1) as f32;
    let confidence = if method == "lattice" {
        (0.7 + fill * 0.3).min(1.0)
    } else {
        (fill * 0.9).min(1.0)
    };

    Some(ExtractedTable {
        page,
        rect: BoxRect::from_rect(rect),
        method: method.to_string(),
        columns,
        headers,
        rows,
        numeric,
        confidence,
        min_columns,
        min_rows,
    })
}

/// Разбивает строки страницы на связные блоки: между таблицей и обычным
/// текстом обычно есть заметный вертикальный разрыв.
///
/// Блоки отдаются границами, а не копиями строк: иначе каждая страница
/// разбиралась бы в две копии текста.
fn split_blocks(lines: &[TextLine]) -> Vec<(usize, usize)> {
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    let mut previous_bottom: Option<f32> = None;

    for (index, line) in lines.iter().enumerate() {
        let height = line.rect.height().max(4.0);
        let is_break = previous_bottom
            .map(|bottom| bottom - line.rect.y1 > height * 1.8)
            .unwrap_or(false);
        if is_break && index > start {
            blocks.push((start, index));
            start = index;
        }
        previous_bottom = Some(line.rect.y0);
    }
    if start < lines.len() {
        blocks.push((start, lines.len()));
    }
    blocks
}

fn block_area(lines: &[TextLine]) -> Rect {
    let mut area = lines
        .first()
        .map(|l| l.rect)
        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
    for line in lines {
        area = Rect::new(
            area.x0.min(line.rect.x0),
            area.y0.min(line.rect.y0),
            area.x1.max(line.rect.x1),
            area.y1.max(line.rect.y1),
        );
    }
    area
}

/// Сетка-кандидат страницы: размеры и то, насколько она похожа на сетку.
struct Candidate {
    grid: Vec<Vec<String>>,
    rect: Rect,
    /// Самая длинная цепочка рядов подряд.
    run: usize,
}

impl Candidate {
    fn columns(&self) -> usize {
        self.grid.iter().map(Vec::len).max().unwrap_or(0)
    }

    fn rows(&self) -> usize {
        self.grid.len()
    }

    /// Устойчивая сетка: ряды идут подряд, а не вразброс.
    ///
    /// У настоящей таблицы строки блока почти целиком состоят из рядов, и они
    /// соседние. У случайного совпадения в тексте ряды — две-три строки из
    /// десятка, разбросанные по блоку.
    fn solid(&self) -> bool {
        self.run >= SOLID_RUN && self.run * 2 >= self.rows()
    }
}

/// Минимум столбцов и строк для страницы.
///
/// Числа из параметров — ручной режим. «Авто» — размеры самой маленькой
/// устойчивой сетки страницы: блока, где ряды идут подряд. Случайные сетки из
/// текста устойчивыми не считаются и проходят, только если не меньше этого
/// минимума; на странице без устойчивых сеток минимум — два столбца и две
/// строки.
fn resolve_minimum(options: &TableOptions, candidates: &[Candidate]) -> (usize, usize) {
    let pick = |size: fn(&Candidate) -> usize| {
        candidates
            .iter()
            .filter(|candidate| candidate.solid())
            .map(size)
            .min()
            .unwrap_or(MIN_SIZE)
            .max(MIN_SIZE)
    };
    (
        options
            .min_columns
            .unwrap_or_else(|| pick(Candidate::columns)),
        options.min_rows.unwrap_or_else(|| pick(Candidate::rows)),
    )
}

pub fn extract(source: &SourceRef, options: &TableOptions) -> AppResult<Vec<ExtractedTable>> {
    extract_watched(source, options, &crate::ops::cancel::Watch::quiet())
}

/// [`extract`] с отменой и ходом работы: флаг проверяется на границе страницы.
/// Таблицы одной страницы по уже извлечённым строкам.
///
/// Отдельная функция нужна Markdown-экспорту: он разбирает страницу на строки
/// сам, и второе открытие документа ради повторного разбора текста было бы
/// лишним. Результат совпадает с тем, что даёт [`extract`] для той же
/// страницы.
pub fn extract_page(
    page_number: u32,
    page: &PdfPage,
    lines: &[TextLine],
    options: &TableOptions,
) -> Vec<ExtractedTable> {
    let page_area = Rect::new(0.0, 0.0, page.width().value, page.height().value);
    let area = options.area.map(|a| a.to_rect()).unwrap_or(page_area);

    // Строки вне области поиска в разборе не участвуют. Копия нужна только
    // когда область задана: иначе берём строки как есть.
    let owned: Vec<TextLine>;
    let inside: &[TextLine] = match options.area {
        Some(_) => {
            owned = lines
                .iter()
                .filter(|line| {
                    line.rect.x1 > area.x0
                        && line.rect.x0 < area.x1
                        && line.rect.y1 > area.y0
                        && line.rect.y0 < area.y1
                })
                .cloned()
                .collect();
            &owned
        }
        None => lines,
    };
    if inside.is_empty() {
        return Vec::new();
    }

    let forced = options.method.as_deref().map(str::trim);
    let mut tables = Vec::new();

    // --- Каркасный метод ---
    if forced != Some("stream") {
        let (verticals, horizontals) = find_rulings(page, area);
        // Длина границы — по высоте строки: у мелкого шрифта и границы короче,
        // и порог в пунктах их отсекал. Без этого штрих у края ячейки
        // становился линией сетки, а сетка — лишним столбцом в CSV.
        let words: Vec<Rect> = inside
            .iter()
            .flat_map(|line| line.words.iter().map(|word| word.rect))
            .collect();
        let min_length = regions::rule_length_of(&words);
        let verticals: Vec<regions::GridLine> = verticals
            .into_iter()
            .filter(|line| line.to - line.from >= min_length)
            .collect();
        let horizontals: Vec<regions::GridLine> = horizontals
            .into_iter()
            .filter(|line| line.to - line.from >= min_length)
            .collect();
        // Положения линий: сетке нужны границы, а не их размах.
        let verticals: Vec<f32> = verticals.iter().map(|line| line.at).collect();
        let horizontals: Vec<f32> = horizontals.iter().map(|line| line.at).collect();
        if let Some((grid, rect)) = extract_lattice(inside, &verticals, &horizontals) {
            // Нарисованная сетка — самая надёжная находка страницы: в
            // «Авто» она и задаёт минимум.
            let minimum = (
                options
                    .min_columns
                    .unwrap_or_else(|| grid.iter().map(Vec::len).max().unwrap_or(0))
                    .max(MIN_SIZE),
                options.min_rows.unwrap_or(grid.len()).max(MIN_SIZE),
            );
            if let Some(table) = build_table(page_number, "lattice", grid, rect, minimum, options) {
                tables.push(table);
                return tables;
            }
        }
    }

    // --- Потоковый метод ---
    if forced != Some("lattice") {
        let floor_columns = options.min_columns.unwrap_or(MIN_SIZE);
        let floor_rows = options.min_rows.unwrap_or(MIN_SIZE);
        let candidates: Vec<Candidate> = split_blocks(inside)
            .into_iter()
            .filter(|(from, to)| to - from >= floor_rows)
            .filter_map(|(from, to)| {
                let block = &inside[from..to];
                let rect = block_area(block);
                let (grid, run) = extract_stream(block, rect, floor_columns)?;
                Some(Candidate { grid, rect, run })
            })
            .collect();
        let minimum = resolve_minimum(options, &candidates);
        for candidate in candidates {
            if let Some(table) = build_table(
                page_number,
                "stream",
                candidate.grid,
                candidate.rect,
                minimum,
                options,
            ) {
                tables.push(table);
            }
        }
    }

    tables
}

pub fn extract_watched(
    source: &SourceRef,
    options: &TableOptions,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<Vec<ExtractedTable>> {
    watch.check()?;
    // Документ открывает поток отрисовки — тот же, где рисуются страницы.
    // Свой открытый документ ждал бы **замок движка** до тех пор, пока
    // просмотрщик не отпустит свой, а потом забрал бы его надолго: и
    // просмотрщик в это время не рисовал бы ничего.
    crate::pageproto::tables(&source.as_path(), source.password(), options.clone(), *watch)
}

// ---------------------------------------------------------------------------
// Выгрузка
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TableFormat {
    #[default]
    Csv,
    Json,
    /// Числа без единиц и разделителей — для прямой подачи в расчёты.
    NumericJson,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableExportReport {
    pub outputs: Vec<String>,
    pub tables_found: usize,
    pub elapsed_ms: u64,
}

/// Файлы выгрузки: при отмене убираются, чтобы рядом с документом не осталось
/// половины таблиц.
struct ExportedFiles {
    paths: Vec<String>,
    keep: bool,
}

impl Drop for ExportedFiles {
    fn drop(&mut self) {
        if !self.keep {
            for path in &self.paths {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Уникальные имена столбцов: одинаковые получают суффикс `_2`, `_3`.
///
/// Два столбца с одинаковым заголовком — обычное дело в отчётах («Итого»
/// сверху и снизу). В JSON они схлопывались в один ключ, и данные второго
/// столбца пропадали молча: в выгрузке их просто не было.
fn unique_headers(columns: &[ColumnMeta]) -> Vec<String> {
    let mut seen: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::with_capacity(columns.len());
    for column in columns {
        let count = seen.entry(column.header.clone()).or_insert(0);
        *count += 1;
        if *count == 1 {
            out.push(column.header.clone());
        } else {
            out.push(format!("{}_{}", column.header, count));
        }
    }
    out
}

/// Строки таблицы для JSON: ключ — заголовок столбца.
///
/// Одинаковые заголовки получают суффикс `_2`, `_3`: иначе данные второго
/// столбца пропадали бы молча — в выгрузке их просто не было бы.
fn json_rows(table: &ExtractedTable) -> Vec<serde_json::Value> {
    let keys = unique_headers(&table.columns);
    table
        .rows
        .iter()
        .map(|row| {
            let mut map = serde_json::Map::new();
            for i in 0..table.columns.len() {
                let Some(key) = keys.get(i) else { continue };
                map.insert(
                    key.clone(),
                    serde_json::Value::String(row.get(i).cloned().unwrap_or_default()),
                );
            }
            serde_json::Value::Object(map)
        })
        .collect()
}

/// Выгружает найденные таблицы.
///
/// `excel` включает формат для русского Excel: UTF-8 с меткой порядка байтов и
/// точка с запятой как разделитель столбцов. Без него файл получается
/// «классическим» CSV с запятой — для импорта в базы и расчётные программы.
pub fn export(
    source: &SourceRef,
    options: &TableOptions,
    format: TableFormat,
    output_dir: Option<&Path>,
    excel: bool,
) -> AppResult<TableExportReport> {
    export_watched(source, options, format, output_dir, excel, &crate::ops::cancel::Watch::quiet())
}

/// [`export`] с отменой: флаг проверяется на границе страницы и таблицы.
pub fn export_watched(
    source: &SourceRef,
    options: &TableOptions,
    format: TableFormat,
    output_dir: Option<&Path>,
    excel: bool,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<TableExportReport> {
    let timer = Timer::start();
    watch.check()?;
    let tables = extract_watched(source, options, watch)?;
    if tables.is_empty() {
        return Err(AppError::msg(
            "На выбранных страницах не удалось распознать ни одной таблицы",
        ));
    }

    let input = source.as_path();
    let dir = match output_dir {
        Some(d) => d.to_path_buf(),
        None => input.parent().unwrap_or_else(|| Path::new(".")).to_path_buf(),
    };
    std::fs::create_dir_all(&dir)?;
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "tables".into());

    let mut outputs = ExportedFiles {
        paths: Vec::new(),
        keep: false,
    };
    watch.check()?;
    match format {
        TableFormat::Csv => {
            for (i, table) in tables.iter().enumerate() {
                watch.check()?;
                let path = util::unique_path(
                    &dir,
                    &format!("{stem}_таблица{}_стр{}", i + 1, table.page),
                    "csv",
                );
                let mut file = std::fs::File::create(&path)?;
                if excel {
                    // Excel на русской Windows не угадывает кодировку: без
                    // метки порядка байтов кириллица приезжает «кракозябрами».
                    std::io::Write::write_all(&mut file, &[0xEF, 0xBB, 0xBF])?;
                }
                let mut writer = csv::WriterBuilder::new()
                    .delimiter(if excel { b';' } else { b',' })
                    .from_writer(file);
                writer
                    .write_record(&table.headers)
                    .map_err(|e| AppError::msg(format!("CSV: {e}")))?;
                for row in &table.rows {
                    writer
                        .write_record(row)
                        .map_err(|e| AppError::msg(format!("CSV: {e}")))?;
                }
                writer
                    .flush()
                    .map_err(|e| AppError::msg(format!("CSV: {e}")))?;
                outputs.paths.push(util::path_str(&path));
            }
        }
        TableFormat::Json => {
            let path = util::unique_path(&dir, &format!("{stem}_таблицы"), "json");
            let objects: Vec<serde_json::Value> = tables
                .iter()
                .map(|table| {
                    let rows = json_rows(table);
                    serde_json::json!({
                        "page": table.page,
                        "method": table.method,
                        "confidence": table.confidence,
                        "columns": table.columns,
                        "rows": rows,
                    })
                })
                .collect();
            std::fs::write(&path, serde_json::to_vec_pretty(&objects)?)?;
            outputs.paths.push(util::path_str(&path));
        }
        TableFormat::NumericJson => {
            let path = util::unique_path(&dir, &format!("{stem}_числа"), "json");
            let objects: Vec<serde_json::Value> = tables
                .iter()
                .map(|table| {
                    // Ключи — те же уникальные, что и в обычном JSON:
                    // два столбца с одинаковым заголовком не должны
                    // схлопнуться в один.
                    let keys = unique_headers(&table.columns);
                    let series: HashMap<String, Vec<f64>> = table
                        .columns
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| {
                            matches!(
                                c.kind,
                                ColumnKind::Number | ColumnKind::Currency | ColumnKind::Percent
                            )
                        })
                        .filter_map(|(i, c)| {
                            let key = keys.get(i)?.clone();
                            Some((key, table.numeric_column(c.index)))
                        })
                        .collect();
                    serde_json::json!({
                        "page": table.page,
                        "series": series,
                        "matrix": table.numeric,
                    })
                })
                .collect();
            std::fs::write(&path, serde_json::to_vec_pretty(&objects)?)?;
            outputs.paths.push(util::path_str(&path));
        }
    }

    outputs.keep = true;
    Ok(TableExportReport {
        outputs: std::mem::take(&mut outputs.paths),
        tables_found: tables.len(),
        elapsed_ms: timer.ms(),
    })
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::info::Word;

    #[test]
    fn numbers() {
        assert_eq!(parse_number("1 234,56"), Some(1234.56));
        assert_eq!(parse_number("1\u{00A0}234,56"), Some(1234.56));
        assert_eq!(parse_number("1,234.56"), Some(1234.56));
        assert_eq!(parse_number("1.234,56"), Some(1234.56));
        assert_eq!(parse_number("(1 200)"), Some(-1200.0));
        assert_eq!(parse_number("−45"), Some(-45.0));
        assert_eq!(parse_number("12%"), Some(12.0));
        assert_eq!(parse_number("990 ₽"), Some(990.0));
        assert_eq!(parse_number("нет данных"), None);
        assert_eq!(parse_number(""), None);
    }

    /// Три цифры после точки — это дробь, а не разделитель тысяч.
    ///
    /// Правило «три цифры после знака — значит разряд» превращало «0.125» в
    /// 125, а «3.141» в 3141: таблица врала в тысячу раз, и человек этого
    /// не видел — числа просто выгружались в CSV.
    /// Слово в строке: рамка задаётся прямоугольником.
    fn word(text: &str, x: f32, y: f32, width: f32) -> Word {
        Word {
            text: text.into(),
            rect: Rect::new(x, y, x + width, y + 10.0),
            ink_rect: None,
            font_size: 10.0,
            style: 0,
            first_index: 0,
            last_index: text.chars().count(),
        }
    }

    /// Строка из слов.
    fn line(words: Vec<Word>) -> TextLine {
        let rect = words
            .first()
            .map(|w| w.rect)
            .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0));
        TextLine { words, rect }
    }

    /// Таблица без шапки: первая строка числовая, как и остальные.
    ///
    /// Раньше первая строка безусловно становилась заголовком, и её числа
    /// выпадали из `numeric` и из выгрузки «без заголовков».
    #[test]
    fn a_numeric_first_row_is_data_not_a_header() {
        let grid = vec![
            vec!["10".to_string(), "20".to_string()],
            vec!["1".to_string(), "2".to_string()],
            vec!["3".to_string(), "4".to_string()],
        ];
        let options = TableOptions::default();
        let table = super::build_table(
            1,
            "stream",
            grid,
            Rect::new(0.0, 0.0, 100.0, 50.0),
            (2, 2),
            &options,
        )
        .expect("таблица");
        assert_eq!(table.rows.len(), 3, "первая строка выпала из данных");
        assert_eq!(table.numeric[0][0], Some(10.0), "число первой строки потерялось");
        assert_eq!(
            table.headers,
            vec!["Столбец 1".to_string(), "Столбец 2".to_string()],
            "первая строка стала заголовком"
        );
    }

    /// Шапка из текста над числовыми строками — шапка и есть.
    #[test]
    fn a_text_first_row_is_still_a_header() {
        let grid = vec![
            vec!["Наименование".to_string(), "Сумма".to_string()],
            vec!["Гвозди".to_string(), "100".to_string()],
            vec!["Шурупы".to_string(), "250".to_string()],
        ];
        let options = TableOptions::default();
        let table = super::build_table(
            1,
            "stream",
            grid,
            Rect::new(0.0, 0.0, 100.0, 50.0),
            (2, 2),
            &options,
        )
        .expect("таблица");
        assert_eq!(table.rows.len(), 2, "шапка не должна остаться в данных");
        assert_eq!(table.headers[0], "Наименование");
    }

    /// Строка с одной пустой ячейкой — обычная строка таблицы.
    ///
    /// Итоги и примечания оставляют ячейку пустой, а раньше такая строка
    /// выпадала из таблицы целиком, вместе со своим числом.
    #[test]
    fn a_row_with_an_empty_cell_is_kept() {
        let lines = vec![
            line(vec![
                word("Гвозди", 10.0, 700.0, 40.0),
                word("100", 100.0, 700.0, 20.0),
            ]),
            line(vec![word("Итого", 10.0, 680.0, 40.0)]),
        ];
        let area = Rect::new(0.0, 0.0, 200.0, 800.0);
        let (grid, _run) = super::extract_stream(&lines, area, 2).expect("сетка");
        assert_eq!(grid.len(), 2, "строка с пустой ячейкой выпала");
        assert_eq!(grid[1].len(), 2, "столбцы");
        assert!(grid[1][0].contains("Итого"), "{}", grid[1][0]);
        assert!(grid[1][1].trim().is_empty(), "вторая ячейка не пуста");
    }

    /// Два столбца с одинаковым заголовком не схлопываются в один ключ.
    #[test]
    fn duplicate_headers_do_not_swallow_data() {
        let table = ExtractedTable {
            page: 1,
            rect: BoxRect::from_rect(Rect::new(0.0, 0.0, 10.0, 10.0)),
            method: "stream".into(),
            columns: vec![
                ColumnMeta {
                    index: 0,
                    header: "Итого".into(),
                    kind: ColumnKind::Number,
                    fill_ratio: 1.0,
                },
                ColumnMeta {
                    index: 1,
                    header: "Итого".into(),
                    kind: ColumnKind::Number,
                    fill_ratio: 1.0,
                },
            ],
            headers: vec!["Итого".into(), "Итого".into()],
            rows: vec![vec!["10".into(), "20".into()]],
            numeric: vec![vec![Some(10.0), Some(20.0)]],
            confidence: 0.9,
            min_columns: 2,
            min_rows: 2,
        };
        let rows = super::json_rows(&table);
        let map = rows[0].as_object().expect("объект");
        assert_eq!(map.len(), 2, "столбцы схлопнулись в один ключ");
        assert_eq!(map.get("Итого").and_then(|value| value.as_str()), Some("10"));
        assert_eq!(map.get("Итого_2").and_then(|value| value.as_str()), Some("20"));
    }

    #[test]
    fn a_three_digit_fraction_is_not_a_thousands_separator() {
        assert_eq!(parse_number("0.125"), Some(0.125));
        assert_eq!(parse_number("3.141"), Some(3.141));
        assert_eq!(parse_number("12.345"), Some(12.345));
    }

    /// Запятая с тремя цифрами после — разделитель тысяч, но ведущий ноль
    /// говорит о дробной части.
    #[test]
    fn a_comma_with_three_digits_is_a_thousands_separator() {
        assert_eq!(parse_number("1,234"), Some(1234.0));
        assert_eq!(parse_number("12,345"), Some(12345.0));
        // «0,125» — дробь: целая часть нулевая.
        assert_eq!(parse_number("0,125"), Some(0.125));
    }

    #[test]
    fn column_kinds() {
        let money = vec!["1 000 ₽".into(), "2 500 ₽".into(), "300 ₽".into()];
        assert_eq!(classify_column(&money), ColumnKind::Currency);
        let dates = vec!["01.02.2024".into(), "15.03.2024".into()];
        assert_eq!(classify_column(&dates), ColumnKind::Date);
        let text: Vec<String> = vec!["Услуга".into(), "Материалы".into()];
        assert_eq!(classify_column(&text), ColumnKind::Text);
    }

    fn candidate(columns: usize, rows: usize, run: usize) -> Candidate {
        Candidate {
            grid: vec![vec![String::new(); columns]; rows],
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            run,
        }
    }

    /// «Авто» берёт минимум по самой маленькой устойчивой сетке страницы, а
    /// случайные сетки из текста, которые меньше неё, отбрасывает.
    #[test]
    fn auto_minimum_comes_from_the_smallest_solid_grid() {
        let candidates = vec![candidate(2, 3, 1), candidate(5, 12, 12), candidate(3, 5, 5)];
        assert_eq!(resolve_minimum(&TableOptions::default(), &candidates), (3, 5));
    }

    /// На странице без устойчивых сеток минимум остаётся прежним — два столбца
    /// и две строки: «Авто» не должно терять то, что находило раньше.
    #[test]
    fn auto_minimum_falls_back_to_two_by_two() {
        let candidates = vec![candidate(2, 3, 1), candidate(2, 2, 2)];
        assert_eq!(resolve_minimum(&TableOptions::default(), &candidates), (2, 2));
    }

    /// Ручные числа «Авто» не трогает, а недостающее подбирает.
    #[test]
    fn manual_minimum_wins() {
        let options = TableOptions {
            min_columns: Some(4),
            min_rows: None,
            ..Default::default()
        };
        let candidates = vec![candidate(5, 12, 12)];
        assert_eq!(resolve_minimum(&options, &candidates), (4, 12));
    }

    /// Ряды, разбросанные по блоку, сетку не образуют: две строки из десятка
    /// между абзацами — не таблица.
    #[test]
    fn scattered_rows_are_not_a_grid() {
        assert!(!candidate(2, 2, 2).solid());
        assert!(!candidate(2, 4, 1).solid());
        assert!(candidate(2, 3, 3).solid());
        assert!(candidate(4, 10, 6).solid());
        assert!(!candidate(4, 10, 4).solid());
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn source_of(path: &Path) -> SourceRef {
        SourceRef {
            path: util::path_str(path),
            pages: None,
            password: None,
        }
    }

    /// Остановленный поиск таблиц: ошибка отмены.
    #[test]
    fn остановленный_поиск_таблиц_возвращает_отмену() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-tables");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = extract_watched(&source_of(&source), &TableOptions::default(), &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
    }

    /// Остановленная выгрузка: ошибка отмены и пустая папка результата.
    #[test]
    fn остановленная_выгрузка_не_оставляет_файлов() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-tables-export");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output_dir = dir.join("выгрузка");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = export_watched(
            &source_of(&source),
            &TableOptions::default(),
            TableFormat::Csv,
            Some(&output_dir),
            true,
            &watch,
        )
        .expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!output_dir.exists(), "остановленная выгрузка создала папку");
    }
}
