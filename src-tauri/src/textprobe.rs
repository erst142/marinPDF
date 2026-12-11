//! Дешёвый признак «есть ли на странице текстовый слой».
//!
//! ## Зачем
//!
//! Признак «страница отсканирована» нужен интерфейсу (метка у эскиза) и
//! распознаванию (страницу с готовым текстом повторно не распознают). Раньше
//! он добывался из PDFium: движок открывался и обходился целиком, и с
//! каждой страницы извлекался весь текст. Стоимость `FPDFText_LoadPage`
//! пропорциональна числу **глифов**, а не страниц, поэтому на документе с
//! 2,5 млн символов открытие занимало 13 секунд — и ровно на этом месте.
//!
//! ## Как
//!
//! Текстовый слой — это операторы показа текста в потоке содержимого
//! (`Tj`, `TJ`, `'`, `"`). Достаточно разобрать поток страницы и посчитать,
//! сколько знаков этими операторами показано. Разбор лёгкий: страница-картинка
//! содержит сотни байт, а страница с текстом обрывается, едва наберётся нужное
//! число знаков.
//!
//! Порог в [`MIN_TEXT_CHARS`] повторяет прежнее правило движка («больше
//! восьми символов»): короткий текст — это обычно номер страницы поверх
//! скана, и такой страницу надо всё равно распознавать. Считается порог в
//! **знаках**, а не в байтах: у составного шрифта (`/Type0`) один знак
//! занимает два байта, и счёт байтов сдвинул бы границу вдвое.
//!
//! Текст может лежать не в самой странице, а в вызываемой форме
//! (`Do /Имя` → `/XObject` с `/Subtype /Form`). Поэтому формы обходятся
//! рекурсивно: иначе страница с текстом внутри формы была бы объявлена
//! сканом, а распознавание наложило бы второй слой поверх готового.
//!
//! ## Границы
//!
//! * `Unknown` — содержимое страницы не распаковалось (неизвестный фильтр)
//!   или обход ушёл за бюджет. Тогда про отсутствие текста сказать нельзя,
//!   и «сканом» такую страницу объявлять нельзя.
//! * Показ текста в режиме 3 (невидимый) считается текстом наравне с обычным:
//!   слой есть, и распознавать такую страницу незачем.
//! * Текст в примечаниях не обходится: примечание — не страница.
//! * Текст в узоре (`/Pattern`) не обходится: узор рисуется заливкой, а не
//!   вызовом `Do`. На практике такого текста не бывает.

use std::collections::HashSet;

use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::editor::{content, tokens};
use crate::pdfdoc;

/// Наличие текстового слоя на странице.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPresence {
    /// Текст показан — страницу распознавать не нужно.
    Present,
    /// Текста нет: страница — картинка.
    Absent,
    /// Определить не удалось.
    Unknown,
}

impl TextPresence {
    /// Текст точно есть.
    pub fn is_present(self) -> bool {
        matches!(self, TextPresence::Present)
    }

    /// Текста точно нет: страница — картинка.
    pub fn is_absent(self) -> bool {
        matches!(self, TextPresence::Absent)
    }
}

/// Глубина обхода вложенных форм.
const MAX_DEPTH: usize = 4;

/// Сколько байт содержимого форм можно распаковать на одну страницу.
const MAX_FORM_BYTES: usize = 8 * 1024 * 1024;

/// Сколько форм можно обойти на одну страницу.
const MAX_FORMS: usize = 64;

/// Сколько знаков должно быть показано, чтобы страница считалась текстовой.
///
/// Раньше тот же вопрос решался извлечением текста движком: страница считалась
/// текстовой, если в ней **больше восьми символов**. Порог сохранён, но
/// считается он в **знаках**, а не в байтах: у составного шрифта (`/Type0`)
/// один знак занимает два байта, и счёт байтов сдвинул бы порог вдвое — а с
/// простым шрифтом он завышал его вчетверо.
///
/// Порог важен и для метки «скан», и для распознавания: страница, где текстом
/// набрана лишь строка с номером («12»), — это всё ещё скан, и распознавать её
/// нужно. Без порога любой оператор показа текста считал бы страницу
/// текстовой, и распознавание её пропустило бы.
const MIN_TEXT_CHARS: usize = 9;

