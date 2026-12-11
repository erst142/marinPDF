//! Разбор потока содержимого на операторы — с байтовыми границами каждого.
//!
//! Правка существующего текста меняет **один** оператор показа и оставляет
//! остальной поток байт в байт. Для этого нужен разбор, который помнит, где
//! в потоке лежит каждый оператор вместе со своими операндами. `lopdf::Content`
//! этого не умеет, а оборот через него может потерять встроенные картинки (см.
//! [`super`]). Здесь разбор свой, по правилам лексики PDF (32000-1, 7.2–7.3), и
//! только для чтения: на выходе — операторы с операндами и их места.
//!
//! Встроенная картинка (`BI … ID <данные> EI`) становится одним оператором
//! `BI` без операндов: её двоичные данные разбирать незачем, важно лишь
//! перешагнуть их, не приняв байты картинки за операторы.

use std::ops::Range;

use crate::error::{AppError, AppResult};

/// Операнд оператора.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Number(f32),
    Name(Vec<u8>),
    /// Байты строки уже без экранирования: у литеральной — после разбора
    /// `\n`, `\(`, `\ddd`, у шестнадцатеричной — после пар цифр.
    String(Vec<u8>),
    Array(Vec<Operand>),
    Dict(Vec<(Vec<u8>, Operand)>),
    Bool(bool),
    Null,
}

impl Operand {
    pub fn number(&self) -> Option<f32> {
        match self {
            Operand::Number(value) => Some(*value),
            _ => None,
        }
    }
}

/// Оператор с операндами и местом в потоке: от первого операнда до конца
/// самого оператора.
#[derive(Debug, Clone, PartialEq)]
pub struct Op {
    pub operator: String,
    pub operands: Vec<Operand>,
    pub span: Range<usize>,
}

fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b'\0' | b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

