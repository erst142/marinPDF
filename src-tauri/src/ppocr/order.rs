//! Порядок чтения строк: рекурсивный XY-разрез.
//!
//! ## Зачем не «сверху вниз, слева направо»
//!
//! Именно так сортирует PaddleOCR: по верхнему краю, а строки на одной высоте
//! — по левому. На странице в две колонки это читает текст **вперемешку**:
//! первая строка левой колонки, первая строка правой, вторая левой… Для
//! текстового слоя, который ищут и копируют, это худший из исходов: поиск
//! фразы, переходящей со строки на строку, перестаёт находить её вовсе.
//!
//! Лечить это детектором вёрстки (PicoDet и родня) — семь мегабайт весов и
//! разбор головы с NMS ради того, что решается геометрией. Колонки разделены
//! **вертикальным просветом**, который не пересекает ни одна строка, — его и
//! ищет разрез по проекции на ось X. Заголовок во всю ширину такой просвет
//! перекрывает, но под ним есть горизонтальный просвет крупнее межстрочного —
//! разрез по Y отделяет заголовок, и дальше колонки находятся уже внутри
//! тела.
//!
//! ## Почему горизонтальный разрез требует просвета крупнее строки
//!
//! У двух колонок с одинаковым интерлиньяжем межстрочные промежутки часто
//! **совпадают по высоте**: строки левой и правой колонки стоят на одной
//! сетке. Если резать по любому горизонтальному просвету, страница развалилась
//! бы на полоски по одной строке в каждой колонке, и внутри полоски колонки
//! снова пошли бы вперемешку. Поэтому по Y режем только там, где просвет больше
//! строки, — это граница раздела, абзаца или заголовка, а не межстрочие.

/// Рамка строки: левый верхний угол и размеры, в пикселях страницы.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Bounds {
    fn height(&self) -> f32 {
        self.bottom - self.top
    }
}

/// Порядок чтения: для каждой рамки — её место в чтении и номер строки.
///
/// Номер строки у рамок, стоящих на одной высоте внутри одной колонки, общий:
/// детектор иногда режет строку на куски по широким пробелам, а текст из них
/// должен собраться в одну строку, а не в столбик.
pub fn reading_order(boxes: &[Bounds]) -> Vec<(usize, u32)> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let mut heights: Vec<f32> = boxes.iter().map(Bounds::height).collect();
    heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let typical = heights[heights.len() / 2].max(1.0);

    let mut out = Vec::with_capacity(boxes.len());
    let mut line = 0u32;
    let indices: Vec<usize> = (0..boxes.len()).collect();
    cut(boxes, indices, typical, &mut out, &mut line, 0);
    out
}

/// Глубина рекурсии — страховка, а не настройка: каждый разрез уменьшает
/// набор хотя бы на одну рамку, и настоящая страница до этого предела не
/// доходит.
const MAX_DEPTH: usize = 32;