/// Признак «есть ли текст» для каждой страницы документа.
pub fn document_presence(doc: &Document, page_ids: &[ObjectId]) -> Vec<TextPresence> {
    page_ids
        .iter()
        .map(|page_id| page_presence(doc, *page_id))
        .collect()
}

/// Признак «есть ли текст» на одной странице.
pub fn page_presence(doc: &Document, page_id: ObjectId) -> TextPresence {
    let raw = match content::read_raw(doc, page_id) {
        Ok(raw) => raw,
        // Содержимое не распаковалось — сказать «текста нет» нельзя.
        Err(_) => return TextPresence::Unknown,
    };
    let resources = pdfdoc::effective_resources(doc, page_id);
    let mut probe = Probe::default();
    match probe.scan(doc, &resources, &raw.bytes, 0) {
        Some(true) => TextPresence::Present,
        Some(false) => TextPresence::Absent,
        None => TextPresence::Unknown,
    }
}

/// Оператор показа текста.
fn is_text_operator(operator: &str) -> bool {
    matches!(operator, "Tj" | "TJ" | "'" | "\"")
}

/// Сколько знаков показано оператором.
///
/// Ширина кода знака зависит от шрифта: у простого (`/Type1`, `/TrueType`)
/// знак занимает один байт, у составного (`/Type0`) — два.
fn shown_chars(operator: &str, operands: &[tokens::Operand], width: usize) -> usize {
    let text = match operator {
        // У `'` операнд один — сама строка; у `TJ` — массив кусков.
        "Tj" | "TJ" | "'" => operands.first(),
        // У `"` операнды: aw, ac, строка — строка последняя.
        "\"" => operands.last(),
        _ => None,
    };
    match text {
        Some(tokens::Operand::String(bytes)) => count_chars(bytes, width),
        // У `TJ` операнд — массив кусков строки.
        Some(tokens::Operand::Array(items)) => items
            .iter()
            .map(|item| match item {
                tokens::Operand::String(bytes) => code_count(bytes, width),
                _ => 0,
            })
            .sum(),
        _ => 0,
    }
}

/// Число знаков в строке: края обрезаются, как обрезал прежний движок.
fn count_chars(bytes: &[u8], width: usize) -> usize {
    let width = width.max(1);
    let body = strip_bom(bytes, width);
    if width > 1 {
        // У составного шрифта обрезка краёв по байтам разрезала бы код знака
        // пополам. Пробелы в краях текста — редкость, оставить их лучше, чем
        // испортить счёт.
        return body.len() / width;
    }
    let start = body
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(body.len());
    let end = body
        .iter()
        .rposition(|byte| !byte.is_ascii_whitespace())
        .map(|index| index + 1)
        .unwrap_or(start);
    body[start..end].len()
}

/// Число знаков в строке без обрезки краёв.
fn code_count(bytes: &[u8], width: usize) -> usize {
    let width = width.max(1);
    strip_bom(bytes, width).len() / width
}

/// Убирает метку порядка байтов — она не знак.
///
/// Метка встречается в строках, записанных в UTF-16: там каждый знак занимает
/// два байта, и без поправки первая буква стоила бы двух.
fn strip_bom<'a>(bytes: &'a [u8], width: usize) -> &'a [u8] {
    if width > 1 && bytes.starts_with(&[0xFE, 0xFF]) {
        &bytes[2..]
    } else {
        bytes
    }
}

