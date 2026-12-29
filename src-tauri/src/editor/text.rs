//! Правка существующего текста страницы.
//!
//! Текст в PDF — это не строки, а **показы**: операторы `Tj`, `TJ`, `'` и `"`,
//! каждый из которых рисует байты в шрифте, выбранном `Tf`, по матрице,
//! накопленной `Tm`, `Td` и `cm`. Здесь поток страницы проходится
//! интерпретатором текстового состояния ([`Scanner`]), и о каждом показе
//! становится известно: что в нём написано (через `/ToUnicode` или кодировку
//! шрифта), где он на странице и каким шрифтом, кеглем и цветом набран.
//!
//! ## Замена показа
//!
//! Правка меняет **один** оператор показа и оставляет остальной поток байт в
//! байт: разбор с границами операторов — [`super::tokens`], запись — через
//! транспорт [`super::content`]. Новый текст встаёт одним из двух способов:
//!
//! * **Тем же шрифтом** ([`EditMethod::SameFont`]), если документ может его
//!   закодировать: строка оператора просто заменяется. Внешний вид не
//!   меняется вовсе.
//! * **Своим шрифтом** ([`EditMethod::NewFont`]), если не может. Встроенный
//!   шрифт почти всегда подмножество — в нём только глифы, которые уже
//!   встретились, — и буквы, которой в документе не было, в нём нет. Тогда
//!   на месте показа: `Tf` нашего шрифта того же кегля, показ, `Tf` прежнего
//!   шрифта. Положение, цвет, трекинг, `Tz` и режим отрисовки наследуются из
//!   текстового состояния — у невидимого слоя распознавания (`Tr 3`) и новый
//!   текст останется невидимым. Внутри `BT … ET` нельзя `q`/`Q`, а `Tf` можно:
//!   это часть текстового состояния.
//!
//! В обоих случаях текст после правки в той же строке сдвигается на разницу
//! ширин — как в любом редакторе.
//!
//! ## Когда тем же шрифтом нельзя
//!
//! Кодировка `lopdf` для символа, которого нет в `/ToUnicode`, **молча
//! пропускает** его (`write_to_bytes` пишет предупреждение в журнал и идёт
//! дальше). Поэтому закодированное сверяется обратным чтением. Второе условие
//! — глиф есть в самом шрифте: у встроенного простого шрифта годятся только
//! коды, уже показанные этим шрифтом на странице (подмножество их точно
//! содержит), у Type0 — те, что есть в `/ToUnicode`.
//!
//! Шрифт без `/ToUnicode` у Type0 `lopdf` расшифровывает молча неверно — по
//! стандартной кодировке. Такой показ отдаётся как нередактируемый, а не с
//! мусором вместо текста.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;

use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Encoding, Object, ObjectId};
use serde::{Deserialize, Serialize};

use super::tokens::{self, Op, Operand};
use super::{content, flow, transform_rect, Matrix, PageSpace, ViewRect};
use crate::error::{AppError, AppResult};
use crate::ops::optimize::multiply;
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::textfont::{FontFamily, TextFont};

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Сдвиг в `TJ` больше этого (в тысячных кегля, вправо) читается как пробел
/// между словами — как у pdfminer и `lopdf::extract_text`.
const WORD_GAP: f32 = 200.0;

// ---------------------------------------------------------------------------
// Шрифты страницы
// ---------------------------------------------------------------------------

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(&Object::Null),
        other => other,
    }
}

fn dict<'a>(doc: &'a Document, object: &'a Object) -> Option<&'a Dictionary> {
    resolve(doc, object).as_dict().ok()
}