fn is_delimiter(byte: u8) -> bool {
    matches!(byte, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_regular(byte: u8) -> bool {
    !is_whitespace(byte) && !is_delimiter(byte)
}

/// Лексема потока.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Operand(Operand),
    ArrayStart,
    ArrayEnd,
    DictStart,
    DictEnd,
    Keyword(Vec<u8>),
}

struct Lexer<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Lexer<'a> {
    fn error(&self, what: &str) -> AppError {
        AppError::msg(format!("Поток содержимого, байт {}: {what}", self.at))
    }

    fn skip_space(&mut self) {
        while self.at < self.bytes.len() {
            let byte = self.bytes[self.at];
            if is_whitespace(byte) {
                self.at += 1;
            } else if byte == b'%' {
                // Комментарий — до конца строки.
                while self.at < self.bytes.len() && !matches!(self.bytes[self.at], b'\r' | b'\n') {
                    self.at += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Следующая лексема и её начало. `None` — поток кончился.
    fn next(&mut self) -> AppResult<Option<(usize, Token)>> {
        self.skip_space();
        let start = self.at;
        let Some(&byte) = self.bytes.get(self.at) else {
            return Ok(None);
        };
        let token = match byte {
            b'(' => Token::Operand(Operand::String(self.literal()?)),
            b'<' if self.bytes.get(self.at + 1) == Some(&b'<') => {
                self.at += 2;
                Token::DictStart
            }
            b'<' => Token::Operand(Operand::String(self.hex()?)),
            b'>' if self.bytes.get(self.at + 1) == Some(&b'>') => {
                self.at += 2;
                Token::DictEnd
            }
            b'[' => {
                self.at += 1;
                Token::ArrayStart
            }
            b']' => {
                self.at += 1;
                Token::ArrayEnd
            }
            b'/' => Token::Operand(Operand::Name(self.name())),
            // Фигурные скобки бывают только в функциях PostScript; в потоке
            // страницы их считаем словом, чтобы не споткнуться.
            b'{' | b'}' | b')' | b'>' => {
                self.at += 1;
                Token::Keyword(vec![byte])
            }
            _ => {
                let word_start = self.at;
                while self.at < self.bytes.len() && is_regular(self.bytes[self.at]) {
                    self.at += 1;
                }
                let word = &self.bytes[word_start..self.at];
                match word {
                    b"true" => Token::Operand(Operand::Bool(true)),
                    b"false" => Token::Operand(Operand::Bool(false)),
                    b"null" => Token::Operand(Operand::Null),
                    _ => match number(word) {
                        Some(value) => Token::Operand(Operand::Number(value)),
                        None => Token::Keyword(word.to_vec()),
                    },
                }
            }
        };
        Ok(Some((start, token)))
    }

    /// Литеральная строка: вложенные скобки, экранирование, перенос строки
    /// после обратной черты.
    fn literal(&mut self) -> AppResult<Vec<u8>> {
        self.at += 1;
        let mut depth = 1usize;
        let mut out = Vec::new();
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return Err(self.error("строка ( … ) не закрыта"));
            };
            self.at += 1;
            match byte {
                b'(' => {
                    depth += 1;
                    out.push(byte);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(out);
                    }
                    out.push(byte);
                }
                b'\\' => {
                    let Some(&next) = self.bytes.get(self.at) else {
                        return Err(self.error("строка оборвана на обратной черте"));
                    };
                    self.at += 1;
                    match next {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'0'..=b'7' => {
                            let mut value = (next - b'0') as u32;
                            for _ in 0..2 {
                                match self.bytes.get(self.at) {
                                    Some(&digit @ b'0'..=b'7') => {
                                        value = value * 8 + (digit - b'0') as u32;
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(value as u8);
                        }
                        // Обратная черта перед концом строки — перенос, которого нет.
                        b'\r' => {
                            if self.bytes.get(self.at) == Some(&b'\n') {
                                self.at += 1;
                            }
                        }
                        b'\n' => {}
                        // `\(`, `\)`, `\\` и незнакомое — сам знак.
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
    }

    fn hex(&mut self) -> AppResult<Vec<u8>> {
        self.at += 1;
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return Err(self.error("строка < … > не закрыта"));
            };
            self.at += 1;
            if byte == b'>' {
                break;
            }
            if is_whitespace(byte) {
                continue;
            }
            let digit = (byte as char)
                .to_digit(16)
                .ok_or_else(|| self.error("в строке < … > не шестнадцатеричная цифра"))?
                as u8;
            match high.take() {
                Some(h) => out.push(h << 4 | digit),
                None => high = Some(digit),
            }
        }
        if let Some(h) = high {
            out.push(h << 4);
        }
        Ok(out)
    }

    fn name(&mut self) -> Vec<u8> {
        self.at += 1;
        let mut out = Vec::new();
        while self.at < self.bytes.len() && is_regular(self.bytes[self.at]) {
            let byte = self.bytes[self.at];
            if byte == b'#' {
                let hex = self.bytes.get(self.at + 1..self.at + 3);
                if let Some(value) = hex
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    out.push(value);
                    self.at += 3;
                    continue;
                }
            }
            out.push(byte);
            self.at += 1;
        }
        out
    }

    /// Перешагивает данные встроенной картинки: после `ID` и одного пробела —
    /// до `EI`, перед которым пробел, а после — пробел, разделитель или
    /// конец потока. Данные могут содержать любые байты, в том числе «EI»
    /// внутри; так же ищет конец и PDFium.
    fn skip_inline_image(&mut self) -> AppResult<()> {
        // `ID` — слово; за ним ровно один пробельный байт.
        loop {
            let Some((_, token)) = self.next()? else {
                return Err(self.error("встроенная картинка без ID"));
            };
            if token == Token::Keyword(b"ID".to_vec()) {
                break;
            }
        }
        self.at += 1;
        let data = self.at;
        let mut i = data;
        while i + 1 < self.bytes.len() {
            let before_ok = i == data || is_whitespace(self.bytes[i - 1]);
            let after = self.bytes.get(i + 2).copied();
            let after_ok = after.is_none_or(|b| is_whitespace(b) || is_delimiter(b));
            if before_ok && &self.bytes[i..i + 2] == b"EI" && after_ok {
                self.at = i + 2;
                return Ok(());
            }
            i += 1;
        }
        Err(self.error("встроенная картинка без EI"))
    }
}

/// Число PDF: `12`, `-3.5`, `.5`, `4.`. Экспоненты в PDF нет, поэтому
/// `1e5` — слово, а не число; остальное разбор `f32` принимает как есть.
fn number(word: &[u8]) -> Option<f32> {
    let text = std::str::from_utf8(word).ok()?;
    let body = text.strip_prefix(['+', '-']).unwrap_or(text);
    let digits = body.chars().filter(char::is_ascii_digit).count();
    let dots = body.chars().filter(|&c| c == '.').count();
    if digits == 0 || dots > 1 || digits + dots != body.len() {
        return None;
    }
    text.parse().ok()
}

/// Предел вложенности массивов и словарей в потоке содержимого.
///
/// Настоящие страницы вкладывают друг в друга считанные разы: массив в
/// словаре, словарь в массиве. Сотни уровней — это либо ошибка генератора,
/// либо попытка исчерпать стек: разбор идёт рекурсией, а переполнение стека
/// в Rust — это `abort`, а не паника, то есть приложение закрывается целиком
/// вместе с открытыми документами.
const MAX_NESTING: usize = 64;

/// Собирает операнд-массив или словарь из лексем.
fn compound(lexer: &mut Lexer, opening: Token, depth: usize) -> AppResult<Operand> {
    if depth > MAX_NESTING {
        return Err(lexer.error("слишком глубокая вложенность массива или словаря"));
    }
    let closing = if opening == Token::ArrayStart {
        Token::ArrayEnd
    } else {
        Token::DictEnd
    };
    let mut items = Vec::new();
    loop {
        let Some((_, token)) = lexer.next()? else {
            return Err(lexer.error("массив или словарь не закрыт"));
        };
        if token == closing {
            break;
        }
        items.push(match token {
            Token::Operand(operand) => operand,
            Token::ArrayStart | Token::DictStart => compound(lexer, token, depth + 1)?,
            // Слово внутри массива — испорченный поток; сохраним его именем,
            // чтобы разбор дошёл до конца.
            Token::Keyword(word) => Operand::Name(word),
            Token::ArrayEnd | Token::DictEnd => return Err(lexer.error("скобки массива и словаря перепутаны")),
        });
    }
    if closing == Token::ArrayEnd {
        return Ok(Operand::Array(items));
    }
    let mut pairs = Vec::new();
    let mut iter = items.into_iter();
    while let Some(key) = iter.next() {
        let Operand::Name(key) = key else {
            return Err(lexer.error("ключ словаря — не имя"));
        };
        pairs.push((key, iter.next().unwrap_or(Operand::Null)));
    }
    Ok(Operand::Dict(pairs))
}

/// Предел числа операторов в одном потоке содержимого.
///
/// Разбор собирает все операторы в список, и на файле в миллион операторов это
/// сотни мегабайт памяти — а толку от такого документа нет. Счётчик стоит
/// **до** добавления оператора в список: вредный файл не должен успеть
/// выделить память.
const MAX_CONTENT_OPS: usize = 1_000_000;

/// Разбирает поток на операторы.
pub fn parse_ops(bytes: &[u8]) -> AppResult<Vec<Op>> {
    let mut lexer = Lexer { bytes, at: 0 };
    let mut ops = Vec::new();
    let mut operands: Vec<Operand> = Vec::new();
    let mut first: Option<usize> = None;
    while let Some((start, token)) = lexer.next()? {
        first.get_or_insert(start);
        match token {
            Token::Operand(operand) => operands.push(operand),
            Token::ArrayStart | Token::DictStart => operands.push(compound(&mut lexer, token, 0)?),
            Token::ArrayEnd | Token::DictEnd => return Err(lexer.error("лишняя закрывающая скобка")),
            Token::Keyword(word) => {
                if word == b"BI" {
                    lexer.skip_inline_image()?;
                    operands.clear();
                }
                if ops.len() >= MAX_CONTENT_OPS {
                    return Err(lexer.error("слишком много операторов в потоке содержимого"));
                }
                ops.push(Op {
                    operator: String::from_utf8_lossy(&word).into_owned(),
                    operands: std::mem::take(&mut operands),
                    span: first.take().unwrap_or(start)..lexer.at,
                });
            }
        }
    }
    Ok(ops)
}

/// Просматривает поток оператор за оператором, не строя дерева.
///
/// [`parse_ops`] собирает **все** операторы целиком — это нужно там, где важно
/// место каждого из них. Здесь достаточно узнать, есть ли оператор показа
/// текста, и остановиться на первом: на странице с текстом это сэкономит
/// разбор остатка потока, а на странице-картинке поток и без того короткий.
///
/// `visit` получает имя оператора и его операнды; вернёт `true` — разбор
/// прекращается. Лексика та же, что у [`parse_ops`]: строки, комментарии и
/// данные встроенной картинки не принимаются за операторы.
pub fn scan_operators(
    bytes: &[u8],
    mut visit: impl FnMut(&str, &[Operand]) -> bool,
) -> AppResult<()> {
    let mut lexer = Lexer { bytes, at: 0 };
    let mut operands: Vec<Operand> = Vec::new();
    while let Some((_start, token)) = lexer.next()? {
        match token {
            Token::Operand(operand) => operands.push(operand),
            Token::ArrayStart | Token::DictStart => operands.push(compound(&mut lexer, token, 0)?),
            Token::ArrayEnd | Token::DictEnd => return Err(lexer.error("лишняя закрывающая скобка")),
            Token::Keyword(word) => {
                if word == b"BI" {
                    lexer.skip_inline_image()?;
                    operands.clear();
                }
                // Имя оператора — ASCII по спецификации, поэтому без
                // выделения памяти; у битого файла имя может оказаться
                // не-UTF-8, и тогда оно просто не узнается.
                let operator = std::str::from_utf8(&word).unwrap_or("");
                let stop = visit(operator, &operands);
                operands.clear();
                if stop {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// Строка в синтаксисе PDF: литеральная, если в ней только печатные знаки,
/// иначе шестнадцатеричная.
pub fn write_string(bytes: &[u8]) -> Vec<u8> {
    if bytes.iter().all(|b| (0x20..0x7F).contains(b)) {
        let mut out = vec![b'('];
        for &b in bytes {
            if matches!(b, b'(' | b')' | b'\\') {
                out.push(b'\\');
            }
            out.push(b);
        }
        out.push(b')');
        out
    } else {
        let mut out = vec![b'<'];
        for b in bytes {
            out.extend_from_slice(format!("{b:02X}").as_bytes());
        }
        out.push(b'>');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(ops: &[Op]) -> Vec<&str> {
        ops.iter().map(|op| op.operator.as_str()).collect()
    }

    /// Поток с миллионом операторов — не документ, а способ выесть память:
    /// разбор обязан остановиться, не добравшись до списка в гигабайт.
    #[test]
    fn a_million_operators_are_refused() {
        let mut page = Vec::with_capacity(2 * (MAX_CONTENT_OPS + 1));
        for _ in 0..=MAX_CONTENT_OPS {
            page.extend_from_slice(b"q ");
        }
        assert!(parse_ops(&page).is_err(), "поток должен быть отвергнут");
    }

    #[test]
    fn operators_keep_their_place_in_the_stream() {
        let page = b"q 1 0 0 1 72 700 cm\nBT /F1 12 Tf (Hello) Tj ET Q";
        let ops = parse_ops(page).unwrap();
        assert_eq!(names(&ops), ["q", "cm", "BT", "Tf", "Tj", "ET", "Q"]);
        let tj = &ops[4];
        assert_eq!(&page[tj.span.clone()], b"(Hello) Tj");
        assert_eq!(tj.operands, [Operand::String(b"Hello".to_vec())]);
        assert_eq!(&page[ops[1].span.clone()], b"1 0 0 1 72 700 cm");
    }

    #[test]
    fn literal_strings_unescape_and_nest() {
        let ops = parse_ops(br"(a\(b\) (c) \\ \101\n\
x) Tj").unwrap();
        assert_eq!(ops[0].operands, [Operand::String(b"a(b) (c) \\ A\nx".to_vec())]);
    }

    #[test]
    fn hex_strings_and_kerning_arrays() {
        let ops = parse_ops(b"[<0041 00 42> -250 (C)] TJ <4>Tj").unwrap();
        assert_eq!(
            ops[0].operands,
            [Operand::Array(vec![
                Operand::String(vec![0x00, 0x41, 0x00, 0x42]),
                Operand::Number(-250.0),
                Operand::String(b"C".to_vec()),
            ])]
        );
        // Нечётная последняя цифра — как будто за ней ноль.
        assert_eq!(ops[1].operands, [Operand::String(vec![0x40])]);
    }

    #[test]
    fn numbers_in_all_their_spellings() {
        for (word, value) in [("12", 12.0), ("-3.5", -3.5), (".5", 0.5), ("-.25", -0.25), ("4.", 4.0), ("+7", 7.0)] {
            assert_eq!(number(word.as_bytes()), Some(value), "{word}");
        }
        for word in ["Tj", "1.2.3", "-", "."] {
            assert_eq!(number(word.as_bytes()), None, "{word}");
        }
    }

    #[test]
    fn marked_content_with_a_dictionary_operand() {
        let page = b"/Span <</ActualText (x) /MCID 3>> BDC (y) Tj EMC";
        let ops = parse_ops(page).unwrap();
        assert_eq!(names(&ops), ["BDC", "Tj", "EMC"]);
        let Operand::Dict(pairs) = &ops[0].operands[1] else { panic!() };
        assert_eq!(pairs[1], (b"MCID".to_vec(), Operand::Number(3.0)));
    }

    /// Данные встроенной картинки — не операторы, даже если похожи.
    #[test]
    fn an_inline_image_is_stepped_over() {
        let page: &[u8] = b"q BI /W 2 /H 1 /CS /G ID \x00Tj EI Q (after) Tj";
        let ops = parse_ops(page).unwrap();
        assert_eq!(names(&ops), ["q", "BI", "Q", "Tj"]);
        assert_eq!(&page[ops[1].span.clone()], b"BI /W 2 /H 1 /CS /G ID \x00Tj EI");
    }

    #[test]
    fn comments_are_ignored_but_spans_stay_exact() {
        let page = b"% header\n(a) Tj % tail\n(b) Tj";
        let ops = parse_ops(page).unwrap();
        assert_eq!(&page[ops[1].span.clone()], b"(b) Tj");
    }

    #[test]
    fn broken_streams_are_errors_not_panics() {
        for page in [&b"(open Tj"[..], b"<414 Tj", b"[1 2 Tj", b"BI /W 1 ID xx", b"] Tj"] {
            assert!(parse_ops(page).is_err(), "{:?}", String::from_utf8_lossy(page));
        }
    }

    /// Поток из чужого файла может оказаться вложенным как угодно глубоко.
    ///
    /// Разбор идёт рекурсией, а переполнение стека в Rust — это `abort`, а не
    /// паника: приложение закрывается целиком вместе с открытыми документами.
    /// Поэтому глубина вложенности ограничена, и слишком глубокий поток
    /// отвергается обычной ошибкой.
    #[test]
    fn a_deeply_nested_array_is_refused() {
        let depth = 200;
        let mut page = vec![b'['; depth];
        page.extend(std::iter::repeat_n(b'1', depth));
        page.extend(std::iter::repeat_n(b']', depth));
        let error = parse_ops(&page).expect_err("глубокая вложенность должна быть отвергнута");
        assert!(
            error.to_string().contains("вложен"),
            "ошибка должна называть вложенность, а не что-то другое: {error}"
        );
    }

    /// Обычная страница вкладывает друг в друга считанные разы — и такой поток
    /// обязан разбираться как прежде.
    #[test]
    fn ordinary_nesting_still_parses() {
        let depth = 10;
        let mut page = vec![b'['; depth];
        page.extend(std::iter::repeat_n(b'1', depth));
        page.extend(std::iter::repeat_n(b']', depth));
        page.extend_from_slice(b" Tj");
        let ops = parse_ops(&page).unwrap();
        assert_eq!(names(&ops), ["Tj"]);
    }

    #[test]
    fn written_strings_read_back_the_same() {
        for bytes in [&b"plain"[..], b"with (parens) and \\", b"\x00\x41\xFF"] {
            let written = write_string(bytes);
            let mut page = written.clone();
            page.extend_from_slice(b" Tj");
            assert_eq!(parse_ops(&page).unwrap()[0].operands, [Operand::String(bytes.to_vec())]);
        }
    }
}