/// Ширина знака в байтах для шрифта из ресурсов.
///
/// У составного шрифта (`/Type0`) код знака занимает два байта, у простого —
/// один. Если шрифт найти не удалось, берём один байт: тогда страница будет
/// посчитана «богаче» знаками, а лишний текст — не лишний скан.
fn font_width(doc: &Document, resources: &Dictionary, name: &[u8]) -> usize {
    let Some(fonts) = as_dict(doc, resources.get(b"Font").ok()) else {
        return 1;
    };
    let Some(font) = fonts.get(name).ok().and_then(|object| as_dict(doc, Some(object))) else {
        return 1;
    };
    let subtype = font
        .get(b"Subtype")
        .ok()
        .and_then(|object| object.as_name().ok());
    match subtype {
        Some(b"Type0") => 2,
        _ => 1,
    }
}

/// Словарь по ссылке или как есть — без копирования.
///
/// Копия словаря шрифтов на каждый показ текста стоила бы слишком дорого:
/// на странице с текстом показов тысячи.
fn as_dict<'a>(doc: &'a Document, object: Option<&'a Object>) -> Option<&'a Dictionary> {
    match object? {
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        Object::Dictionary(dictionary) => Some(dictionary),
        _ => None,
    }
}

/// Обход содержимого страницы и вызываемых ею форм.
#[derive(Default)]
struct Probe {
    /// Формы, уже просмотренные: форма вправе вызывать саму себя.
    visited: HashSet<ObjectId>,
    /// Сколько байт содержимого форм распаковано на этой странице.
    bytes: usize,
    /// Сколько форм обойдено.
    forms: usize,
}

impl Probe {
    /// Есть ли текст в содержимом и во всех вызываемых формах.
    ///
    /// `None` — обход не доведён до конца: бюджет исчерпан или содержимое формы
    /// не распаковалось. Тогда утверждать «текста нет» нельзя.
    fn scan(
        &mut self,
        doc: &Document,
        resources: &Dictionary,
        bytes: &[u8],
        depth: usize,
    ) -> Option<bool> {
        let mut forms: Vec<Vec<u8>> = Vec::new();
        let mut shown = 0usize;
        // Текущий шрифт: он определяет, сколько байт занимает один знак.
        let mut font: Option<Vec<u8>> = None;
        let mut width = 1usize;
        let parsed = tokens::scan_operators(bytes, |operator, operands| {
            // У `Tf` операнды: имя шрифта и кегль — имя первым.
            if operator == "Tf" {
                if let Some(tokens::Operand::Name(name)) = operands.first() {
                    if font.as_deref() != Some(name.as_slice()) {
                        width = font_width(doc, resources, name);
                        font = Some(name.clone());
                    }
                }
            }
            if is_text_operator(operator) {
                shown += shown_chars(operator, operands, width);
                // Хватит: дальше можно не смотреть — признак уже решён.
                return shown >= MIN_TEXT_CHARS;
            }
            if operator == "Do" {
                if let Some(tokens::Operand::Name(name)) = operands.first() {
                    forms.push(name.clone());
                }
            }
            false
        });
        if parsed.is_err() {
            // Поток не разобран — но текст в нём может быть.
            return None;
        }
        if shown >= MIN_TEXT_CHARS {
            return Some(true);
        }
        if forms.is_empty() {
            return Some(false);
        }
        if depth >= MAX_DEPTH {
            // Формы вложены слишком глубоко: не обойдём — не скажем.
            return None;
        }
        for name in &forms {
            if self.follow(doc, resources, name, depth)? {
                return Some(true);
            }
        }
        Some(false)
    }