fn number(doc: &Document, object: &Object) -> Option<f32> {
    match resolve(doc, object) {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

/// Коды, за которыми нет глифа.
///
/// У составного шрифта (`Type0` с `Identity-H`) код в потоке — это `CID`, а
/// какой это глиф, говорит таблица «`CID` → `GID`». Нулевой `GID` — это
/// `.notdef`: пустой прямоугольник. Показать такой код нельзя, даже когда
/// `/ToUnicode` называет его пробелом: в текстовом слое пробел будет, а на
/// странице — рамка.
///
/// Так бывает в документах, где один знак отмечен в `/ToUnicode` дважды:
/// сперва нулевым кодом, потом настоящим. В одном из отчётов пробел был
/// кодом 0, и после правки заголовка между словами выходили рамки.
#[derive(Debug, Clone)]
pub(crate) struct Notdef {
    /// Коды, за которыми глифа нет.
    codes: HashSet<u32>,
    /// Сколько кодов покрывает таблица «`CID` → `GID`». Код за её концом —
    /// тоже `.notdef`.
    limit: u32,
}

impl Default for Notdef {
    fn default() -> Self {
        Notdef {
            codes: HashSet::new(),
            limit: u32::MAX,
        }
    }
}

impl Notdef {
    /// Код без глифа?
    pub(crate) fn contains(&self, code: u32) -> bool {
        self.codes.contains(&code) || code >= self.limit
    }
}

/// Таблица «`CID` → `GID`» потомка составного шрифта.
fn notdef_codes(doc: &Document, descendant: &Dictionary) -> Notdef {
    let mut out = Notdef::default();
    match descendant.get(b"CIDToGIDMap") {
        Ok(Object::Name(name)) if name.as_slice() == b"Identity" => {
            // Номер глифа равен номеру кода: нулевой код и есть `.notdef`.
            out.codes.insert(0);
        }
        Ok(Object::Reference(id)) => {
            let Some(data) = doc
                .get_object(*id)
                .ok()
                .and_then(|object| object.as_stream().ok())
                .and_then(|stream| stream.decompressed_content().ok())
            else {
                return out;
            };
            out.limit = (data.len() / 2) as u32;
            for cid in 0..out.limit {
                let at = cid as usize * 2;
                let gid = u16::from_be_bytes([data[at], data[at + 1]]);
                if gid == 0 {
                    out.codes.insert(cid);
                }
            }
        }
        _ => {
            // Таблицы нет: по спецификации номер глифа равен номеру кода.
            out.codes.insert(0);
        }
    }
    out
}

/// Что нужно знать о шрифте, чтобы читать и мерить его показы.
pub(crate) struct FontInfo<'a> {
    pub(crate) base_font: String,
    /// Байтов на код: 1 у простого шрифта, 2 у Type0 с `Identity`.
    pub(crate) code_len: usize,
    /// Кодировку удалось понять: Type0 — только `Identity` с `/ToUnicode`.
    encoding: Option<Encoding<'a>>,
    /// Ширины в тысячных кегля по кодам.
    widths: HashMap<u32, f32>,
    default_width: f32,
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
    embedded: bool,
    /// Type0 с `/ToUnicode`: код, найденный в таблице, — глиф подмножества.
    unicode_map: bool,
    /// Коды без глифа: показать их нельзя.
    pub(crate) notdef: Notdef,
}

impl<'a> FontInfo<'a> {
    pub(crate) fn load(doc: &'a Document, font: &'a Dictionary) -> FontInfo<'a> {
        let name_of = |key: &[u8]| {
            font.get(key)
                .ok()
                .and_then(|o| resolve(doc, o).as_name().ok())
                .map(|n| String::from_utf8_lossy(n).to_string())
        };
        let subtype = name_of(b"Subtype").unwrap_or_default();
        let base_font = name_of(b"BaseFont").unwrap_or_default();
        let has_to_unicode = font.has(b"ToUnicode");

        // Метка подмножества «ABCDEF+» человеку ни о чём не говорит.
        let short = match base_font.split_once('+') {
            Some((tag, name)) if tag.len() == 6 => Some(name.to_string()),
            _ => None,
        };
        let mut info = FontInfo {
            base_font: short.unwrap_or(base_font),
            code_len: 1,
            encoding: None,
            widths: HashMap::new(),
            default_width: 500.0,
            ascent: 800.0,
            descent: -200.0,
            embedded: false,
            unicode_map: false,
            notdef: Notdef::default(),
        };

        let descriptor_owner: &Dictionary = if subtype == "Type0" {
            let encoding = name_of(b"Encoding").unwrap_or_default();
            let identity = matches!(encoding.as_str(), "Identity-H");
            let descendant = font
                .get(b"DescendantFonts")
                .ok()
                .and_then(|o| resolve(doc, o).as_array().ok())
                .and_then(|a| a.first())
                .and_then(|o| dict(doc, o));
            info.code_len = 2;
            if identity && has_to_unicode {
                info.encoding = font.get_font_encoding(doc).ok();
                info.unicode_map = true;
            }
            match descendant {
                Some(cid) => {
                    info.default_width = cid.get(b"DW").ok().and_then(|o| number(doc, o)).unwrap_or(1000.0);
                    if let Some(w) = cid.get(b"W").ok().and_then(|o| resolve(doc, o).as_array().ok()) {
                        read_cid_widths(doc, w, &mut info.widths);
                    }
                    // Коды без глифа: по ним нельзя писать текст.
                    info.notdef = notdef_codes(doc, cid);
                    cid
                }
                None => font,
            }
        } else {
            info.encoding = font.get_font_encoding(doc).ok();
            let first = font.get(b"FirstChar").ok().and_then(|o| number(doc, o)).unwrap_or(0.0) as u32;
            // Type3 меряет глифы в своём пространстве: ширины — через
            // `/FontMatrix`, обычно это те же тысячные.
            let scale = if subtype == "Type3" {
                font.get(b"FontMatrix")
                    .ok()
                    .and_then(|o| resolve(doc, o).as_array().ok())
                    .and_then(|m| m.first())
                    .and_then(|o| number(doc, o))
                    .map(|a| a * 1000.0)
                    .unwrap_or(1.0)
            } else {
                1.0
            };
            if let Some(widths) = font.get(b"Widths").ok().and_then(|o| resolve(doc, o).as_array().ok()) {
                for (offset, w) in widths.iter().enumerate() {
                    if let Some(w) = number(doc, w) {
                        info.widths.insert(first + offset as u32, w * scale);
                    }
                }
            }
            font
        };

        if let Some(descriptor) = descriptor_owner.get(b"FontDescriptor").ok().and_then(|o| dict(doc, o)) {
            if let Some(a) = descriptor.get(b"Ascent").ok().and_then(|o| number(doc, o)).filter(|a| *a > 0.0) {
                info.ascent = a;
            }
            if let Some(d) = descriptor.get(b"Descent").ok().and_then(|o| number(doc, o)).filter(|d| *d < 0.0) {
                info.descent = d;
            }
            if let Some(missing) = descriptor.get(b"MissingWidth").ok().and_then(|o| number(doc, o)) {
                if subtype != "Type0" {
                    info.default_width = missing;
                }
            }
            info.embedded = [&b"FontFile"[..], b"FontFile2", b"FontFile3"]
                .iter()
                .any(|key| descriptor.has(key));
        }

        // У базового шрифта без `/Widths` ширины знает просмотрщик, а мы
        // берём их у метрически совместимого системного: Arial для Helvetica,
        // Times New Roman для Times.
        if subtype != "Type0" && info.widths.is_empty() {
            if let Some(encoding) = &info.encoding {
                let metrics = TextFont::load(FontFamily::parse(&info.base_font));
                for code in 32u32..=255 {
                    if let Ok(text) = encoding.bytes_to_string(&[code as u8]) {
                        if !text.is_empty() && text != "\u{FFFD}" {
                            info.widths.insert(code, metrics.width(&text, 1000.0));
                        }
                    }
                }
            }
        }
        info
    }

    pub(crate) fn codes(&self, bytes: &[u8]) -> Vec<u32> {
        bytes
            .chunks(self.code_len)
            .map(|chunk| chunk.iter().fold(0u32, |acc, b| acc << 8 | *b as u32))
            .collect()
    }

    pub(crate) fn width(&self, code: u32) -> f32 {
        self.widths.get(&code).copied().unwrap_or(self.default_width)
    }

    /// Ширины по кодам и ширина по умолчанию — для тех, кто строит из шрифта
    /// собственную, уже не привязанную к документу структуру (см.
    /// `ops::fontkeep`): `FontInfo` держит заимствование на словарь шрифта, а
    /// запись правки в этот момент меняет документ.
    pub(crate) fn widths(&self) -> &HashMap<u32, f32> {
        &self.widths
    }

    pub(crate) fn default_width(&self) -> f32 {
        self.default_width
    }

    /// Встроен ли файл шрифта в документ: у подмножества годятся только те
    /// коды, что в нём есть, у базового — любые из кодировки.
    pub(crate) fn is_embedded(&self) -> bool {
        self.embedded
    }

    /// Шрифт прочитан целиком: кодировку и ширины удалось понять.
    pub(crate) fn is_readable(&self) -> bool {
        self.encoding.is_some()
    }

    /// Кодировка шрифта: её `FontInfo` уже собрал, второй раз собирать не
    /// надо — словарь шрифта разбирается один раз.
    pub(crate) fn encoding(&self) -> Option<&Encoding<'a>> {
        self.encoding.as_ref()
    }

    /// Текст байтов показа; `None`, если шрифт прочесть нельзя.
    ///
    /// Однобайтовая кодировка `lopdf` код, которого нет в таблице, молча
    /// пропускает: текст вышел бы короче нарисованного. Поэтому букв не
    /// может быть меньше, чем кодов (лигатура «fi» даёт две буквы на код, но
    /// не меньше одной).
    pub(crate) fn decode(&self, bytes: &[u8]) -> Option<String> {
        let text = self.encoding.as_ref()?.bytes_to_string(bytes).ok()?;
        let complete = self.code_len != 1 || text.chars().count() >= bytes.len();
        (complete && !text.contains('\u{FFFD}')).then_some(text)
    }
}

/// `/W` потомка Type0: `c [w1 w2 …]` или `c_first c_last w`.
fn read_cid_widths(doc: &Document, array: &[Object], out: &mut HashMap<u32, f32>) {
    let mut i = 0;
    while i < array.len() {
        let Some(first) = number(doc, &array[i]) else { break };
        match array.get(i + 1).map(|o| resolve(doc, o)) {
            Some(Object::Array(widths)) => {
                let start = first as u32;
                for (offset, w) in widths.iter().enumerate() {
                    if let Some(w) = number(doc, w) {
                        // Код может быть любым числом: сложение без проверки
                        // переполнялось на испорченном файле.
                        out.insert(start.saturating_add(offset as u32), w);
                    }
                }
                i += 2;
            }
            Some(_) => {
                let (Some(last), Some(w)) = (
                    array.get(i + 1).and_then(|o| number(doc, o)),
                    array.get(i + 2).and_then(|o| number(doc, o)),
                ) else {
                    break;
                };
                // Диапазон шире полумиллиона кодов — испорченный файл.
                let start = first as u32;
                let end = (last as u32).min(start.saturating_add(65_535));
                for code in start..=end {
                    out.insert(code, w);
                }
                i += 3;
            }
            None => break,
        }
    }
}

