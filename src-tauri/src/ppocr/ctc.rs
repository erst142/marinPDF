//! Словарь символов и CTC-декодирование выхода распознавателя.
//!
//! ## Соглашение PaddleOCR о номерах классов
//!
//! Выход распознавателя — `[N, T, C]`: на каждый из `T` кадров вдоль строки
//! распределение по `C` классам. Класс `0` — «пусто» (blank), дальше символы
//! словаря по порядку строк файла, а в конце, если модель обучалась с
//! `use_space_char`, — пробел. Пробела в самом файле словаря **нет**: его
//! дописывает код.
//!
//! Отсюда проверка, без которой словарь от соседней модели дал бы не отказ, а
//! правдоподобную кашу из чужих букв: число классов у модели обязано быть
//! ровно `словарь + 1` или `словарь + 2`. Первое — пробела нет, второе — есть.
//! Всё остальное — не тот словарь.
//!
//! ## Жадный разбор
//!
//! На каждом кадре берём самый вероятный класс, выбрасываем «пусто» и повторы
//! **предыдущего кадра** (не предыдущего выданного символа): «а, пусто, а» —
//! это две буквы «а», а «а, а» — одна. Лучевой поиск по словарю языка дал бы
//! на грязных сканах немного больше, но и стоил бы на порядок дороже; для
//! невидимого текстового слоя жадного разбора достаточно — так делает и сам
//! PaddleOCR.

use crate::error::{AppError, AppResult};

/// Словарь распознавателя.
#[derive(Debug, Clone)]
pub struct Dict {
    /// Символы по номерам классов; `classes[0]` — «пусто» и не используется.
    classes: Vec<String>,
}

impl Dict {
    /// Разбирает текст словаря: один символ на строку, UTF-8.
    ///
    /// Последний перевод строки не порождает пустого символа — как у
    /// `readlines()` в PaddleOCR. Пустые строки **внутри** файла сохраняются:
    /// номер класса — это номер строки, и выбросить строку значило бы сдвинуть
    /// все символы после неё на один.
    pub fn parse(text: &str) -> Dict {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
            .collect();
        if lines.last().is_some_and(|last| last.is_empty()) {
            lines.pop();
        }
        let mut classes = Vec::with_capacity(lines.len() + 2);
        classes.push(String::new());
        classes.extend(lines);
        Dict { classes }
    }

    /// Символов в файле словаря.
    pub fn len(&self) -> usize {
        self.classes.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Сверяет словарь с числом классов модели и дописывает пробел, если
    /// модель его знает.
    pub fn fit_to(mut self, classes: usize, model: &str) -> AppResult<Dict> {
        let known = self.len();
        if classes == known + 2 {
            self.classes.push(" ".to_string());
            Ok(self)
        } else if classes == known + 1 {
            Ok(self)
        } else {
            Err(AppError::msg(format!(
                "{model}: у модели {classes} классов, а в словаре {known} символов. \
                 Словарь от другой модели — распознанный текст был бы набором чужих букв."
            )))
        }
    }

    pub fn symbol(&self, class: usize) -> Option<&str> {
        self.classes.get(class).map(String::as_str).filter(|_| class != 0)
    }

    /// Знает ли модель пробел — от этого зависит, как делить строку на слова.
    pub fn has_space(&self) -> bool {
        self.classes.last().is_some_and(|last| last == " ")
    }
}

/// Символ, выданный на определённом кадре.
#[derive(Debug, Clone, PartialEq)]
pub struct Glyph {
    pub text: String,
    /// Номер кадра — по нему символ находится вдоль строки.
    pub frame: usize,
    pub probability: f32,
}

/// Прочитанная строка.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub text: String,
    /// Средняя вероятность выданных символов; ноль — не выдано ничего.
    pub confidence: f32,
    pub glyphs: Vec<Glyph>,
    /// Кадров на всю ширину входа (вместе с добивкой).
    pub frames: usize,
}

/// Жадный разбор одной строки выхода: `frames × classes` значений подряд.
///
/// `probabilities` — уже вероятности. Логиты сюда не попадают: их отличает
/// [`softmax_if_needed`] до разбора.
pub fn greedy(probabilities: &[f32], frames: usize, classes: usize, dict: &Dict) -> Reading {
    let mut glyphs = Vec::new();
    let mut previous = usize::MAX;
    for frame in 0..frames {
        let row = &probabilities[frame * classes..(frame + 1) * classes];
        let (class, probability) = row
            .iter()
            .enumerate()
            .fold((0usize, f32::MIN), |best, (index, value)| {
                if *value > best.1 {
                    (index, *value)
                } else {
                    best
                }
            });
        if class != 0 && class != previous {
            if let Some(symbol) = dict.symbol(class) {
                glyphs.push(Glyph {
                    text: symbol.to_string(),
                    frame,
                    probability,
                });
            }
        }
        previous = class;
    }
    let confidence = if glyphs.is_empty() {
        0.0
    } else {
        glyphs.iter().map(|glyph| glyph.probability).sum::<f32>() / glyphs.len() as f32
    };
    Reading {
        text: glyphs.iter().map(|glyph| glyph.text.as_str()).collect(),
        confidence,
        glyphs,
        frames,
    }
}