    /// Обходит форму, вызванную оператором `Do`.
    ///
    /// `Some(true)` — в форме есть текст, `Some(false)` — нет,
    /// `None` — форму не удалось разобрать.
    fn follow(
        &mut self,
        doc: &Document,
        resources: &Dictionary,
        name: &[u8],
        depth: usize,
    ) -> Option<bool> {
        let Some(xobjects) = resources
            .get(b"XObject")
            .ok()
            .and_then(|object| resolve_dict(doc, object))
        else {
            // XObject'ов нет вовсе: ссылка в содержимом висячая, идти некуда.
            return Some(false);
        };
        let Some(target) = xobjects.get(name).ok() else {
            // Висячая ссылка на имя, которого нет в ресурсах.
            return Some(false);
        };
        let Object::Reference(id) = target else {
            return Some(false);
        };
        if !self.visited.insert(*id) {
            // Форма уже обойдена: иначе рекурсия не кончится никогда.
            return Some(false);
        }
        if self.forms >= MAX_FORMS {
            return None;
        }
        self.forms += 1;

        let object = doc.get_object(*id).ok()?;
        let Object::Stream(stream) = object else {
            return Some(false);
        };
        // Не форма — картинка: текста в ней нет.
        let subtype = stream
            .dict
            .get(b"Subtype")
            .ok()
            .and_then(|o| o.as_name().ok());
        if subtype != Some(b"Form") {
            return Some(false);
        }

        let (bytes, _warnings) = content::read_stream(doc, stream, "форма").ok()?;
        self.bytes += bytes.len();
        if self.bytes > MAX_FORM_BYTES {
            return None;
        }

        // Ресурсы формы — собственные; если их нет, берутся от страницы.
        let form_resources = stream
            .dict
            .get(b"Resources")
            .ok()
            .and_then(|object| resolve_dict(doc, object))
            .unwrap_or_else(|| resources.clone());
        self.scan(doc, &form_resources, &bytes, depth + 1)
    }
}