// ---------------------------------------------------------------------------
// Интерпретатор
// ---------------------------------------------------------------------------

/// Графическое и текстовое состояние: сохраняется `q`, восстанавливается `Q`.
#[derive(Debug, Clone)]
struct State {
    ctm: Matrix,
    fill: Option<[f32; 3]>,
    /// Операторы, которыми задан нынешний цвет заливки: пространство
    /// (`cs`) и значение (`sc`, `scn`, `g`, `rg`, `k`) — номерами в потоке.
    /// По ним цвет возвращается после строки, перекрашенной правкой: тем же
    /// оператором, в том же пространстве, а не приближением в RGB.
    fill_space: Option<usize>,
    fill_value: Option<usize>,
    char_spacing: f32,
    word_spacing: f32,
    /// `Tz` долями: 1.0 — без сжатия.
    horizontal: f32,
    leading: f32,
    font: Option<Vec<u8>>,
    size: f32,
    rise: f32,
    /// Режим отрисовки `Tr`: 3 и 7 — текст невидим.
    render: i64,
}

impl Default for State {
    fn default() -> State {
        State {
            ctm: IDENTITY,
            fill: Some([0.0, 0.0, 0.0]),
            fill_space: None,
            fill_value: None,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal: 1.0,
            leading: 0.0,
            font: None,
            size: 0.0,
            rise: 0.0,
            render: 0,
        }
    }
}

/// Один код показа: где начинается и что значит.
#[derive(Debug, Clone)]
pub(crate) struct Code {
    /// Перо в начале кода — в пространстве текста, от начала показа.
    pub(crate) pen: f32,
    /// На сколько код сдвигает перо: ширина глифа, `Tc` и `Tw`, всё с `Tz`.
    pub(crate) advance: f32,
    /// Текст кода; `None` — шрифт не прочесть.
    pub(crate) text: Option<String>,
    /// Перед кодом стоит пробел: в файле его нет, он приходит разрывом `TJ`.
    ///
    /// Пробела в файле нет у слов, написанных набором без пробельного знака:
    /// LaTeX и многие драйверы печати ставят слова промежутками `TJ`. Разрыв
    /// такой — и пробел, и кернинг, — и по величине он не отличается от
    /// соседнего: в выключенной по ширине строке TeX сжимает пробелы до 0,22
    /// кегля, а кегль шрифта — это и есть мера пробела. Поэтому пробелом
    /// считается *отрицательный* сдвиг `TJ` — тот, что раздвигает знаки, а не
    /// сдвигает их друг к другу.
    pub(crate) space_before: bool,
}

/// Один показ текста на странице.
#[derive(Debug, Clone)]
pub(crate) struct Show {
    pub(crate) op: usize,
    pub(crate) span: Range<usize>,
    pub(crate) operator: String,
    pub(crate) font: Vec<u8>,
    /// `ObjectId` словаря шрифта из `/Resources → /Font`. `None` — шрифт лежит
    /// в ресурсах страницы прямо словарём, а не ссылкой: тогда на него нельзя
    /// сослаться из другого места и правка идёт своим шрифтом.
    pub(crate) font_object: Option<ObjectId>,
    pub(crate) size: f32,
    pub(crate) rise: f32,
    /// `None` — шрифт не прочесть.
    pub(crate) text: Option<String>,
    pub(crate) bytes: Vec<u8>,
    /// Рамка в пространстве страницы PDF.
    pub(crate) bbox: Option<Rect>,
    /// Матрица `Tm × CTM` в начале показа: по ней видно настоящий кегль.
    pub(crate) matrix: Matrix,
    pub(crate) fill: Option<[f32; 3]>,
    /// Номера операторов, задавших цвет заливки показа; пусто — цвет по
    /// умолчанию, чёрный в `DeviceGray`.
    pub(crate) fill_ops: Vec<usize>,
    /// Невидимый текст (`Tr 3`): слой распознавания поверх картинки или
    /// напечатанного. `Tr 7` тоже ничего не рисует, но его глифы — обтравка
    /// для того, что нарисуют после `ET`: снять такой показ значит изменить
    /// картинку, а не только текстовый слой.
    pub(crate) invisible: bool,
    /// Горизонтальный `Tz` на момент показа.
    pub(crate) horizontal: f32,
    /// `Tc` и `Tw` на момент показа: по ним мерится новый текст.
    pub(crate) char_spacing: f32,
    pub(crate) word_spacing: f32,
    /// На сколько показ сдвинул перо — в пространстве текста.
    pub(crate) advance: f32,
    /// Коды по порядку потока.
    pub(crate) codes: Vec<Code>,
    /// Показ начинается там, где кончился предыдущий: между ними не было ни
    /// `BT`, ни `Td`/`TD`/`Tm`/`T*`, ни перехода строки `'`/`"`. Сдвиг такого
    /// показа переходит на следующий — по этому признаку и считается, кому
    /// после правки нужна поправка, а кто сдвинется сам.
    pub(crate) chained: bool,
}

fn translate(tx: f32, ty: f32) -> Matrix {
    [1.0, 0.0, 0.0, 1.0, tx, ty]
}

fn matrix_of(operands: &[Operand]) -> Option<Matrix> {
    let values: Vec<f32> = operands.iter().filter_map(Operand::number).collect();
    (values.len() == 6).then(|| [values[0], values[1], values[2], values[3], values[4], values[5]])
}

fn colour(operands: &[Operand]) -> Option<[f32; 3]> {
    let values: Vec<f32> = operands.iter().filter_map(Operand::number).collect();
    match values.as_slice() {
        [g] => Some([*g, *g, *g]),
        [r, g, b] => Some([*r, *g, *b]),
        [c, m, y, k] => Some([(1.0 - c) * (1.0 - k), (1.0 - m) * (1.0 - k), (1.0 - y) * (1.0 - k)]),
        _ => None,
    }
}

/// Предел глубины стека графического состояния.
///
/// Настоящий документ не вкладывает `q` глубже десятка: глубина в десятки
/// тысяч — это либо ошибка генератора, либо попытка набить память. Состояние
/// копируется на каждый `q`, и без предела их набегает сколько угодно. При
/// переполнении разбор прерывается ошибкой, а не копит состояние до конца
/// потока.
const MAX_GSTATE_DEPTH: usize = 64;

/// Проходит поток страницы и собирает показы текста.
pub(crate) struct Scanner<'a> {
    doc: &'a Document,
    fonts_dict: Option<&'a Dictionary>,
    pub(crate) fonts: HashMap<Vec<u8>, FontInfo<'a>>,
    state: State,
    stack: Vec<State>,
    tm: Matrix,
    tlm: Matrix,
    /// Следующий показ продолжит перо предыдущего.
    chained: bool,
    pub(crate) shows: Vec<Show>,
}