/// Превращает логиты в вероятности, если это логиты.
///
/// Экспорт PaddleOCR кладёт softmax в граф, но пересобранные сообществом
/// модели бывают и без него. Отличить можно по самим числам: вероятность не
/// бывает отрицательной и больше единицы. Иначе уверенность строки вышла бы
/// числом вроде «14,2», и порог отсева по ней потерял бы смысл.
pub fn softmax_if_needed(values: &mut [f32], classes: usize) {
    if values.iter().all(|v| (-1e-4..=1.0 + 1e-4).contains(v)) {
        return;
    }
    for row in values.chunks_mut(classes) {
        let top = row.iter().copied().fold(f32::MIN, f32::max);
        let mut sum = 0.0;
        for value in row.iter_mut() {
            *value = (*value - top).exp();
            sum += *value;
        }
        for value in row.iter_mut() {
            *value /= sum.max(f32::MIN_POSITIVE);
        }
    }
}

/// Слово внутри строки: текст и доли ширины строки, которые оно занимает.
#[derive(Debug, Clone, PartialEq)]
pub struct WordSpan {
    pub text: String,
    pub start: f32,
    pub end: f32,
    pub confidence: f32,
}

/// Делит прочитанную строку на слова и находит их место вдоль строки.
///
/// CTC выравнивание **монотонно**: символ выдаётся на кадре, который лежит над
/// ним, и порядок кадров совпадает с порядком букв. Кадр `t` покрывает
/// `[t, t + 1) · (ширина входа / T)`. Поэтому у каждого символа есть своя
/// координата вдоль строки, а у слова — промежуток от первого символа до
/// последнего.
///
/// Это **оценка**, а не измерение: монотонность не делает выравнивание
/// метрическим, и края слов гуляют на доли символа. Невидимому текстовому
/// слою этого достаточно — слово дальше всё равно растягивается `Tz` до своей
/// рамки, — но искать здесь точность, которой нет по построению, не стоит.
///
/// `content` — ширина самой строки во входе, `padded` — ширина входа с
/// добивкой: кадры покрывают всё, а доли считаются от строки.
pub fn words(reading: &Reading, content: f32, padded: f32, has_space: bool) -> Vec<WordSpan> {
    if reading.glyphs.is_empty() || reading.frames == 0 || content <= 0.0 {
        return Vec::new();
    }
    let step = padded / reading.frames as f32;
    let centre = |glyph: &Glyph| (glyph.frame as f32 + 0.5) * step;

    // Шаг между соседними символами — отсюда полуширина буквы.
    let mut gaps: Vec<f32> = reading
        .glyphs
        .windows(2)
        .filter(|pair| pair[0].text != " " && pair[1].text != " ")
        .map(|pair| centre(&pair[1]) - centre(&pair[0]))
        .collect();
    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // Нижняя медиана, а не верхняя: промежутков между буквами в строке всегда
    // больше, чем между словами, и на коротком слове верхняя медиана попадала
    // бы как раз в межсловный разрыв — «аб в» читалось бы одним словом.
    let typical = gaps
        .get(gaps.len().saturating_sub(1) / 2)
        .copied()
        .unwrap_or(step * 2.0)
        .max(step);
    let half = typical / 2.0;

    // Группы символов: по пробелу, если модель его знает, иначе по разрыву.
    let mut groups: Vec<Vec<&Glyph>> = vec![Vec::new()];
    for (index, glyph) in reading.glyphs.iter().enumerate() {
        if has_space && glyph.text.trim().is_empty() {
            groups.push(Vec::new());
            continue;
        }
        if !has_space && index > 0 {
            let previous = &reading.glyphs[index - 1];
            if centre(glyph) - centre(previous) > typical * 1.8 {
                groups.push(Vec::new());
            }
        }
        groups.last_mut().expect("группа есть всегда").push(glyph);
    }

    groups
        .into_iter()
        .filter(|group| !group.is_empty())
        .map(|group| {
            let first = centre(group[0]) - half;
            let last = centre(group[group.len() - 1]) + half;
            WordSpan {
                text: group.iter().map(|glyph| glyph.text.as_str()).collect(),
                start: (first / content).clamp(0.0, 1.0),
                end: (last / content).clamp(0.0, 1.0),
                confidence: group.iter().map(|glyph| glyph.probability).sum::<f32>()
                    / group.len() as f32,
            }
        })
        .filter(|word| word.end > word.start)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict() -> Dict {
        Dict::parse("а\nб\nв\n")
    }

    /// Строка вероятностей: на каждом кадре уверенно один класс.
    fn frames(classes: usize, sequence: &[usize]) -> Vec<f32> {
        let mut out = vec![0.0; classes * sequence.len()];
        for (frame, class) in sequence.iter().enumerate() {
            for c in 0..classes {
                out[frame * classes + c] = if c == *class { 0.9 } else { 0.1 / (classes - 1) as f32 };
            }
        }
        out
    }

    #[test]
    fn the_trailing_newline_does_not_become_a_symbol() {
        assert_eq!(dict().len(), 3);
        // А пустая строка посреди файла — становится: иначе съедут номера.
        assert_eq!(Dict::parse("а\n\nб\n").len(), 3);
        assert_eq!(Dict::parse("а\r\nб\r\n").symbol(2), Some("б"));
    }

    #[test]
    fn the_class_count_decides_whether_there_is_a_space() {
        let with_space = dict().fit_to(5, "t").unwrap();
        assert!(with_space.has_space());
        assert_eq!(with_space.symbol(4), Some(" "));

        let without = dict().fit_to(4, "t").unwrap();
        assert!(!without.has_space());

        let error = dict().fit_to(90, "t").unwrap_err().to_string();
        assert!(error.contains("другой модели"), "{error}");
    }

    #[test]
    fn repeats_collapse_and_blanks_separate() {
        let dict = dict().fit_to(5, "t").unwrap();
        // «а а пусто а б б пусто пробел в» → «аа б в»? Нет: повтор кадра
        // схлопывается, пустота разделяет повтор на две буквы.
        let data = frames(5, &[1, 1, 0, 1, 2, 2, 0, 4, 3]);
        let reading = greedy(&data, 9, 5, &dict);
        assert_eq!(reading.text, "ааб в");
        assert_eq!(reading.glyphs[0].frame, 0);
        assert_eq!(reading.glyphs[1].frame, 3);
        assert!((reading.confidence - 0.9).abs() < 1e-5);
    }

    #[test]
    fn nothing_but_blanks_reads_as_nothing() {
        let dict = dict().fit_to(4, "t").unwrap();
        let reading = greedy(&frames(4, &[0, 0, 0]), 3, 4, &dict);
        assert_eq!(reading.text, "");
        assert_eq!(reading.confidence, 0.0);
    }

    #[test]
    fn logits_become_probabilities_and_probabilities_stay() {
        let mut logits = vec![2.0, 0.0, -1.0, 5.0, 5.0, 5.0];
        softmax_if_needed(&mut logits, 3);
        assert!((logits[..3].iter().sum::<f32>() - 1.0).abs() < 1e-5);
        assert!(logits[0] > logits[1]);
        assert!((logits[3] - 1.0 / 3.0).abs() < 1e-5);

        let mut probabilities = vec![0.7, 0.2, 0.1];
        softmax_if_needed(&mut probabilities, 3);
        assert_eq!(probabilities, vec![0.7, 0.2, 0.1]);
    }

    #[test]
    fn words_come_out_left_to_right_and_do_not_overlap() {
        // «аб в вб»: пробел — класс 4.
        let dict = dict().fit_to(5, "t").unwrap();
        let data = frames(5, &[1, 0, 2, 0, 4, 0, 3, 0, 4, 0, 3, 0, 2, 0, 0, 0]);
        let reading = greedy(&data, 16, 5, &dict);
        assert_eq!(reading.text, "аб в вб");

        // Строка занимает 120 точек из 160 входа.
        let spans = words(&reading, 120.0, 160.0, true);
        let texts: Vec<&str> = spans.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, vec!["аб", "в", "вб"]);
        for pair in spans.windows(2) {
            assert!(pair[0].end <= pair[1].start + 1e-3, "слова наехали: {spans:?}");
        }
        assert!(spans.iter().all(|w| w.start >= 0.0 && w.end <= 1.0));
    }

    #[test]
    fn without_a_space_class_words_split_on_wide_gaps() {
        let dict = dict().fit_to(4, "t").unwrap();
        // «аб» вплотную, затем широкий разрыв, затем «в».
        let data = frames(4, &[1, 0, 2, 0, 0, 0, 0, 0, 0, 3, 0, 0]);
        let reading = greedy(&data, 12, 4, &dict);
        let spans = words(&reading, 120.0, 120.0, false);
        let texts: Vec<&str> = spans.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, vec!["аб", "в"]);
    }
}