/// Разыменовывает объект до словаря, возвращая копию.
fn resolve_dict(doc: &Document, object: &Object) -> Option<Dictionary> {
    match object {
        Object::Dictionary(dictionary) => Some(dictionary.clone()),
        Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use lopdf::{dictionary, Stream};

    use super::*;

    /// Документ с одной страницей: содержимое и ресурсы задаются напрямую.
    fn one_page(content: &str, resources: Dictionary) -> Document {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => resources,
            "Contents" => content_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        doc
    }

    fn font_resources() -> Dictionary {
        dictionary! { "Font" => dictionary! { "F1" => dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" } } }
    }

    fn presence_of(doc: &Document) -> TextPresence {
        let pages = pdfdoc::page_ids(doc);
        page_presence(doc, pages[0])
    }

    #[test]
    fn page_with_text_showing_operator_counts_as_text() {
        let doc = one_page(
            "BT /F1 12 Tf 72 720 Td (A line of ordinary text) Tj ET",
            font_resources(),
        );
        assert_eq!(presence_of(&doc), TextPresence::Present);
    }

    #[test]
    fn page_with_image_only_counts_as_scan() {
        let doc = one_page("q 595 0 0 842 0 0 cm /Im0 Do Q", dictionary! {});
        assert_eq!(presence_of(&doc), TextPresence::Absent);
    }

    /// Короткий текст — это ещё не текстовый слой.
    ///
    /// Номер страницы, набранный поверх скана, не должен помечать страницу
    /// текстовой: иначе распознавание её пропустит, а человек останется с
    /// картинкой без текста.
    #[test]
    fn short_text_does_not_make_a_page_textual() {
        let doc = one_page("BT /F1 12 Tf 72 720 Td (12) Tj ET", font_resources());
        assert_eq!(presence_of(&doc), TextPresence::Absent);
    }

    /// Девяти знаков достаточно — ровно столько, сколько требовало прежнее
    /// правило движка («больше восьми символов»).
    ///
    /// Порог считается в знаках, а не в байтах: девять букв простого шрифта
    /// занимают девять байт, и счёт байтов объявил бы страницу сканом.
    #[test]
    fn nine_characters_make_a_page_textual() {
        let doc = one_page(
            "BT /F1 12 Tf 72 720 Td (123456789) Tj ET",
            font_resources(),
        );
        assert_eq!(presence_of(&doc), TextPresence::Present);
    }

    /// Восьми знаков недостаточно.
    #[test]
    fn eight_characters_are_not_a_text_layer() {
        let doc = one_page(
            "BT /F1 12 Tf 72 720 Td (12345678) Tj ET",
            font_resources(),
        );
        assert_eq!(presence_of(&doc), TextPresence::Absent);
    }

    /// Массив `TJ` — тоже показ текста.
    ///
    /// Текст, набранный с кернингом, идёт массивом: забыть его — значит
    /// объявить страницу без текста.
    #[test]
    fn text_array_showing_operator_counts_as_text() {
        let doc = one_page(
            "BT /F1 12 Tf 72 720 Td [(A line of) -20 (ordinary text)] TJ ET",
            font_resources(),
        );
        assert_eq!(presence_of(&doc), TextPresence::Present);
    }

    /// Оператор `'` (перевод строки и показ текста) тоже показывает текст.
    ///
    /// Раньше его операнды не читались, и страница, набранная целиком такими
    /// операторами, объявлялась сканом: распознавание клало бы второй слой
    /// поверх готового.
    #[test]
    fn quote_operator_shows_text() {
        let doc = one_page(
            "BT /F1 12 Tf 72 720 Td (A line of ordinary text) ' ET",
            font_resources(),
        );
        assert_eq!(presence_of(&doc), TextPresence::Present);
    }

    /// У составного шрифта один знак занимает два байта.
    ///
    /// Девять таких знаков — это текст, восемь — нет. Счёт байтов здесь
    /// ошибался бы: девять знаков занимают восемнадцать байт, а восемь —
    /// шестнадцать, и граница «больше восьми знаков» от них не отличается.
    #[test]
    fn two_byte_font_counts_characters_not_bytes() {
        let resources = dictionary! {
            "Font" => dictionary! {
                "F1" => dictionary! { "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "Test-Identity" }
            }
        };
        let nine = "BT /F1 12 Tf 72 720 Td <000100020003000400050006000700080009> Tj ET";
        assert_eq!(presence_of(&one_page(nine, resources.clone())), TextPresence::Present);

        let eight = "BT /F1 12 Tf 72 720 Td <00010002000300040005000600070008> Tj ET";
        assert_eq!(presence_of(&one_page(eight, resources)), TextPresence::Absent);
    }

    /// Текст внутри вызываемой формы — тоже текст страницы.
    ///
    /// Без обхода форм такая страница объявлялась бы сканом, и распознавание
    /// положило бы второй слой поверх готового.
    #[test]
    fn text_inside_a_form_is_found() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let form_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id } },
            },
            b"BT /F1 12 Tf 72 720 Td (A line of ordinary text) Tj ET".to_vec(),
        ));
        let content_id = doc.add_object(Stream::new(dictionary! {}, b"q /Fm0 Do Q".to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => form_id } },
            "Contents" => content_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);

        assert_eq!(presence_of(&doc), TextPresence::Present);
    }

    /// Строка, в которой встречается буква `T`, не должна приниматься за
    /// оператор показа текста: лексер PDF отличает строку от оператора.
    #[test]
    fn text_inside_a_string_is_not_an_operator() {
        let doc = one_page(
            "BT /F1 12 Tf (Tj) Tj (A line of ordinary text) Tj ET",
            font_resources(),
        );
        assert_eq!(presence_of(&doc), TextPresence::Present);
    }

    /// Форма, вызывающая саму себя, не должна зацикливать обход.
    #[test]
    fn self_referencing_form_ends() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let form_id = doc.new_object_id();
        doc.objects.insert(
            form_id,
            Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Form",
                    "BBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
                    "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => form_id } },
                },
                b"q /Fm0 Do Q".to_vec(),
            )),
        );
        let content_id = doc.add_object(Stream::new(dictionary! {}, b"q /Fm0 Do Q".to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => form_id } },
            "Contents" => content_id,
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);

        assert_eq!(presence_of(&doc), TextPresence::Absent);
    }
}