impl<'a> Scanner<'a> {
    fn new(doc: &'a Document, resources: &'a Dictionary) -> Scanner<'a> {
        Scanner {
            doc,
            fonts_dict: resources.get(b"Font").ok().and_then(|o| dict(doc, o)),
            fonts: HashMap::new(),
            state: State::default(),
            stack: Vec::new(),
            tm: IDENTITY,
            tlm: IDENTITY,
            chained: false,
            shows: Vec::new(),
        }
    }

    /// `ObjectId` словаря шрифта по имени ресурса.
    fn font_object(&self, name: &[u8]) -> Option<ObjectId> {
        match self.fonts_dict?.get(name).ok()? {
            Object::Reference(id) => Some(*id),
            _ => None,
        }
    }

    fn font(&mut self, name: &[u8]) -> Option<&FontInfo<'a>> {
        if !self.fonts.contains_key(name) {
            let font = self.fonts_dict?.get(name).ok().and_then(|o| dict(self.doc, o))?;
            let info = FontInfo::load(self.doc, font);
            self.fonts.insert(name.to_vec(), info);
        }
        self.fonts.get(name)
    }

    fn next_line(&mut self, tx: f32, ty: f32) {
        self.tlm = multiply(translate(tx, ty), self.tlm);
        self.tm = self.tlm;
        self.chained = false;
    }

    fn run(&mut self, ops: &[Op]) -> AppResult<()> {
        for (index, op) in ops.iter().enumerate() {
            let operands = &op.operands;
            let num = |i: usize| operands.get(i).and_then(Operand::number);
            match op.operator.as_str() {
                "q" => {
                    if self.stack.len() >= MAX_GSTATE_DEPTH {
                        return Err(AppError::msg(
                            "слишком глубокая вложенность графического состояния",
                        ));
                    }
                    self.stack.push(self.state.clone());
                }
                "Q" => {
                    if let Some(saved) = self.stack.pop() {
                        self.state = saved;
                    }
                }
                "cm" => {
                    if let Some(m) = matrix_of(operands) {
                        self.state.ctm = multiply(m, self.state.ctm);
                    }
                }
                "g" | "rg" | "k" => {
                    self.state.fill = colour(operands);
                    self.state.fill_space = None;
                    self.state.fill_value = Some(index);
                }
                "sc" | "scn" => {
                    self.state.fill = colour(operands);
                    self.state.fill_value = Some(index);
                }
                "cs" => {
                    self.state.fill = Some([0.0, 0.0, 0.0]);
                    self.state.fill_space = Some(index);
                    self.state.fill_value = None;
                }
                "BT" => {
                    self.tm = IDENTITY;
                    self.tlm = IDENTITY;
                    self.chained = false;
                }
                "Tf" => {
                    if let (Some(Operand::Name(name)), Some(size)) = (operands.first(), num(1)) {
                        self.state.font = Some(name.clone());
                        self.state.size = size;
                    }
                }
                "Tc" => self.state.char_spacing = num(0).unwrap_or(0.0),
                "Tw" => self.state.word_spacing = num(0).unwrap_or(0.0),
                "Tz" => self.state.horizontal = num(0).unwrap_or(100.0) / 100.0,
                "TL" => self.state.leading = num(0).unwrap_or(0.0),
                "Ts" => self.state.rise = num(0).unwrap_or(0.0),
                "Tr" => self.state.render = num(0).unwrap_or(0.0) as i64,
                "Td" => self.next_line(num(0).unwrap_or(0.0), num(1).unwrap_or(0.0)),
                "TD" => {
                    let ty = num(1).unwrap_or(0.0);
                    self.state.leading = -ty;
                    self.next_line(num(0).unwrap_or(0.0), ty);
                }
                "Tm" => {
                    if let Some(m) = matrix_of(operands) {
                        self.tm = m;
                        self.tlm = m;
                    }
                    self.chained = false;
                }
                "T*" => self.next_line(0.0, -self.state.leading),
                "Tj" | "TJ" => self.show(index, op, operands.first()),
                "'" => {
                    self.next_line(0.0, -self.state.leading);
                    self.show(index, op, operands.first());
                }
                "\"" => {
                    self.state.word_spacing = num(0).unwrap_or(self.state.word_spacing);
                    self.state.char_spacing = num(1).unwrap_or(self.state.char_spacing);
                    self.next_line(0.0, -self.state.leading);
                    self.show(index, op, operands.get(2));
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn show(&mut self, index: usize, op: &Op, operand: Option<&Operand>) {
        let Some(name) = self.state.font.clone() else { return };
        let font_object = self.font_object(&name);
        let state = self.state.clone();
        let start = multiply(self.tm, state.ctm);
        // Части показа: строки и сдвиги `TJ`.
        let parts: Vec<&Operand> = match operand {
            Some(Operand::Array(items)) => items.iter().collect(),
            Some(other) => vec![other],
            None => Vec::new(),
        };
        let chained = std::mem::replace(&mut self.chained, true);
        let Some(font) = self.font(&name) else { return };

        let mut pen = 0.0f32;
        let mut text = Some(String::new());
        let mut bytes = Vec::new();
        let mut bbox: Option<Rect> = None;
        let mut codes = Vec::new();
        // Пробел, поставленный перед следующей строкой показа: в файле его
        // нет, в тексте показа он есть — и знать это надо каждому коду.
        let mut pending_space = false;
        for part in parts {
            match part {
                Operand::Number(adjust) => {
                    pen -= adjust / 1000.0 * state.size * state.horizontal;
                    if *adjust < -WORD_GAP {
                        if let Some(text) = text.as_mut().filter(|t| !t.ends_with(' ') && !t.is_empty()) {
                            text.push(' ');
                            pending_space = true;
                        }
                    }
                }
                Operand::String(chunk) => {
                    bytes.extend_from_slice(chunk);
                    let decoded = font.decode(chunk);
                    text = match (text.take(), decoded) {
                        (Some(mut t), Some(decoded)) => {
                            t.push_str(&decoded);
                            Some(t)
                        }
                        _ => None,
                    };
                    let mut first = true;
                    for (code, raw) in font.codes(chunk).into_iter().zip(chunk.chunks(font.code_len)) {
                        let w0 = font.width(code) / 1000.0;
                        let advance = w0 * state.size * state.horizontal;
                        let glyph = Rect::new(
                            pen,
                            state.rise + font.descent / 1000.0 * state.size,
                            pen + advance,
                            state.rise + font.ascent / 1000.0 * state.size,
                        );
                        let on_page = transform_rect(start, glyph);
                        bbox = Some(match bbox {
                            Some(b) => Rect::new(b.x0.min(on_page.x0), b.y0.min(on_page.y0), b.x1.max(on_page.x1), b.y1.max(on_page.y1)),
                            None => on_page,
                        });
                        // `Tw` — только у однобайтового кода 32 (9.3.3).
                        let word = if font.code_len == 1 && code == 32 { state.word_spacing } else { 0.0 };
                        let step = (w0 * state.size + state.char_spacing + word) * state.horizontal;
                        codes.push(Code {
                            pen,
                            advance: step,
                            text: font.decode(raw),
                            space_before: first && pending_space,
                        });
                        first = false;
                        pen += step;
                    }
                    pending_space = false;
                }
                _ => {}
            }
        }
        self.tm = multiply(translate(pen, 0.0), self.tm);
        // `TJ` из одних сдвигов ничего не рисует: показом он не считается,
        // иначе номера показов зависели бы от пустых операторов.
        if bytes.is_empty() {
            return;
        }
        self.shows.push(Show {
            op: index,
            span: op.span.clone(),
            operator: op.operator.clone(),
            font: name,
            font_object,
            size: state.size,
            rise: state.rise,
            text,
            bytes,
            bbox,
            matrix: start,
            fill: state.fill,
            fill_ops: state.fill_space.into_iter().chain(state.fill_value).collect(),
            invisible: state.render == 3,
            horizontal: state.horizontal,
            char_spacing: state.char_spacing,
            word_spacing: state.word_spacing,
            advance: pen,
            codes,
            chained,
        });
    }
}

// ---------------------------------------------------------------------------
// Показы для интерфейса
// ---------------------------------------------------------------------------

/// Показ текста — то, что можно выделить и заменить.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRun {
    /// Номер показа на странице, по порядку потока.
    pub index: u32,
    /// Текст показа. Пустой, если шрифт прочесть нельзя.
    pub text: String,
    pub rect: Option<ViewRect>,
    /// Имя шрифта без метки подмножества.
    pub font: String,
    /// Кегль на бумаге: `Tf` с учётом масштаба матриц.
    pub font_size: f32,
    pub color: Option<String>,
    /// Шрифт прочитан — показ можно заменить.
    pub editable: bool,
    pub embedded: bool,
}

/// Поток страницы, его операторы и показы — всё, что нужно для правки.
pub(crate) struct PageText<'a> {
    pub(crate) raw: Vec<u8>,
    pub(crate) ops: Vec<Op>,
    pub(crate) scanner: Scanner<'a>,
}

pub(crate) fn page_text<'a>(doc: &'a Document, page_id: ObjectId, resources: &'a Dictionary) -> AppResult<PageText<'a>> {
    let raw = content::read_raw(doc, page_id)?.bytes;
    let ops = tokens::parse_ops(&raw)?;
    let mut scanner = Scanner::new(doc, resources);
    scanner.run(&ops)?;
    Ok(PageText { raw, ops, scanner })
}

pub(crate) fn hex(rgb: [f32; 3]) -> String {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb[0]), byte(rgb[1]), byte(rgb[2]))
}

