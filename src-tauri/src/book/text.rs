//! Общее правило текста для разборов книги.
//!
//! Разборщики (HTML, FB2) получают текст узлами, а не абзацами, и узел
//! часто оказывается пустым — это перенос строки в исходнике. Собрать из
//! узлов абзац — значит договориться о пробелах: лишние убрать, нужные
//! оставить.
//!
//! Правила, принятые здесь:
//!
//! 1. Узел из одних пробелов — это разделитель между словами: он
//!    становится одним пробелом, если абзац уже не пуст и не кончается
//!    пробелом. В пустом абзаце он не нужен вовсе.
//! 2. Пробел в начале абзаца не нужен: абзац начинается с первого слова.
//!    Так же и после жёсткого переноса строки: следующий узел открывает
//!    новый абзац.
//! 3. Пробел на стыке двух узлов не удваивается.
//! 4. Края абзаца подрезаются один раз — при закрытии абзаца.
//!
//! Правило одно на оба разборщика: FB2 и HTML отличаются только тем, как
//! приходит текст. Если правило будет в двух местах, оно разъедется: сегодня
//! HTML терял пробелы вокруг встроенных тегов, а FB2 — вокруг `<emphasis>`.

use super::model::Run;

/// Набираемый абзац: прогоны текста с начертанием.
#[derive(Default)]
pub(crate) struct Text {
    runs: Vec<Run>,
}

impl Text {
    /// Пустой абзац.
    pub fn new() -> Self {
        Self::default()
    }

    /// Есть ли в абзаце хоть что-то.
    pub fn is_empty(&self) -> bool {
        self.runs.iter().all(|run| run.text.trim().is_empty())
    }

    /// Добавляет кусок текста с начертанием.
    ///
    /// Текст приходит уже без сущностей: их раскрыл разборщик.
    pub fn push(&mut self, text: &str, bold: bool, italic: bool) {
        if text.is_empty() {
            return;
        }
        // Узел из одних пробелов: текста в нём нет, но между словами он
        // значит разделитель.
        if is_only_spaces(text) {
            self.push_separator(bold, italic);
            return;
        }

        let mut cleaned = collapse_spaces(text);
        if cleaned.is_empty() {
            return;
        }
        // Пробел в начале абзаца и на стыке узлов — один, а не два.
        if self.is_empty() || self.ends_with_space() {
            cleaned = cleaned.strip_prefix(' ').unwrap_or(&cleaned).to_string();
        }
        if cleaned.is_empty() {
            return;
        }

        match self.runs.last_mut() {
            Some(last) if last.bold == bold && last.italic == italic => {
                last.text.push_str(&cleaned);
            }
            _ => self.runs.push(Run {
                text: cleaned,
                bold,
                italic,
            }),
        }
    }

    /// Подрезает края абзаца.
    ///
    /// Пустые прогоны — в том числе пробел-разделитель, оставшийся в
    /// хвосте, — убираются целиком: в книге не должно быть ни пустых
    /// прогонов, ни пробелов по краям абзаца.
    pub fn trim(&mut self) {
        while self.runs.last().is_some_and(|run| run.text.trim().is_empty()) {
            self.runs.pop();
        }
        while self.runs.first().is_some_and(|run| run.text.trim().is_empty()) {
            self.runs.remove(0);
        }
        if let Some(first) = self.runs.first_mut() {
            first.text = first.text.trim_start().to_string();
        }
        if let Some(last) = self.runs.last_mut() {
            last.text = last.text.trim_end().to_string();
        }
    }

    /// Забирает прогоны абзаца.
    pub fn take(&mut self) -> Vec<Run> {
        std::mem::take(&mut self.runs)
    }