fn cut(
    boxes: &[Bounds],
    indices: Vec<usize>,
    typical: f32,
    out: &mut Vec<(usize, u32)>,
    line: &mut u32,
    depth: usize,
) {
    if indices.len() > 1 && depth < MAX_DEPTH {
        // Колонки — первыми: иначе строки двух колонок на одной сетке
        // разрезались бы по горизонтали парами.
        let columns = split(boxes, &indices, typical, Axis::X);
        if columns.len() > 1 {
            for group in columns {
                cut(boxes, group, typical, out, line, depth + 1);
            }
            return;
        }
        let bands = split(boxes, &indices, typical * 1.2, Axis::Y);
        if bands.len() > 1 {
            for group in bands {
                cut(boxes, group, typical, out, line, depth + 1);
            }
            return;
        }
    }
    rows(boxes, indices, out, line);
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

/// Режет набор по просветам проекции шире `gap`, в порядке оси.
fn split(boxes: &[Bounds], indices: &[usize], gap: f32, axis: Axis) -> Vec<Vec<usize>> {
    let span = |index: usize| -> (f32, f32) {
        let b = boxes[index];
        match axis {
            Axis::X => (b.left, b.right),
            Axis::Y => (b.top, b.bottom),
        }
    };
    let mut sorted: Vec<usize> = indices.to_vec();
    sorted.sort_by(|a, b| span(*a).0.partial_cmp(&span(*b).0).unwrap_or(std::cmp::Ordering::Equal));

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut reach = f32::MIN;
    for index in sorted {
        let (start, end) = span(index);
        if groups.is_empty() || start - reach > gap {
            groups.push(Vec::new());
        }
        groups.last_mut().expect("группа только что заведена").push(index);
        reach = reach.max(end);
    }
    groups
}

/// Лист без разрезов: строки сверху вниз, внутри строки — слева направо.
fn rows(boxes: &[Bounds], mut indices: Vec<usize>, out: &mut Vec<(usize, u32)>, line: &mut u32) {
    indices.sort_by(|a, b| {
        boxes[*a]
            .top
            .partial_cmp(&boxes[*b].top)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut current: Vec<usize> = Vec::new();
    let mut band = (0.0f32, 0.0f32);
    let flush = |current: &mut Vec<usize>, out: &mut Vec<(usize, u32)>, line: &mut u32| {
        if current.is_empty() {
            return;
        }
        current.sort_by(|a, b| {
            boxes[*a]
                .left
                .partial_cmp(&boxes[*b].left)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for index in current.drain(..) {
            out.push((index, *line));
        }
        *line += 1;
    };
    for index in indices {
        let b = boxes[index];
        // Та же строка — если середина рамки попадает в полосу строки.
        let middle = (b.top + b.bottom) / 2.0;
        if !current.is_empty() && middle >= band.0 && middle <= band.1 {
            current.push(index);
            band = (band.0.min(b.top), band.1.max(b.bottom));
            continue;
        }
        flush(&mut current, out, line);
        current.push(index);
        band = (b.top, b.bottom);
    }
    flush(&mut current, out, line);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(left: f32, top: f32, width: f32) -> Bounds {
        Bounds {
            left,
            top,
            right: left + width,
            bottom: top + 20.0,
        }
    }

    fn order(boxes: &[Bounds]) -> Vec<usize> {
        reading_order(boxes).into_iter().map(|(index, _)| index).collect()
    }

    #[test]
    fn two_columns_on_one_grid_read_column_by_column() {
        // Строки обеих колонок стоят на одной сетке — ровно тот случай, где
        // сортировка «сверху вниз» читает вперемешку.
        let boxes = [
            line(50.0, 100.0, 300.0),  // 0: левая, строка 1
            line(450.0, 100.0, 300.0), // 1: правая, строка 1
            line(50.0, 130.0, 300.0),  // 2: левая, строка 2
            line(450.0, 130.0, 300.0), // 3: правая, строка 2
            line(50.0, 160.0, 300.0),  // 4: левая, строка 3
            line(450.0, 160.0, 300.0), // 5: правая, строка 3
        ];
        assert_eq!(order(&boxes), vec![0, 2, 4, 1, 3, 5]);
    }

    #[test]
    fn a_full_width_title_comes_first_and_the_columns_after_it() {
        let boxes = [
            line(450.0, 150.0, 300.0), // 0: правая, строка 1
            line(50.0, 150.0, 300.0),  // 1: левая, строка 1
            line(50.0, 40.0, 700.0),   // 2: заголовок во всю ширину
            line(50.0, 180.0, 300.0),  // 3: левая, строка 2
            line(450.0, 180.0, 300.0), // 4: правая, строка 2
        ];
        assert_eq!(order(&boxes), vec![2, 1, 3, 0, 4]);
    }

    #[test]
    fn pieces_of_one_row_share_a_line_number() {
        // Детектор разрезал строку по широкому пробелу на два куска.
        let boxes = [line(300.0, 100.0, 80.0), line(50.0, 102.0, 200.0), line(50.0, 130.0, 330.0)];
        let found = reading_order(&boxes);
        assert_eq!(found[0], (1, 0));
        assert_eq!(found[1], (0, 0));
        assert_eq!(found[2], (2, 1));
    }

    #[test]
    fn a_single_column_reads_top_to_bottom() {
        let boxes = [line(50.0, 160.0, 500.0), line(50.0, 100.0, 500.0), line(50.0, 130.0, 500.0)];
        assert_eq!(order(&boxes), vec![1, 2, 0]);
    }
}