/// Показы текста на странице.
pub fn text_runs(doc: &Document, page_id: ObjectId) -> AppResult<Vec<TextRun>> {
    let resources = pdfdoc::effective_resources(doc, page_id);
    let page = page_text(doc, page_id, &resources)?;
    let space = PageSpace::of(doc, page_id);
    Ok(page
        .scanner
        .shows
        .iter()
        .enumerate()
        .map(|(index, show)| {
            let font = page.scanner.fonts.get(&show.font);
            let m = show.matrix;
            TextRun {
                index: index as u32,
                text: show.text.clone().unwrap_or_default(),
                rect: show.bbox.map(|b| space.view_of_pdf(b)),
                font: font.map(|f| f.base_font.clone()).unwrap_or_default(),
                font_size: show.size * (m[2] * m[2] + m[3] * m[3]).sqrt(),
                color: show.fill.map(hex),
                editable: show.text.is_some(),
                embedded: font.is_some_and(|f| f.embedded),
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Замена
// ---------------------------------------------------------------------------

/// Чем встал новый текст.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum EditMethod {
    /// Шрифтом документа: заменена только строка оператора.
    SameFont,
    /// Своим шрифтом: в документе нет нужных глифов.
    NewFont,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEdit {
    pub page: u32,
    /// Номер показа из [`text_runs`].
    pub index: u32,
    /// Текст показа, который видел человек: если страница с тех пор
    /// изменилась, правка не применяется.
    pub expected: String,
    pub text: String,
    /// Шрифт на случай, когда шрифтом документа не выйдет. По умолчанию —
    /// обобщённая гарнитура по имени шрифта документа.
    #[serde(default)]
    pub font_family: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextEditReport {
    pub outcome: OpOutcome,
    pub method: EditMethod,
    /// Сколько копий того же текста заменено вместе с показом.
    pub copies: u32,
    /// Сколько невидимых фрагментов слоя распознавания снято из-под него.
    pub removed: u32,
}

/// Итог замены.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Replaced {
    /// Чем встал новый текст в самом показе.
    pub method: EditMethod,
    pub copies: u32,
    pub removed: u32,
}

/// Что сделать с показом.
pub(crate) enum Plan {
    /// Новый текст тем же шрифтом — коды готовы.
    Same(Vec<u8>),
    /// Новый текст своим шрифтом этой гарнитуры.
    Own(String),
    /// Снять: невидимый фрагмент со старым текстом.
    Erase,
}

/// Показ, который заменяется, и всё, что для этого нужно знать.
pub(crate) struct Target {
    pub(crate) primary: bool,
    pub(crate) span: Range<usize>,
    pub(crate) operator: String,
    pub(crate) operands: Vec<Operand>,
    pub(crate) font: Vec<u8>,
    pub(crate) size: f32,
    pub(crate) rise: f32,
    pub(crate) horizontal: f32,
    pub(crate) advance: f32,
    pub(crate) plan: Plan,
}

/// Рамки перекрываются больше чем на половину меньшей из двух.
///
/// Так выглядят копии одной строки: «ложный полужирный» — та же строка
/// второй раз со сдвигом на долю пункта, невидимый слой распознавания поверх
/// напечатанного. Соседние строки площади не делят.
pub(crate) fn coincide(a: Rect, b: Rect) -> bool {
    let area = |r: Rect| (r.width() * r.height()).max(0.0);
    let common = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0) * (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    let smaller = area(a).min(area(b));
    smaller > 0.0 && common / smaller > 0.5
}

/// Коды нового текста в шрифте документа — если он их может нарисовать.
pub(crate) fn encode_same(font: &FontInfo, text: &str, seen: &HashSet<u32>) -> Option<Vec<u8>> {
    let encoding = font.encoding.as_ref()?;
    let bytes = encoding.string_to_bytes(text);
    // Символ, которого нет в таблице, `lopdf` молча пропускает.
    if font.decode(&bytes).as_deref() != Some(text) {
        return None;
    }
    // Код без глифа — это `.notdef`, рамка вместо буквы. Такой код в шрифт
    // страницы писать нельзя: пробел, отмеченный в `/ToUnicode` нулевым
    // кодом, нарисовался бы пустым прямоугольником.
    if font.code_len == 2 && font.codes(&bytes).iter().any(|code| font.notdef.contains(*code)) {
        return None;
    }
    if font.embedded && !font.unicode_map && !font.codes(&bytes).iter().all(|c| seen.contains(c)) {
        return None;
    }
    Some(bytes)
}

pub(crate) fn number_bytes(value: f32) -> Vec<u8> {
    let text = format!("{value:.4}");
    text.trim_end_matches('0').trim_end_matches('.').as_bytes().to_vec()
}

/// Замена тем же шрифтом: только строка оператора. То, что двигало строку,
/// остаётся: `'` и `"` переходят на следующую строку, `"` ещё и ставит
/// интервалы.
pub(crate) fn same_font(target: &Target, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if target.operator == "\"" {
        for operand in target.operands.iter().take(2) {
            out.extend(number_bytes(operand.number().unwrap_or(0.0)));
            out.push(b' ');
        }
    }
    out.extend(tokens::write_string(bytes));
    out.push(b' ');
    out.extend_from_slice(match target.operator.as_str() {
        "'" | "\"" => target.operator.as_bytes(),
        _ => &b"Tj"[..],
    });
    out
}

/// Замена своим шрифтом: `Tf` нашего шрифта, показ, `Tf` прежнего.
pub(crate) fn own_font(target: &Target, font: &TextFont, resource: &str, text: &str, size: f32) -> AppResult<Vec<u8>> {
    let spacing = |i: usize| Object::Real(target.operands.get(i).and_then(Operand::number).unwrap_or(0.0));
    let mut ops: Vec<Operation> = Vec::new();
    if target.operator == "\"" {
        ops.push(Operation::new("Tw", vec![spacing(0)]));
        ops.push(Operation::new("Tc", vec![spacing(1)]));
    }
    if target.operator == "'" || target.operator == "\"" {
        ops.push(Operation::new("T*", vec![]));
    }
    ops.push(Operation::new("Tf", vec![Object::Name(resource.as_bytes().to_vec()), Object::Real(size)]));
    let shown = font.show(text, size);
    let touched_rise = shown.iter().any(|op| op.operator == "Ts");
    ops.extend(shown);
    // `show` возвращает подъём к нулю, а у показа был свой.
    if touched_rise && target.rise != 0.0 {
        ops.push(Operation::new("Ts", vec![Object::Real(target.rise)]));
    }
    ops.push(Operation::new("Tf", vec![Object::Name(target.font.clone()), Object::Real(target.size)]));
    Content { operations: ops }.encode().map_err(AppError::Pdf)
}

/// Снять показ: ничего не нарисовать, но сдвинуть перо, как сдвигал он, —
/// иначе следующие показы того же `BT` съедут. `TJ` из одного числа двигает
/// на `−n/1000 · Tfs · Th` (9.4.3); `'` и `"` сохраняют переход строки.
pub(crate) fn erase(target: &Target) -> Vec<u8> {
    let mut out = Vec::new();
    if target.operator == "\"" {
        for (operand, operator) in target.operands.iter().take(2).zip(["Tw", "Tc"]) {
            out.extend(number_bytes(operand.number().unwrap_or(0.0)));
            out.push(b' ');
            out.extend_from_slice(operator.as_bytes());
            out.push(b' ');
        }
    }
    if target.operator == "'" || target.operator == "\"" {
        out.extend_from_slice(b"T* ");
    }
    let scale = target.size * target.horizontal;
    if scale.abs() > 1e-6 && target.advance.abs() > 1e-6 {
        out.push(b'[');
        out.extend(number_bytes(-target.advance / scale * 1000.0));
        out.extend_from_slice(b"] TJ");
    }
    out
}

/// Заменяет текст показа — и его копий.
///
/// Копия — показ, чья рамка перекрывает рамку показа больше чем на половину
/// меньшей из двух, **и** у которого тот же текст или который невидим.
/// Документы рисуют строку дважды: «ложный полужирный» — тем же текстом со
/// сдвигом, слой распознавания — невидимым текстом поверх напечатанного, и у
/// него текст почти никогда не совпадает с печатным: ошибки распознавания,
/// другая разбивка на показы. Оставь копию — и старый текст виден из-под
/// нового или находится поиском.
///
/// Копия с тем же текстом получает новый текст. Невидимый фрагмент со своим
/// текстом снимается: слово на строку не ложится, а новый видимый текст и
/// так находится поиском. Приём из printcraft, но с условием: перекрытая
/// видимая чужая надпись — водяной знак поперёк строки — остаётся на месте.
pub fn replace_run(doc: &mut Document, page_id: ObjectId, edit: &TextEdit) -> AppResult<Replaced> {
    let resources = pdfdoc::effective_resources(doc, page_id);
    // Сначала всё, что нужно знать о странице, — потом правка документа.
    let (raw, mut targets) = {
        let page = page_text(doc, page_id, &resources)?;
        let shows = &page.scanner.shows;
        let show = shows.get(edit.index as usize).ok_or_else(|| {
            AppError::msg(format!("Показа текста №{} на странице нет", edit.index))
        })?;
        let current = show.text.as_deref().ok_or_else(|| {
            AppError::msg("Шрифт этого текста не прочесть — заменить его нельзя")
        })?;
        if current != edit.expected {
            return Err(AppError::msg(
                "Текст на странице уже другой — обновите страницу и повторите правку",
            ));
        }
        let overlaps = |other: &Show| matches!((show.bbox, other.bbox), (Some(a), Some(b)) if coincide(a, b));

        let mut targets = Vec::new();
        for (index, other) in shows.iter().enumerate() {
            let primary = index == edit.index as usize;
            let same = other.text.as_deref() == Some(current);
            if !primary && !(overlaps(other) && (same || other.invisible)) {
                continue;
            }
            let font = page.scanner.fonts.get(&other.font).ok_or_else(|| AppError::msg("Шрифт показа не найден"))?;
            let plan = if primary || same {
                let seen: HashSet<u32> = shows
                    .iter()
                    .filter(|s| s.font == other.font)
                    .flat_map(|s| font.codes(&s.bytes))
                    .collect();
                match encode_same(font, &edit.text, &seen) {
                    Some(bytes) => Plan::Same(bytes),
                    None => Plan::Own(edit.font_family.clone().unwrap_or_else(|| font.base_font.clone())),
                }
            } else {
                Plan::Erase
            };
            targets.push(Target {
                primary,
                span: other.span.clone(),
                operator: other.operator.clone(),
                operands: page.ops[other.op].operands.clone(),
                font: other.font.clone(),
                size: other.size,
                rise: other.rise,
                horizontal: other.horizontal,
                advance: other.advance,
                plan,
            });
        }
        (page.raw.clone(), targets)
    };

    // Свой шрифт — один на все копии и только если понадобился.
    let mut own: Option<(TextFont, String)> = None;
    let family = targets.iter().find_map(|t| match &t.plan {
        Plan::Own(family) => Some(family.clone()),
        _ => None,
    });
    if let Some(family) = family {
        let mut font = flow::font_for(&family, &edit.text);
        font.prepare(&edit.text);
        let font_id = font.install(doc)?;
        let name = pdfdoc::free_resource_name(doc, page_id, "Font", "MPED");
        pdfdoc::add_page_resource(doc, page_id, "Font", &name, font_id)?;
        own = Some((font, name));
    }

    // С конца потока к началу: замена не сдвигает границ тех, что раньше.
    targets.sort_by_key(|t| std::cmp::Reverse(t.span.start));
    let mut updated = raw;
    let mut method = EditMethod::SameFont;
    let (mut copies, mut removed) = (0u32, 0u32);
    for target in &targets {
        let replacement = match (&target.plan, &own) {
            (Plan::Same(bytes), _) => same_font(target, bytes),
            (Plan::Own(_), Some((font, name))) => {
                if target.primary {
                    method = EditMethod::NewFont;
                }
                own_font(target, font, name, &edit.text, target.size)?
            }
            (Plan::Own(_), None) => return Err(AppError::msg("Внутренняя ошибка: свой шрифт не поставлен")),
            (Plan::Erase, _) => {
                removed += 1;
                erase(target)
            }
        };
        if !target.primary && !matches!(target.plan, Plan::Erase) {
            copies += 1;
        }
        updated.splice(target.span.clone(), replacement).for_each(drop);
    }
    // Своя запись обязана разбираться тем же разбором, что и чужая.
    tokens::parse_ops(&updated)?;
    content::replace_page_content(doc, page_id, updated)?;
    Ok(Replaced { method, copies, removed })
}

// ---------------------------------------------------------------------------
// Файловые обёртки для команд
// ---------------------------------------------------------------------------

pub fn list(source: &SourceRef, page: u32) -> AppResult<Vec<TextRun>> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, page)?;
    text_runs(&doc, page_id)
}

pub fn replace(source: &SourceRef, edit: &TextEdit, output: &Path) -> AppResult<TextEditReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_id = super::page_id(&doc, edit.page)?;
    let replaced = replace_run(&mut doc, page_id, edit)?;
    let total = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, total, timer.ms());
    if replaced.method == EditMethod::NewFont {
        outcome = outcome.note(
            "Шрифт документа не содержит нужных букв — текст набран похожим системным шрифтом",
        );
    }
    if replaced.copies > 0 {
        outcome = outcome.note(format!(
            "Та же строка была нарисована ещё раз поверх себя — заменено копий: {}",
            replaced.copies
        ));
    }
    if replaced.removed > 0 {
        outcome = outcome.note(format!(
            "Из-под строки снят невидимый слой распознавания со старым текстом — фрагментов: {}",
            replaced.removed
        ));
    }
    Ok(TextEditReport {
        outcome,
        method: replaced.method,
        copies: replaced.copies,
        removed: replaced.removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    /// Страница A4 с одним шрифтом `F1` и заданным потоком.
    fn document(font: Dictionary, page: &[u8]) -> (Document, ObjectId) {
        document_with(|doc| doc.add_object(font), page)
    }

    /// То же, но шрифт ставится в документ сам — со всеми своими объектами.
    fn document_with(install: impl FnOnce(&mut Document) -> ObjectId, page: &[u8]) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let font_id = install(&mut doc);
        let content = doc.add_object(Stream::new(dictionary! {}, page.to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Contents" => Object::Reference(content),
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => Object::Reference(font_id) } },
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![Object::Reference(page_id)], "Count" => 1 }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => Object::Reference(pages_id) });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, page_id)
    }

    /// Helvetica с явными ширинами — настоящими, но только у букв, которые
    /// встречаются в тестах. У остальных ширина нулевая, и рамка показа из
    /// них выродилась бы в линию.
    fn helvetica() -> Dictionary {
        let mut widths = vec![Object::Integer(0); 96];
        for (c, w) in [
            (b' ', 278), (b'H', 722), (b'I', 278), (b'P', 667), (b'W', 944), (b'a', 556), (b'd', 556), (b'e', 556),
            (b'i', 222), (b'l', 222), (b'n', 556), (b'o', 556), (b'r', 333), (b't', 278), (b'v', 500),
        ] {
            widths[(c - 32) as usize] = Object::Integer(w);
        }
        dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding", "FirstChar" => 32, "Widths" => widths,
        }
    }

    fn page_bytes(doc: &Document, page: ObjectId) -> Vec<u8> {
        content::read_raw(doc, page).unwrap().bytes
    }

    /// Пробел между словами приходит разрывом `TJ`: знака пробела в файле
    /// нет, и код после разрыва должен знать, что перед ним слово начинается.
    ///
    /// Разрыв в 30 тысячных — кернинг, в 250 — пробел: величина у них
    /// общая, и отличает их только знак: отрицательный сдвиг раздвигает
    /// знаки, положительный сдвигает их друг к другу.
    #[test]
    fn a_word_gap_marks_the_code_that_follows_it() {
        let (doc, page_id) = document(helvetica(), b"BT /F1 10 Tf [(He) -30 (llo) -250 (World)] TJ ET");
        let resources = pdfdoc::effective_resources(&doc, page_id);
        let page = page_text(&doc, page_id, &resources).unwrap();
        let show = &page.scanner.shows[0];
        assert_eq!(show.text.as_deref(), Some("Hello World"));
        let spaces: Vec<bool> = show.codes.iter().map(|code| code.space_before).collect();
        // Десять кодов: «He», «llo», «World». Пробел — только перед «W».
        assert_eq!(
            spaces,
            vec![false, false, false, false, false, true, false, false, false, false],
        );
    }

    /// Стек графического состояния не должен расти без предела: файл с
    /// тысячами `q` без единого `Q` — не документ, а способ выесть память.
    #[test]
    fn a_deeply_nested_graphics_state_is_refused() {
        let mut page = Vec::with_capacity(2 * 10_000);
        for _ in 0..10_000 {
            page.extend_from_slice(b"q ");
        }
        let (doc, page_id) = document(helvetica(), &page);
        assert!(
            text_runs(&doc, page_id).is_err(),
            "вложенность графического состояния должна быть ограничена"
        );
    }

    fn edit(index: u32, expected: &str, text: &str) -> TextEdit {
        TextEdit {
            page: 1,
            index,
            expected: expected.into(),
            text: text.into(),
            font_family: None,
        }
    }

    #[test]
    fn a_show_is_found_with_its_text_place_and_size() {
        let (doc, page) = document(helvetica(), b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET");
        let runs = text_runs(&doc, page).unwrap();
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run.text, "Hello");
        assert_eq!(run.font, "Helvetica");
        assert!(run.editable && !run.embedded);
        // Ширина «Hello»: 722 + 556 + 222 + 222 + 556 = 2278 тысячных кегля.
        let rect = run.rect.unwrap();
        assert!((rect.left - 72.0).abs() < 1e-3);
        assert!((rect.width - 2.278 * 12.0).abs() < 1e-3, "{rect:?}");
        // Верх рамки — подъём 0,8 кегля над базовой линией 700.
        assert!((rect.top - (842.0 - 700.0 - 9.6)).abs() < 1e-3, "{rect:?}");
        assert_eq!(run.font_size, 12.0);
        assert_eq!(run.color.as_deref(), Some("#000000"));
    }

    #[test]
    fn matrices_scale_the_place_and_the_size() {
        let (doc, page) = document(helvetica(), b"q 2 0 0 2 0 0 cm 1 0 0 rg BT /F1 10 Tf 1 0 0 1 10 10 Tm (H) Tj ET Q");
        let run = &text_runs(&doc, page).unwrap()[0];
        assert_eq!(run.font_size, 20.0);
        assert!((run.rect.unwrap().left - 20.0).abs() < 1e-3);
        assert_eq!(run.color.as_deref(), Some("#ff0000"));
    }

    #[test]
    fn kerning_shifts_the_pen_and_a_wide_gap_reads_as_a_space() {
        let (doc, page) = document(helvetica(), b"BT /F1 10 Tf [(He) -30 (llo) -500 (World)] TJ (d) Tj ET");
        let runs = text_runs(&doc, page).unwrap();
        assert_eq!(runs[0].text, "Hello World");
        // Ширина «HelloWorld» плюс сдвиги 30 и 500 тысячных.
        let world: f32 = [944.0, 556.0, 333.0, 222.0, 556.0].iter().sum();
        let expected = (2278.0 + world + 530.0) / 1000.0 * 10.0;
        assert!((runs[0].rect.unwrap().width - expected).abs() < 1e-2, "{:?}", runs[0].rect);
        // Следующий показ начинается там, где кончился первый.
        let second = runs[1].rect.unwrap();
        assert!((second.left - expected).abs() < 1e-2, "{second:?}");
    }

    #[test]
    fn quote_operators_move_to_the_next_line() {
        let (doc, page) = document(helvetica(), b"BT /F1 10 Tf 14 TL 72 700 Td (H) Tj (e) ' 2 1 (l) \" ET");
        let runs = text_runs(&doc, page).unwrap();
        let tops: Vec<f32> = runs.iter().map(|r| r.rect.unwrap().top).collect();
        assert!((tops[1] - tops[0] - 14.0).abs() < 1e-3 && (tops[2] - tops[1] - 14.0).abs() < 1e-3, "{tops:?}");
        assert_eq!(runs[2].text, "l");
    }

    #[test]
    fn a_text_the_font_can_encode_replaces_only_the_string() {
        let page: &[u8] = b"BT /F1 12 Tf 72 700 Td (Hello) Tj ( World) Tj ET q BI /W 1 /H 1 /CS /G ID \x00 EI Q";
        let (mut doc, page_id) = document(helvetica(), page);
        let method = replace_run(&mut doc, page_id, &edit(0, "Hello", "World")).unwrap().method;
        assert_eq!(method, EditMethod::SameFont);
        let after = page_bytes(&doc, page_id);
        assert_eq!(after, b"BT /F1 12 Tf 72 700 Td (World) Tj ( World) Tj ET q BI /W 1 /H 1 /CS /G ID \x00 EI Q");
    }

    #[test]
    fn a_letter_the_font_lacks_switches_to_our_font_and_back() {
        let (mut doc, page_id) = document(helvetica(), b"BT /F1 12 Tf 72 700 Td (Hello) Tj (World) Tj ET");
        let method = replace_run(&mut doc, page_id, &edit(0, "Hello", "Привет")).unwrap().method;
        assert_eq!(method, EditMethod::NewFont);
        let ops = tokens::parse_ops(&page_bytes(&doc, page_id)).unwrap();
        let names: Vec<&str> = ops.iter().map(|op| op.operator.as_str()).collect();
        // Наш `Tf`, показ, прежний `Tf` — и следующий показ на своём шрифте.
        let fonts: Vec<&Operand> = ops.iter().filter(|op| op.operator == "Tf").map(|op| &op.operands[0]).collect();
        assert_eq!(fonts.len(), 3, "{names:?}");
        assert_ne!(fonts[1], &Operand::Name(b"F1".to_vec()));
        assert_eq!(fonts[2], &Operand::Name(b"F1".to_vec()));
        // Страница читается: новый текст своим шрифтом, старый — своим.
        let runs = text_runs(&doc, page_id).unwrap();
        let texts: Vec<&str> = runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["Привет", "World"]);
        assert!(runs[0].embedded);
    }

    /// Подмножество нашего же Type0: буквы, которые в нём есть, — тем же
    /// шрифтом, новая буква — своим.
    #[test]
    fn a_type0_subset_takes_its_own_letters_and_refuses_new_ones() {
        let mut font = TextFont::load(FontFamily::Sans);
        font.prepare("Привет мир");
        let shown = Content { operations: font.show("Привет мир", 12.0) }.encode().unwrap();
        let mut page = b"BT /F1 12 Tf 72 700 Td ".to_vec();
        page.extend(shown);
        page.extend_from_slice(b" ET");
        let (test_doc, page_id) = document_with(|doc| font.install(doc).unwrap(), &page);

        let runs = text_runs(&test_doc, page_id).unwrap();
        assert_eq!(runs[0].text, "Привет мир");
        assert!(runs[0].embedded);

        let mut same = test_doc.clone();
        assert_eq!(replace_run(&mut same, page_id, &edit(0, "Привет мир", "мир Привет")).unwrap().method, EditMethod::SameFont);
        assert_eq!(text_runs(&same, page_id).unwrap()[0].text, "мир Привет");

        let mut new = test_doc.clone();
        assert_eq!(replace_run(&mut new, page_id, &edit(0, "Привет мир", "Пока")).unwrap().method, EditMethod::NewFont);
        assert_eq!(text_runs(&new, page_id).unwrap()[0].text, "Пока");
    }

    /// «Ложный полужирный» — та же строка второй раз со сдвигом на долю
    /// пункта: заменяются обе. Та же строка ниже и чужая надпись поверх
    /// копиями не считаются.
    #[test]
    fn copies_of_a_line_are_replaced_together() {
        let page = b"BT /F1 12 Tf 72 700 Td (Hello) Tj ET \
                     BT /F1 12 Tf 72.4 700 Td (Hello) Tj ET \
                     BT /F1 12 Tf 72 680 Td (Hello) Tj ET \
                     BT /F1 12 Tf 74 700 Td (World) Tj ET";
        let (mut doc, page_id) = document(helvetica(), page);
        let done = replace_run(&mut doc, page_id, &edit(0, "Hello", "Hold")).unwrap();
        assert_eq!(done, Replaced { method: EditMethod::SameFont, copies: 1, removed: 0 });
        let texts: Vec<String> = text_runs(&doc, page_id).unwrap().into_iter().map(|r| r.text).collect();
        assert_eq!(texts, ["Hold", "Hold", "Hello", "World"]);
    }

    /// Слой распознавания поверх напечатанной строки: по словам и с ошибкой
    /// («Ivaiov»). Его текст с печатным не совпадает, но он невидим и лежит на
    /// строке — снимается вместе с правкой, и старое слово больше не
    /// находится. Перо после снятия стоит там же: следующий показ на месте.
    #[test]
    fn an_invisible_ocr_layer_over_the_line_goes_away_with_the_old_text() {
        let page = b"BT /F1 12 Tf 72 700 Td (Ivanov Ivan) Tj ET \
                     BT 3 Tr /F1 12 Tf 72 700 Td (Ivaiov) Tj (Ivan) Tj 0 Tr (Hello) Tj ET";
        let (mut doc, page_id) = document(helvetica(), page);
        let before = text_runs(&doc, page_id).unwrap();
        let hello = before.iter().find(|r| r.text == "Hello").unwrap().rect.unwrap();

        let done = replace_run(&mut doc, page_id, &edit(0, "Ivanov Ivan", "Petrov Petr")).unwrap();
        assert_eq!(done, Replaced { method: EditMethod::SameFont, copies: 0, removed: 2 });

        let after = text_runs(&doc, page_id).unwrap();
        let texts: Vec<&str> = after.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["Petrov Petr", "Hello"]);
        let moved = after[1].rect.unwrap();
        assert!((moved.left - hello.left).abs() < 1e-3, "{moved:?} против {hello:?}");
    }

    #[test]
    fn a_stale_or_missing_show_is_refused() {
        let (mut doc, page_id) = document(helvetica(), b"BT /F1 12 Tf (Hello) Tj ET");
        assert!(replace_run(&mut doc, page_id, &edit(0, "Hallo", "World")).is_err());
        assert!(replace_run(&mut doc, page_id, &edit(5, "Hello", "World")).is_err());
        assert_eq!(page_bytes(&doc, page_id), b"BT /F1 12 Tf (Hello) Tj ET");
    }

    #[test]
    fn a_quote_operator_keeps_its_line_move() {
        let (mut doc, page_id) = document(helvetica(), b"BT /F1 10 Tf 14 TL (H) Tj 2 1 (e) \" ET");
        replace_run(&mut doc, page_id, &edit(1, "e", "Hello")).unwrap();
        assert_eq!(page_bytes(&doc, page_id), b"BT /F1 10 Tf 14 TL (H) Tj 2 1 (Hello) \" ET");
    }

    #[test]
    fn a_type0_font_without_to_unicode_is_not_read_as_garbage() {
        let font = dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "ABCDEF+Mystery",
            "Encoding" => "Identity-H",
        };
        let (doc, page) = document(font, b"BT /F1 12 Tf <00410042> Tj ET");
        let run = &text_runs(&doc, page).unwrap()[0];
        assert!(!run.editable);
        assert!(run.text.is_empty());
        assert_eq!(run.font, "Mystery", "метка подмножества снята");
    }
}