    /// Текст абзаца целиком — одной строкой, без стилей.
    pub fn plain(&self) -> String {
        self.runs
            .iter()
            .map(|run| run.text.as_str())
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// Забирает текст абзаца целиком — одной строкой.
    pub fn take_text(&mut self) -> String {
        let text = self.plain();
        self.runs.clear();
        text
    }

    /// Разделитель между словами: один пробел.
    ///
    /// Стиль у пробела — текущий, а не тот, что у предыдущего слова: иначе
    /// подчёркнутое слово тянуло бы за собой пробел, а следующее слово
    /// было бы без подчёркивания.
    fn push_separator(&mut self, bold: bool, italic: bool) {
        // Разделитель нужен только между словами: в пустом абзаце и после
        // пробела он лишний.
        if self.is_empty() || self.ends_with_space() {
            return;
        }
        self.runs.push(Run {
            text: " ".to_string(),
            bold,
            italic,
        });
    }

    /// Кончается ли абзац пробелом.
    fn ends_with_space(&self) -> bool {
        self.runs
            .iter()
            .rev()
            .find(|run| !run.text.trim().is_empty())
            .is_some_and(|run| run.text.ends_with(' '))
    }
}

/// Обычный пробел, который можно схлопнуть. Неразрывный пробел (`U+00A0`) —
/// часть слова, его не трогаем.
fn is_plain_space(ch: char) -> bool {
    matches!(ch, ' ' | '\r' | '\n' | '\t' | '\u{0b}' | '\u{0c}')
}

/// Узел состоит только из пробелов?
fn is_only_spaces(text: &str) -> bool {
    text.chars().all(is_plain_space)
}

/// Схлопывает рядом стоящие пробелы в один, края сохраняет.
///
/// Пробел по краям — часть предложения: «слово <em>курсив</em> слово» без
/// него превратилось бы в «словокурсивслово».
fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        if is_plain_space(ch) {
            space = true;
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(ch);
    }
    if space {
        out.push(' ');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Текст абзаца одной строкой.
    fn joined(text: &Text) -> String {
        text.runs
            .iter()
            .map(|run| run.text.as_str())
            .collect::<String>()
    }

    /// Пробел между словами не теряется: `<strong>Первый</strong> <em>второй</em>`
    /// — это «Первый второй», а не «Первыйвторой».
    #[test]
    fn пробел_между_словами_не_теряется() {
        let mut text = Text::new();
        text.push("Первый", true, false);
        text.push(" ", false, false);
        text.push("второй", false, true);
        assert_eq!(joined(&text), "Первый второй");
    }

    /// Пробел в начале абзаца не нужен: он не часть первого слова.
    #[test]
    fn пробел_в_начале_абзаца_не_нужен() {
        let mut text = Text::new();
        text.push(" слово", false, false);
        assert_eq!(joined(&text), "слово");
    }

    /// Пробел на стыке двух узлов не удваивается.
    #[test]
    fn пробел_на_стыке_не_удваивается() {
        let mut text = Text::new();
        text.push("Текст ", false, false);
        text.push(" ещё", false, false);
        assert_eq!(joined(&text), "Текст ещё");
    }

    /// Перенос строки в исходнике между словами разделяет их, а не теряется.
    #[test]
    fn перенос_строки_между_словами_разделяет_их() {
        let mut text = Text::new();
        text.push("Текст", false, false);
        text.push("\n  ", false, false);
        text.push("ещё", false, false);
        assert_eq!(joined(&text), "Текст ещё");
    }

    /// Хвостовой пробел-разделитель не остаётся пустым прогоном.
    #[test]
    fn пустые_хвостовые_прогоны_убираются() {
        let mut text = Text::new();
        text.push("слово", true, false);
        text.push(" ", false, false);
        text.trim();
        assert_eq!(text.runs.len(), 1);
        assert_eq!(text.runs[0].text, "слово");
    }

    /// Пробел-разделитель несёт текущий стиль, а не стиль предыдущего слова.
    #[test]
    fn разделитель_носит_текущий_стиль() {
        let mut text = Text::new();
        text.push("слово", true, false);
        text.push(" ", false, false);
        assert_eq!(text.runs.len(), 2);
        assert!(!text.runs[1].bold);
        assert_eq!(text.runs[1].text, " ");
    }

    /// Абзац из одних пробелов пуст: в книге не должно быть пустых абзацев.
    #[test]
    fn абзац_из_одних_пробелов_пуст() {
        let mut text = Text::new();
        text.push(" ", false, false);
        text.push("\n", false, false);
        assert!(text.is_empty());
    }
}
