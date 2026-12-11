//! Работа со шрифтами при генерации содержимого (водяные знаки, нумерация
//! страниц, добавленный текст, текстовый слой OCR, перевод).
//!
//! ## Почему не `lopdf::Document::add_font`
//!
//! Встроенный помощник lopdf создаёт простой шрифт `/Subtype /TrueType` с
//! `WinAnsiEncoding` — однобайтовая кодировка, в которой кириллицы нет в
//! принципе. Любой русский водяной знак превратился бы в «кракозябры».
//!
//! Здесь реализовано то, что делают все взрослые генераторы PDF: составной
//! шрифт `/Type0` с кодировкой `Identity-H` (текст пишется идентификаторами
//! глифов, два байта на глиф) + дескриптор с внедрённым файлом `FontFile2` +
//! обратная таблица `ToUnicode`, благодаря которой текст остаётся копируемым и
//! доступным для поиска.
//!
//! Внедрение включается только когда оно действительно нужно: если весь текст
//! умещается в ASCII, мы ссылаемся на базовый `Helvetica`/`Times`/`Courier` и
//! не внедряем ничего. Метрики при этом берутся из системного шрифта,
//! метрически совместимого с базовым (Arial↔Helvetica, Times New Roman↔Times,
//! Courier New↔Courier), поэтому центрирование остаётся точным в обоих режимах.
//!
//! ## Подмножество
//!
//! Внедряется не файл шрифта, а его подмножество — только те глифы, что
//! встретились в тексте (крейт `subsetter`, тот же, что у Typst). Arial весит
//! мегабайт, его русско-латинское подмножество — 70 КБ; китайский Microsoft
//! YaHei — 19,7 МБ против 35 КБ на абзац.
//!
//! `subsetter` перенумеровывает глифы подряд, а в потоках страниц мы пишем
//! **исходные** номера. Связывает их таблица `CIDToGIDMap`: код в строке —
//! номер глифа в исходном шрифте, таблица говорит, где он в подмножестве.
//! Так номер глифа не зависит от того, когда подмножество соберётся, и
//! потоковая запись (`pdfstream`), где страницы уходят на диск раньше шрифта,
//! работает без оговорок: нужно лишь, чтобы каждый глиф прошёл `prepare` до
//! `install`.
//!
//! Шрифт, чья лицензия запрещает подмножество (`fsType`, бит 0x0100),
//! внедряется целиком — `subsetter` этот бит не проверяет, это делаем мы.
//!
//! ## Шейпинг
//!
//! Строку в глифы переводит `harfrust` — порт HarfBuzz от самих авторов
//! HarfBuzz. Без него арабский выходил несвязанными буквами слева направо: у
//! арабской буквы четыре формы, и выбирает их таблица GSUB, а не `cmap`. Для
//! латиницы и кириллицы шейпинг даёт кернинг — около процента ширины строки.
//!
//! Порядок справа налево — не дело шейпинга: `harfrust` только зеркалит скобки.
//! Строка сначала режется на прогоны по алгоритму Unicode Bidi (`unicode-bidi`),
//! и каждый прогон шейпится в своём направлении.
//!
//! Лигатуры `liga` и `clig` выключены. Базовый шрифт без внедрения пишет коды
//! символов, и лигатуре «fi» там взяться неоткуда; а ширина строки обязана
//! быть одинаковой в обоих режимах, потому что режим решается позже, чем
//! строку измеряют. Обязательные лигатуры письменности (`rlig`, арабское
//! «лям-алиф») не выключаются.
//!
//! **Ширина строки — ровно то, что нарисует PDF.** В `/W` ширины глифов
//! целые, в тысячных долях кегля, и PDFium читает их целыми. Поэтому и
//! шейпинг переводится в тысячные с округлением по глифу, а ширину строки
//! собирает сумма тех же целых чисел — без расхождения на округлении.
//!
//! ## Гарнитура по имени
//!
//! Кроме трёх обобщённых гарнитур («рубленый», «с засечками», «моноширинный»)
//! можно назвать установленный шрифт: `Times New Roman|bold|italic`. Такой
//! шрифт внедряется всегда, даже под чистую латиницу, — подменить его базовым
//! значило бы показать не тот шрифт, который человек выбрал.
//!
//! Список установленного собирает [`system_families`]: только TrueType
//! (`.ttf`), только с кириллицей и только те, что разрешают внедрение. Файлы
//! `.ttc` и `.otf` с контурами CFF в список не попадают: `FontFile2` берёт
//! ровно один шрифт TrueType, а CFF потребовал бы другой упаковки.
//!
//! ## Иероглифы
//!
//! У Arial и Times нет ни одного иероглифа. Для китайского, японского и
//! корейского шрифт берётся свой ([`Writing`], [`TextFont::load_for`]), и все
//! они в Windows лежат коллекциями `.ttc` — одно из них подмножество и
//! извлекает.
//!
//! ## Перенос строк
//!
//! Здесь же живёт перенос — один на всё приложение: точки переноса
//! ([`break_points`]), куски между ними ([`wrap_pieces`]) и жадный алгоритм
//! ([`first_fit`]). Заметки, TXT → PDF, редактор и перевод переносят строки
//! одним и тем же кодом, отличаясь только меркой ширины и тем, что делают со
//! словом шире строки.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use harfrust::{Buffer, Direction, Feature, Font, ShapeOptions, ShaperFont, Tag};
use lopdf::content::Operation;
use lopdf::{dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FontFamily {
    #[default]
    Sans,
    SansBold,
    SansItalic,
    SansBoldItalic,
    Serif,
    SerifBold,
    SerifItalic,
    SerifBoldItalic,
    Mono,
    MonoBold,
    MonoItalic,
    MonoBoldItalic,
}

impl FontFamily {
    /// Разбирает имя начертания: гарнитура плюс признаки жирного и курсива.
    ///
    /// Имена приходят и от интерфейса (`serif-bold-italic`), и из старых
    /// параметров операций (`times-bold`), поэтому разбираем по вхождениям, а
    /// не по точному совпадению: сочетаний двенадцать, и таблица из двенадцати
    /// строк устарела бы на первом же новом написании.
    pub fn parse(name: &str) -> FontFamily {
        let key = name.trim().to_ascii_lowercase();
        let bold = key.contains("bold");
        let italic = key.contains("italic") || key.contains("oblique");
        let mono = key.contains("mono") || key.contains("courier") || key.contains("consol");
        let serif = !mono
            && (key.contains("serif") || key.contains("times") || key.contains("georgia"))
            && !key.contains("sans");

        match (mono, serif, bold, italic) {
            (true, _, true, true) => FontFamily::MonoBoldItalic,
            (true, _, true, false) => FontFamily::MonoBold,
            (true, _, false, true) => FontFamily::MonoItalic,
            (true, _, false, false) => FontFamily::Mono,
            (_, true, true, true) => FontFamily::SerifBoldItalic,
            (_, true, true, false) => FontFamily::SerifBold,
            (_, true, false, true) => FontFamily::SerifItalic,
            (_, true, false, false) => FontFamily::Serif,
            (_, _, true, true) => FontFamily::SansBoldItalic,
            (_, _, true, false) => FontFamily::SansBold,
            (_, _, false, true) => FontFamily::SansItalic,
            (_, _, false, false) => FontFamily::Sans,
        }
    }

    /// Имя одного из 14 базовых шрифтов PDF — их обязан знать любой просмотрщик.
    fn standard_base(self) -> &'static str {
        match self {
            FontFamily::Sans => "Helvetica",
            FontFamily::SansBold => "Helvetica-Bold",
            FontFamily::SansItalic => "Helvetica-Oblique",
            FontFamily::SansBoldItalic => "Helvetica-BoldOblique",
            FontFamily::Serif => "Times-Roman",
            FontFamily::SerifBold => "Times-Bold",
            FontFamily::SerifItalic => "Times-Italic",
            FontFamily::SerifBoldItalic => "Times-BoldItalic",
            FontFamily::Mono => "Courier",
            FontFamily::MonoBold => "Courier-Bold",
            FontFamily::MonoItalic => "Courier-Oblique",
            FontFamily::MonoBoldItalic => "Courier-BoldOblique",
        }
    }

    /// Кандидаты в системных шрифтах Windows, метрически совместимые с базовым.
    fn system_candidates(self) -> &'static [&'static str] {
        match self {
            FontFamily::Sans => &["arial.ttf", "segoeui.ttf", "tahoma.ttf", "verdana.ttf"],
            FontFamily::SansBold => &["arialbd.ttf", "segoeuib.ttf", "tahomabd.ttf"],
            FontFamily::SansItalic => &["ariali.ttf", "segoeuii.ttf", "verdanai.ttf"],
            FontFamily::SansBoldItalic => &["arialbi.ttf", "segoeuiz.ttf", "verdanaz.ttf"],
            FontFamily::Serif => &["times.ttf", "georgia.ttf"],
            FontFamily::SerifBold => &["timesbd.ttf", "georgiab.ttf"],
            FontFamily::SerifItalic => &["timesi.ttf", "georgiai.ttf"],
            FontFamily::SerifBoldItalic => &["timesbi.ttf", "georgiaz.ttf"],
            FontFamily::Mono => &["consola.ttf", "cour.ttf", "lucon.ttf"],
            FontFamily::MonoBold => &["consolab.ttf", "courbd.ttf"],
            FontFamily::MonoItalic => &["consolai.ttf", "couri.ttf"],
            FontFamily::MonoBoldItalic => &["consolaz.ttf", "courbi.ttf"],
        }
    }

    fn is_serif(self) -> bool {
        matches!(
            self,
            FontFamily::Serif
                | FontFamily::SerifBold
                | FontFamily::SerifItalic
                | FontFamily::SerifBoldItalic
        )
    }

    /// Имя начертания для ядра и интерфейса: `serif-bold-italic`.
    ///
    /// Обобщённая гарнитура — не установленный шрифт: её знает ядро без папки
    /// со шрифтами, и на чужой машине текст всё равно останется похожим.
    pub fn name(self) -> &'static str {
        match self {
            FontFamily::Sans => "sans",
            FontFamily::SansBold => "sans-bold",
            FontFamily::SansItalic => "sans-italic",
            FontFamily::SansBoldItalic => "sans-bold-italic",
            FontFamily::Serif => "serif",
            FontFamily::SerifBold => "serif-bold",
            FontFamily::SerifItalic => "serif-italic",
            FontFamily::SerifBoldItalic => "serif-bold-italic",
            FontFamily::Mono => "mono",
            FontFamily::MonoBold => "mono-bold",
            FontFamily::MonoItalic => "mono-italic",
            FontFamily::MonoBoldItalic => "mono-bold-italic",
        }
    }

    /// То же начертание с добавленными признаками: жирный и курсив прогона
    /// дописываются к тем, что уже есть в имени.
    pub fn with_flags(self, bold: bool, italic: bool) -> FontFamily {
        let (was_bold, was_italic) = self.flags();
        let base = self.name().split('-').next().unwrap_or("sans");
        let mut name = base.to_string();
        if was_bold || bold {
            name.push_str("-bold");
        }
        if was_italic || italic {
            name.push_str("-italic");
        }
        FontFamily::parse(&name)
    }

    /// Признаки начертания: жирный и курсив. По имени шрифта документа их
    /// узнаёт редактор рамок — отдельного поля у шрифта в файле нет.
    pub fn flags(self) -> (bool, bool) {
        (
            self.is_bold(),
            matches!(
                self,
                FontFamily::SansItalic
                    | FontFamily::SansBoldItalic
                    | FontFamily::SerifItalic
                    | FontFamily::SerifBoldItalic
                    | FontFamily::MonoItalic
                    | FontFamily::MonoBoldItalic
            ),
        )
    }

    fn is_bold(self) -> bool {
        matches!(
            self,
            FontFamily::SansBold
                | FontFamily::SansBoldItalic
                | FontFamily::SerifBold
                | FontFamily::SerifBoldItalic
                | FontFamily::MonoBold
                | FontFamily::MonoBoldItalic
        )
    }
}

fn windows_fonts_dir() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:/Windows"))
        .join("Fonts")
}

/// Папки, где лежат установленные шрифты.
///
/// Открыта наружу ради `ops::fontkeep`: подбор замены исходному шрифту страницы
/// обходит те же папки, что и набор текста, — второй список рано или поздно
/// разошёлся бы с первым.
pub(crate) fn font_search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![windows_fonts_dir()];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
    }
    dirs.push(PathBuf::from("/usr/share/fonts/truetype/dejavu"));
    dirs.push(PathBuf::from("/System/Library/Fonts"));
    dirs
}

fn locate_system_font(family: FontFamily) -> Option<PathBuf> {
    let dirs = font_search_dirs();
    for dir in &dirs {
        for name in family.system_candidates() {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // Последний шанс: любой распространённый шрифт с широким покрытием Unicode.
    for dir in &dirs {
        for name in ["DejaVuSans.ttf", "arial.ttf", "segoeui.ttf"] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Письменность
// ---------------------------------------------------------------------------

/// Письменность, которой нужен свой шрифт.
///
/// Шрифт для иероглифов выбирается по языку, а не по символам: один и тот же
/// знак Хань пишется в Китае и в Японии по-разному, и японский текст,
/// набранный китайским шрифтом, выглядит чужим. По символам язык угадывается
/// только тогда, когда его не назвали ([`Writing::of_text`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Writing {
    /// Всё, что умеют Arial и Times: латиница, кириллица, греческий,
    /// арабский, иврит.
    #[default]
    Common,
    Chinese,
    Japanese,
    Korean,
}

impl Writing {
    /// По коду языка: `zh`, `zh-TW`, `ja`, `ko`.
    pub fn of_language(code: &str) -> Writing {
        let code = code.trim().to_ascii_lowercase();
        let primary = code.split(['-', '_']).next().unwrap_or("");
        match primary {
            "zh" => Writing::Chinese,
            "ja" => Writing::Japanese,
            "ko" => Writing::Korean,
            _ => Writing::Common,
        }
    }

    /// По самим символам — когда язык не известен.
    ///
    /// Хангыль бывает только в корейском, кана — только в японском; иероглифы
    /// без того и другого — китайский. Ответ не зависит от порядка текста:
    /// его собирают из словаря переводов, а порядок словаря случаен.
    pub fn of_text(text: &str) -> Writing {
        let (mut hangul, mut kana, mut han) = (false, false, false);
        for c in text.chars() {
            let code = c as u32;
            hangul |= matches!(code, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F);
            kana |= matches!(code, 0x3040..=0x30FF | 0x31F0..=0x31FF);
            han |= matches!(code, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x3FFFF);
        }
        if hangul {
            Writing::Korean
        } else if kana {
            Writing::Japanese
        } else if han {
            Writing::Chinese
        } else {
            Writing::Common
        }
    }

    /// Файлы шрифтов Windows и номер шрифта в коллекции — по порядку
    /// предпочтения.
    ///
    /// Курсива у этих гарнитур нет, и у иероглифов он не принят вовсе:
    /// наклонное начертание берёт прямое. Жирного с засечками тоже нет ни у
    /// одной из стандартных, и заголовок получает жирный рубленый — так
    /// заголовки в этих языках обычно и набирают.
    fn candidates(self, family: FontFamily) -> &'static [(&'static str, u32)] {
        let serif = family.is_serif();
        let bold = family.is_bold();
        match (self, serif, bold) {
            (Writing::Common, _, _) => &[],
            (Writing::Chinese, false, false) => &[("msyh.ttc", 0), ("simsun.ttc", 0)],
            (Writing::Chinese, _, true) => &[("msyhbd.ttc", 0), ("msyh.ttc", 0), ("simsun.ttc", 0)],
            (Writing::Chinese, true, false) => &[("simsun.ttc", 0), ("msyh.ttc", 0)],
            (Writing::Japanese, false, false) => &[("YuGothR.ttc", 0), ("meiryo.ttc", 0), ("msgothic.ttc", 2)],
            (Writing::Japanese, false, true) => &[("YuGothB.ttc", 0), ("meiryob.ttc", 0), ("YuGothR.ttc", 0)],
            (Writing::Japanese, true, false) => &[("yumin.ttf", 0), ("msmincho.ttc", 1), ("YuGothR.ttc", 0)],
            (Writing::Japanese, true, true) => &[("yumindb.ttf", 0), ("YuGothB.ttc", 0), ("YuGothR.ttc", 0)],
            (Writing::Korean, false, false) => &[("malgun.ttf", 0), ("gulim.ttc", 0)],
            (Writing::Korean, _, true) => &[("malgunbd.ttf", 0), ("malgun.ttf", 0)],
            (Writing::Korean, true, false) => &[("batang.ttc", 0), ("malgun.ttf", 0)],
        }
    }
}

/// Иероглиф, кана, хангыль или знак препинания этих письменностей.
///
/// Такие знаки идут без пробелов, и строку между ними можно переносить.
pub fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF // хангыль, чамо
            | 0x2E80..=0x2FDF // ключи
            | 0x3000..=0x303F // знаки препинания
            | 0x3040..=0x30FF // хирагана и катакана
            | 0x3100..=0x31FF // бопомофо, чамо совместимости, расширение каны
            | 0x3200..=0x33FF // знаки в рамках и совместимости
            | 0x3400..=0x4DBF // расширение A
            | 0x4E00..=0x9FFF // основной блок
            | 0xA000..=0xA4CF // письмо и
            | 0xAC00..=0xD7AF // слоги хангыля
            | 0xF900..=0xFAFF // иероглифы совместимости
            | 0xFE30..=0xFE4F // формы совместимости
            | 0xFF00..=0xFFEF // полноширинные и полуширинные
            | 0x20000..=0x3FFFF // расширения B и дальше
    )
}

/// Письменность со слитным начертанием: буквы соединяются друг с другом.
///
/// Трекинг такой строке противопоказан — он рвёт соединения, и слово
/// рассыпается на куски. Поэтому каскад вписывания его здесь не применяет.
pub fn joins_letters(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x0600..=0x06FF // арабский
                | 0x0700..=0x074F // сирийский
                | 0x0750..=0x077F // арабское дополнение
                | 0x07C0..=0x07FF // нко
                | 0x0840..=0x085F // мандейский
                | 0x08A0..=0x08FF // арабское расширение A
                | 0x1800..=0x18AF // монгольский
                | 0xFB50..=0xFDFF // арабские формы A
                | 0xFE70..=0xFEFF // арабские формы B
        )
    })
}

/// Идёт ли абзац справа налево — по первой сильной букве, как решает
/// алгоритм Unicode Bidi.
pub fn is_rtl(text: &str) -> bool {
    unicode_bidi::get_base_direction(text) == unicode_bidi::Direction::Rtl
}

/// Где строку можно перенести: байтовые позиции, с которых может начаться
/// следующая строка. Последняя позиция — всегда конец текста.
///
/// Правила Unicode (UAX #14) знают, что иероглифы переносятся поштучно и что
/// «。» не начинает строку. Но они же разрешают перенос после дефиса, и
/// «Санкт-Петербург» разъезжался бы по строкам. Поэтому из их разрывов
/// берутся только те, что стоят после пробела или рядом с иероглифом: в
/// тексте с пробелами перенос остаётся прежним, словным.
pub fn break_points(text: &str) -> Vec<usize> {
    let mut points: Vec<usize> = unicode_linebreak::linebreaks(text)
        .map(|(at, _)| at)
        .filter(|&at| {
            let before = text[..at].chars().next_back();
            let after = text[at..].chars().next();
            match before {
                None => false,
                Some(before) => {
                    before.is_whitespace() || is_cjk(before) || after.is_some_and(is_cjk)
                }
            }
        })
        .collect();
    if points.last() != Some(&text.len()) && !text.is_empty() {
        points.push(text.len());
    }
    points
}

/// Знак, который продолжает предыдущий: диакритика, селектор варианта,
/// соединитель. Резать строку перед ним нельзя.
fn extends_previous(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200C..=0x200D
            | 0x20D0..=0x20FF
            | 0x3099..=0x309A
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xE0100..=0xE01EF
    )
}

/// Куски строки, которые шейпятся по отдельности: слова, пробелы по одному,
/// иероглифы по одному.
///
/// Так ширина строки **аддитивна**: она равна сумме ширин кусков, и каскад
/// вписывания, собирающий строку из слов, получает ровно то, что нарисует
/// шрифт. Границы не зависят от соседей — только от пары знаков по обе стороны.
/// Цена — кернинг через пробел и между иероглифами, которого почти не бывает.
fn pieces(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = range.start;
    let mut previous: Option<char> = None;
    for (offset, c) in text[range.clone()].char_indices() {
        let at = range.start + offset;
        if let Some(p) = previous {
            let cut = !extends_previous(c)
                && (c.is_whitespace() || p.is_whitespace() || is_cjk(c) || is_cjk(p));
            if cut {
                out.push(start..at);
                start = at;
            }
        }
        previous = Some(c);
    }
    if start < range.end {
        out.push(start..range.end);
    }
    out
}

/// Прогоны строки в порядке отображения и их направление.
///
/// `base_rtl` — направление абзаца. Строка из середины арабского абзаца может
/// начинаться латинским словом, и определять направление по ней самой
/// значило бы развернуть её не в ту сторону. `None` — угадать по строке.
fn visual_runs(text: &str, base_rtl: Option<bool>) -> Vec<(Range<usize>, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    let strong_rtl = |c: char| {
        matches!(
            unicode_bidi::bidi_class(c),
            unicode_bidi::BidiClass::R | unicode_bidi::BidiClass::AL
        )
    };
    if base_rtl != Some(true) && !text.chars().any(strong_rtl) {
        return vec![(0..text.len(), false)];
    }
    let level = base_rtl.map(|rtl| {
        if rtl {
            unicode_bidi::Level::rtl()
        } else {
            unicode_bidi::Level::ltr()
        }
    });
    let info = unicode_bidi::ParagraphBidiInfo::new(text, level);
    let (levels, runs) = info.visual_runs(0..text.len());
    runs.into_iter()
        .map(|run| {
            let rtl = levels[run.start].is_rtl();
            (run, rtl)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Перенос строк
// ---------------------------------------------------------------------------

/// Кусок абзаца между двумя точками переноса ([`break_points`]): слово и
/// пробелы за ним. В тексте с пробелами это слово, у иероглифов — один знак,
/// иногда со скобкой или знаком препинания, которые от него не отрываются.
///
/// Границы — байты того текста, из которого куски нарезаны.
#[derive(Debug, Clone, PartialEq)]
pub struct WrapPiece {
    /// Начало слова. У отступа, набранного пробелами, слово пустое.
    pub start: usize,
    /// Конец слова, он же начало пробелов за ним.
    pub end: usize,
    /// Конец пробелов — начало следующего куска.
    pub gap_end: usize,
    /// Ширина слова в пунктах.
    pub width: f32,
    /// Ширина пробелов за словом. В конце строки они не рисуются.
    pub gap: f32,
}

impl WrapPiece {
    /// Ширина строки из кусков подряд: пробелы за последним не рисуются.
    ///
    /// Строка собирается из готовых слагаемых, и каждый кусок шейпится один
    /// раз, а не заново в каждой строке-кандидате. Поэтому мерка кусков
    /// обязана быть аддитивной — как [`TextFont::width`], который и сам
    /// шейпит строку такими кусками.
    pub fn line_width(line: &[WrapPiece]) -> f32 {
        let Some((last, rest)) = line.split_last() else {
            return 0.0;
        };
        rest.iter().fold(0.0, |filled, piece| filled + (piece.width + piece.gap)) + last.width
    }
}

/// Неразрывные пробелы переносом не считаются: ради этого их и ставят.
fn is_break_space(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{00A0}' | '\u{2007}' | '\u{202F}')
}

/// Режет абзац на куски по [`break_points`] и меряет их `measure` — шириной
/// строки в пунктах.
///
/// Неразрывный пробел остаётся в слове: переноса после него нет. Прочие
/// пробелы за словом рисуются обычным пробелом, сколько бы и каких их ни было:
/// у настоящего `\t` в шрифте обычно нет глифа, и вышел бы квадратик.
pub fn wrap_pieces(text: &str, measure: impl Fn(&str) -> f32) -> Vec<WrapPiece> {
    let space = measure(" ");
    let mut out = Vec::new();
    let mut start = 0;
    for at in break_points(text) {
        let slice = &text[start..at];
        let end = start + slice.trim_end_matches(is_break_space).len();
        out.push(WrapPiece {
            start,
            end,
            gap_end: at,
            width: measure(&text[start..end]),
            gap: space * text[end..at].chars().count() as f32,
        });
        start = at;
    }
    out
}

/// Жадный перенос — тот же, что у Word: следующий кусок идёт в строку, пока
/// строка с ним проходит `fits`. Возвращает диапазоны кусков по строкам.
///
/// Это единственный алгоритм переноса в приложении: им переносят заметки и
/// TXT → PDF ([`TextFont::wrap`]), редактор ([`crate::editor::layout`]) и
/// перевод ([`crate::ops::typeset`]). Копии одного цикла однажды разошлись
/// бы — например, порогом на границе строки.
///
/// Ширину строки `fits` меряет сам, а не получает суммой: у перевода она не
/// сумма кусков — `Tc` стоит между глифами, и интервалов в строке на один
/// меньше, чем глифов (`typeset::width_with`).
///
/// В строке всегда хотя бы один кусок. Кусок, который не проходит и в
/// одиночку, встаёт на свою строку целиком, а что с ним делать, решает
/// вызывающий: редактор заранее режет такое слово по знакам, перевод бракует
/// набор и сжимает дальше, заметки оставляют строку шире рамки.
pub fn first_fit(count: usize, mut fits: impl FnMut(Range<usize>) -> bool) -> Vec<Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for index in 0..count {
        if index > start && !fits(start..index + 1) {
            lines.push(start..index);
            start = index;
        }
    }
    if start < count {
        lines.push(start..count);
    }
    lines
}

// ---------------------------------------------------------------------------
// Установленные шрифты
// ---------------------------------------------------------------------------

/// Файл одного начертания установленного шрифта.
#[derive(Debug, Clone)]
struct FaceFile {
    family: String,
    bold: bool,
    italic: bool,
    path: PathBuf,
}

/// Гарнитура для списка в окне: какие начертания у неё есть.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemFontFamily {
    pub name: String,
    pub bold: bool,
    pub italic: bool,
}

/// Установленные шрифты. Собираются один раз за сеанс: папка шрифтов
/// меняется редко, а обход сотен файлов на каждый вызов был бы заметен.
fn index() -> &'static [FaceFile] {
    static INDEX: OnceLock<Vec<FaceFile>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut faces = Vec::new();
        for dir in font_search_dirs() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                let is_ttf = path
                    .extension()
                    .map(|ext| ext.eq_ignore_ascii_case("ttf"))
                    .unwrap_or(false);
                if !is_ttf {
                    continue;
                }
                if let Some(face) = describe(&path) {
                    faces.push(face);
                }
            }
        }
        faces.sort_by(|a, b| a.family.to_lowercase().cmp(&b.family.to_lowercase()));
        faces
    })
}

/// Читает из файла только то, что нужно списку: имя, начертание, право на
/// внедрение и кириллицу.
///
/// Файл целиком не читается: среди системных шрифтов есть и двадцатимегабайтные,
/// а нужны нам три таблицы по нескольку килобайт. Оглавление sfnt говорит, где
/// они лежат.
fn describe(path: &Path) -> Option<FaceFile> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    // 0x00010000 и `true` — контуры TrueType. `OTTO` — CFF, `ttcf` — коллекция.
    let version = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    if version != 0x0001_0000 && &header[0..4] != b"true" {
        return None;
    }
    let tables = u16::from_be_bytes([header[4], header[5]]) as usize;
    let mut directory = vec![0u8; tables * 16];
    file.read_exact(&mut directory).ok()?;

    let mut read_table = |tag: &[u8; 4]| -> Option<Vec<u8>> {
        let record = directory.chunks_exact(16).find(|record| &record[0..4] == tag)?;
        let offset = u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as u64;
        let length = u32::from_be_bytes([record[12], record[13], record[14], record[15]]) as usize;
        // Таблица больше мегабайта в имени или OS/2 — это испорченный файл.
        if length > 4 * 1024 * 1024 {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut data = vec![0u8; length];
        file.read_exact(&mut data).ok()?;
        Some(data)
    };
    let names = read_table(b"name")?;
    let os2 = read_table(b"OS/2")?;
    let cmap = read_table(b"cmap")?;

    let os2 = ttf_parser::os2::Table::parse(&os2)?;
    // «Только просмотр» — внедрять нельзя по лицензии самого шрифта.
    if os2.permissions() == Some(ttf_parser::Permissions::Restricted) {
        return None;
    }
    let cmap = ttf_parser::cmap::Table::parse(&cmap)?;
    let cyrillic = cmap
        .subtables
        .into_iter()
        .any(|table| table.is_unicode() && table.glyph_index('Ж' as u32).is_some());
    if !cyrillic {
        return None;
    }

    // Семейство — из записи 1, а не 16. Запись 1 делит шрифт ровно на четыре
    // начертания (обычное, жирное, курсив, жирный курсив) — те самые, что
    // умеют кнопки панели. По записи 16 «Segoe UI Light» и «Segoe UI
    // Semibold» попали бы в одно семейство с обычным и заняли бы его место.
    let names = ttf_parser::name::Table::parse(&names)?;
    let family = family_name(&names)?;
    Some(FaceFile {
        family,
        bold: os2.is_bold(),
        italic: os2.style() != ttf_parser::Style::Normal,
        path: path.to_path_buf(),
    })
}

/// Английское имя семейства, а если его нет — любое читаемое.
fn family_name(names: &ttf_parser::name::Table) -> Option<String> {
    let mut fallback = None;
    for name in names.names {
        if name.name_id != ttf_parser::name_id::FAMILY {
            continue;
        }
        let Some(text) = name.to_string() else { continue };
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        if name.language() == ttf_parser::Language::English_UnitedStates {
            return Some(text);
        }
        fallback.get_or_insert(text);
    }
    fallback
}

/// Установленные гарнитуры с кириллицей, которые можно внедрить.
pub fn system_families() -> Vec<SystemFontFamily> {
    let mut families: Vec<SystemFontFamily> = Vec::new();
    for face in index() {
        match families.iter_mut().find(|family| family.name == face.family) {
            Some(family) => {
                family.bold |= face.bold;
                family.italic |= face.italic;
            }
            None => families.push(SystemFontFamily {
                name: face.family.clone(),
                bold: face.bold,
                italic: face.italic,
            }),
        }
    }
    // Гарнитура без обычного начертания — это «Arial Black» и подобные, у
    // которых единственный файл жирный. В список она всё равно идёт: жирный
    // файл и будет её лицом.
    families
}

/// Файл нужного начертания. Нет такого — ближайшее: сперва без курсива,
/// потом без жирного, потом любое. Жирность и наклон тогда пропадут, но
/// гарнитура останется той, что выбрали.
fn face_path(family: &str, bold: bool, italic: bool) -> Option<PathBuf> {
    let faces: Vec<&FaceFile> = index()
        .iter()
        .filter(|face| face.family.eq_ignore_ascii_case(family))
        .collect();
    [(bold, italic), (bold, false), (false, italic), (false, false)]
        .iter()
        .find_map(|(b, i)| faces.iter().find(|face| face.bold == *b && face.italic == *i))
        .or_else(|| faces.first())
        .map(|face| face.path.clone())
}

/// Разбирает имя шрифта из интерфейса: `Times New Roman|bold|italic`.
///
/// Без черты — обобщённая гарнитура в прежнем виде (`serif-bold`).
fn parse_named(name: &str) -> Option<(String, bool, bool)> {
    let mut parts = name.split('|');
    let family = parts.next()?.trim();
    if family.is_empty() || !name.contains('|') {
        return None;
    }
    let mut bold = false;
    let mut italic = false;
    for flag in parts {
        match flag.trim().to_ascii_lowercase().as_str() {
            "bold" => bold = true,
            "italic" => italic = true,
            _ => {}
        }
    }
    Some((family.to_string(), bold, italic))
}

// ---------------------------------------------------------------------------
// Шрифт
// ---------------------------------------------------------------------------

/// Глиф, поставленный на строку. Все величины — в тысячных долях кегля,
/// целые: так их понимает `/W`, и так же их складывает ширина строки.
#[derive(Debug, Clone)]
struct Placed {
    gid: u16,
    /// Ширина глифа в `/W` — родная, из `hmtx`.
    natural: i32,
    /// На сколько глиф продвигает строку: родная ширина с кернингом.
    advance: i32,
    /// Сдвиг глифа от его места — у диакритики над буквой.
    x_offset: i32,
    y_offset: i32,
    /// Байты исходного текста, которые изображает кластер глифа.
    cluster: Range<usize>,
    /// Первый ли это глиф своего кластера: базовому шрифту коды пишутся по
    /// кластерам, а не по глифам.
    first_in_cluster: bool,
    /// Что глиф означает для `ToUnicode`. Пусто — ничего своего: всё его
    /// значение уже унёс другой глиф того же кластера.
    meaning: String,
}

/// Сколько слов помещается в кэш шейпинга.
///
/// Книга на четыре тысячи страниц даёт десятки тысяч различных слов, и
/// держать их все — значит держать в памяти то, что больше не понадобится.
const SHAPE_CACHE_LIMIT: usize = 60_000;

/// Кэш шейпинга: два поколения.
///
/// Раньше переполнение сбрасывало кэш целиком, и частотные слова — те, что
/// дают половину всех повторов — выпадали из кэша вместе со всеми. На книге
/// в четыре тысячи страниц каждое из них шейпилось заново, по нескольку раз.
///
/// Два поколения решают это: при переполнении свежая таблица становится
/// прошлой, а новая стартует пустой. Слово ищется в обеих, и то, что
/// встречается снова, возвращается в свежую таблицу — иначе оно ушло бы
/// из кэша после второго переполнения.
#[derive(Default)]
struct ShapeCache {
    /// Свежая таблица: сюда попадают новые слова.
    current: HashMap<String, HashMap<Option<bool>, Vec<Placed>>>,
    /// Прошлая таблица: слова, вытесненные из свежей.
    previous: HashMap<String, HashMap<Option<bool>, Vec<Placed>>>,
}

impl ShapeCache {
    /// Готовый шейпинг — из свежей таблицы или из прошлой.
    fn get(&self, text: &str, base_rtl: Option<bool>) -> Option<Vec<Placed>> {
        if let Some(found) = self
            .current
            .get(text)
            .and_then(|by_direction| by_direction.get(&base_rtl))
        {
            return Some(found.clone());
        }
        self.previous
            .get(text)
            .and_then(|by_direction| by_direction.get(&base_rtl))
            .cloned()
    }

    /// Кладёт шейпинг в кэш.
    fn insert(&mut self, text: &str, base_rtl: Option<bool>, shaped: &[Placed]) {
        if self.current.len() >= SHAPE_CACHE_LIMIT {
            // Свежая таблица полна: она становится прошлой, а новая пуста.
            self.previous = std::mem::take(&mut self.current);
        }
        // Слово из прошлой таблицы возвращается в свежую: так частотные слова
        // не выпадают из кэша. Дубликат в двух таблицах не нужен.
        self.previous.remove(text);
        self.current
            .entry(text.to_string())
            .or_default()
            .insert(base_rtl, shaped.to_vec());
    }
}

/// Шрифт, подготовленный к записи в документ.
pub struct TextFont {
    family: FontFamily,
    /// Содержимое файла шрифта: нужно и для метрик, и для внедрения. У
    /// коллекции — файл целиком, шрифт в нём выбирает `face_index`.
    ///
    /// В `Arc`: тот же буфер отдаётся шейперу, а копия иероглифического
    /// шрифта весит десятки мегабайт.
    face_data: Option<Arc<Vec<u8>>>,
    face_index: u32,
    /// Шрифт для шейпинга. Разобранные таблицы лежат в нём самом, так что на
    /// каждое слово их разбирать заново не надо.
    shaper_font: Option<Font>,
    ps_name: String,
    units_per_em: f32,
    ascender: f32,
    descender: f32,
    cap_height: f32,
    bbox: (i64, i64, i64, i64),
    italic_angle: i64,
    /// Глиф → (ширина в тысячных кегля, что он означает).
    ///
    /// Под замком: глифы регистрируются в момент набора, а набор идёт из
    /// разных потоков. Подмножество собирается из них, поэтому каждый глиф,
    /// который пошёл в документ, обязан сюда попасть.
    used: Mutex<BTreeMap<u16, (i32, String)>>,
    /// Нужно ли внедрять файл шрифта (появился символ вне ASCII).
    embed: AtomicBool,
    /// Внедрять всегда, даже под латиницу: шрифт назван по имени или это
    /// шрифт иероглифов. Базовый Helvetica подменил бы его чужими метриками.
    always_embed: bool,
    /// Кэш шейпинга: текст → глифы.
    ///
    /// Шейпинг слова дороже самой вёрстки: `harfrust` на каждый прогон собирает
    /// своё состояние и разбирает кластеры, а книга требует миллионы прогонов.
    /// Одно слово шейпится трижды — мерием, считаем глифы, ставим, — и на книге
    /// в четыре тысячи страниц это были минуты ожидания вместо секунд.
    ///
    /// Слова в книге повторяются, и кэш окупается с первых страниц. Направление
    /// — часть ключа: текст справа налево шейпится иначе.
    shaped: Mutex<ShapeCache>,
}

impl TextFont {
    /// Шрифт по имени из интерфейса: установленный (`Arial|bold`) или
    /// обобщённый (`sans-bold`).
    ///
    /// Названного шрифта может не оказаться на этой машине: документ собирали
    /// на другой. Тогда берётся обобщённая гарнитура, близкая по виду, — та
    /// же, что вышла бы из имени без черты.
    pub fn load_named(name: &str) -> TextFont {
        let generic = FontFamily::parse(&name.replace('|', " "));
        let Some((family, bold, italic)) = parse_named(name) else {
            return TextFont::load(generic);
        };
        match face_path(&family, bold, italic).and_then(|path| std::fs::read(path).ok()) {
            Some(data) => {
                let mut font = TextFont::blank(generic);
                font.adopt(data, 0);
                if font.face_data.is_some() {
                    font.always_embed = true;
                    font.embed.store(true, Ordering::Relaxed);
                    return font;
                }
                TextFont::load(generic)
            }
            None => TextFont::load(generic),
        }
    }

    /// Шрифт из файла: путь и номер начертания в коллекции.
    ///
    /// Нужен подбору замены (`ops::fontkeep`): там выбран конкретный файл, а не
    /// гарнитура по имени, и загрузить его иначе нечем.
    pub fn load_file(path: &Path, index: u32, family: FontFamily) -> TextFont {
        let mut font = TextFont::blank(family);
        if let Ok(data) = std::fs::read(path) {
            font.adopt(data, index);
        }
        if font.face_data.is_some() {
            font.always_embed = true;
            font.embed.store(true, Ordering::Relaxed);
        }
        font
    }

    /// Отпечаток шрифта: имя начертания и номер в коллекции.
    ///
    /// Нужен там, где два одинаково названных шрифта могут оказаться
    /// разными файлами: у обобщённой гарнитуры латиница и кириллица берутся
    /// из разных файлов, а глифы одного файла в подмножество другого не
    /// попадают.
    pub fn identity(&self) -> String {
        format!("{}#{}", self.ps_name, self.face_index)
    }

    /// Все символы текста есть в шрифте.
    ///
    /// У шрифта без файла (базовый Helvetica) ответа нет — `false`: мерить и
    /// калибровать по нему нечего.
    pub fn covers(&self, text: &str) -> bool {
        self.face().is_some_and(|face| text.chars().all(|c| face.glyph_index(c).is_some()))
    }

    /// Шрифт обобщённой гарнитуры для письменности.
    ///
    /// Для иероглифов — свой шрифт из стандартных шрифтов Windows. Не нашлось
    /// ни одного — обычный: иероглифы тогда выйдут пустыми прямоугольниками,
    /// но остальной текст останется на месте.
    pub fn load_for(family: FontFamily, writing: Writing) -> TextFont {
        for dir in font_search_dirs() {
            for (name, face_index) in writing.candidates(family) {
                let Ok(data) = std::fs::read(dir.join(name)) else { continue };
                let mut font = TextFont::blank(family);
                font.adopt(data, *face_index);
                if font.face_data.is_some() {
                    font.always_embed = true;
                    font.embed.store(true, Ordering::Relaxed);
                    return font;
                }
            }
        }
        TextFont::load(family)
    }

    /// Шрифт по имени из интерфейса — с оглядкой на текст, который им будет
    /// набран.
    ///
    /// Водяной знак или заметка по-китайски обобщённой гарнитурой вышли бы
    /// пустыми прямоугольниками: у Arial и Times иероглифов нет. Тогда берётся
    /// шрифт письменности той же гарнитуры. Названный шрифт человек выбрал сам
    /// и он остаётся — если только в нём есть все иероглифы текста. Ряд
    /// прямоугольников вместо текста не нужен никому, а подмешивать второй
    /// шрифт в одну строку мы не умеем.
    pub fn load_named_for(name: &str, text: &str) -> TextFont {
        let writing = Writing::of_text(text);
        if writing == Writing::Common {
            return TextFont::load_named(name);
        }
        if parse_named(name).is_some() {
            let named = TextFont::load_named(name);
            let covers = named.always_embed
                && named.face().is_some_and(|face| {
                    text.chars()
                        .filter(|&c| is_cjk(c))
                        .all(|c| face.glyph_index(c).is_some())
                });
            if covers {
                return named;
            }
        }
        TextFont::load_for(FontFamily::parse(&name.replace('|', " ")), writing)
    }

    fn blank(family: FontFamily) -> TextFont {
        TextFont {
            family,
            face_data: None,
            face_index: 0,
            shaper_font: None,
            ps_name: family.standard_base().replace('-', ""),
            units_per_em: 1000.0,
            ascender: 750.0,
            descender: -250.0,
            cap_height: 700.0,
            bbox: (-200, -250, 1000, 900),
            italic_angle: 0,
            used: Mutex::new(BTreeMap::new()),
            embed: AtomicBool::new(false),
            always_embed: false,
            shaped: Mutex::new(ShapeCache::default()),
        }
    }

    /// Берёт метрики и имя из файла шрифта. Негодный файл оставляет шрифт
    /// без данных — тогда работают базовые метрики.
    fn adopt(&mut self, data: Vec<u8>, face_index: u32) {
        let Ok(face) = ttf_parser::Face::parse(&data, face_index) else {
            return;
        };
        let upem = face.units_per_em() as f32;
        let bb = face.global_bounding_box();
        let scale = 1000.0 / upem;
        self.units_per_em = upem;
        self.ascender = face.ascender() as f32 * scale;
        self.descender = face.descender() as f32 * scale;
        self.cap_height = face.capital_height().unwrap_or(face.ascender()) as f32 * scale;
        self.bbox = (
            (bb.x_min as f32 * scale) as i64,
            (bb.y_min as f32 * scale) as i64,
            (bb.x_max as f32 * scale) as i64,
            (bb.y_max as f32 * scale) as i64,
        );
        self.italic_angle = face.italic_angle().round() as i64;
        // Первая читаемая запись, а не первая по номеру: `to_string` знает
        // только Unicode, а у Malgun Gothic первой стоит маковская запись — и
        // шрифт уходил в документ под чужим именем `Helvetica`.
        if let Some(name) = face
            .names()
            .into_iter()
            .filter(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
            .find_map(|n| n.to_string())
        {
            self.ps_name = name.replace(' ', "");
        }
        drop(face);
        // Тот же буфер идёт и шейперу, и подмножеству: в руках он один, а
        // копия иероглифического шрифта весит десятки мегабайт.
        let data = Arc::new(data);
        let shared: Arc<dyn AsRef<[u8]> + Send + Sync> = data.clone();
        let Some(font) = Font::new(shared, face_index) else {
            return;
        };
        self.shaper_font = Some(font);
        self.face_index = face_index;
        self.face_data = Some(data);
    }

    pub fn load(family: FontFamily) -> TextFont {
        let mut font = TextFont::blank(family);
        if let Some(data) = locate_system_font(family).and_then(|path| std::fs::read(path).ok()) {
            font.adopt(data, 0);
        }
        font
    }

    fn face(&self) -> Option<ttf_parser::Face<'_>> {
        let data = self.face_data.as_ref()?;
        ttf_parser::Face::parse(data.as_slice(), self.face_index).ok()
    }

    /// Текст целиком помещается в базовую латиницу?
    fn is_plain_ascii(text: &str) -> bool {
        text.chars().all(|c| (' '..='~').contains(&c))
    }

    /// Единицы шрифта → тысячные кегля, целые.
    fn thousandths(&self, units: i32) -> i32 {
        (units as f32 * 1000.0 / self.units_per_em).round() as i32
    }

    /// Включает внедрение шрифта с Unicode заранее, не дожидаясь текста.
    ///
    /// Обычно режим решается по всему тексту перед `install`: пока он
    /// укладывается в ASCII, хватает базового Helvetica. При потоковой записи
    /// (`pdfstream`) страница уходит на диск раньше, чем виден текст следующих,
    /// а операнды `Tj` обязаны с первой страницы быть в той кодировке, в какой
    /// шрифт в итоге встанет. Возвращает `false`, если внедрять нечего —
    /// системный шрифт не найден.
    pub fn require_unicode(&mut self) -> bool {
        self.embed.store(true, Ordering::Relaxed);
        self.face_data.is_some()
    }

    /// Переводит строку в глифы: прогоны Bidi, шейпинг по кускам.
    ///
    /// `None` — шрифта нет вовсе; тогда вызывающие обходятся грубой оценкой.
    ///
    /// Результат кэшируется: см. поле [`TextFont::shaped`]. Ключ — сам текст и
    /// направление, а значение — готовые глифы.
    fn shape(&self, text: &str, base_rtl: Option<bool>) -> Option<Vec<Placed>> {
        if let Some(cached) = self.cached_shape(text, base_rtl) {
            return Some(cached);
        }
        let shaped = self.shape_uncached(text, base_rtl)?;
        self.remember_shape(text, base_rtl, &shaped);
        Some(shaped)
    }

    /// Готовый шейпинг из кэша.
    fn cached_shape(&self, text: &str, base_rtl: Option<bool>) -> Option<Vec<Placed>> {
        let cache = self.shaped.lock().ok()?;
        cache.get(text, base_rtl)
    }

    /// Кладёт шейпинг в кэш.
    ///
    /// Кэш ограничен: книга на четыре тысячи страниц даёт десятки тысяч
    /// различных слов, и держать их все — значит держать в памяти то, что
    /// больше не понадобится. Переполнение не сбрасывает кэш целиком: свежая
    /// таблица становится прошлой, и слова из неё ещё находятся (см.
    /// [`ShapeCache`]).
    fn remember_shape(&self, text: &str, base_rtl: Option<bool>, shaped: &[Placed]) {
        let Ok(mut cache) = self.shaped.lock() else {
            return;
        };
        cache.insert(text, base_rtl, shaped);
    }

    /// Шейпинг без кэша: прогоны Bidi, шейпинг по кускам.
    fn shape_uncached(&self, text: &str, base_rtl: Option<bool>) -> Option<Vec<Placed>> {
        let data = self.face_data.as_ref()?;
        let font = self.shaper_font.as_ref()?;
        let face = ttf_parser::Face::parse(data.as_slice(), self.face_index).ok()?;
        let shaper_font = ShaperFont::new(font);
        let features = [
            Feature::new(Tag::new(b"liga"), 0, ..),
            Feature::new(Tag::new(b"clig"), 0, ..),
        ];

        let mut placed = Vec::new();
        for (run, rtl) in visual_runs(text, base_rtl) {
            let mut run_pieces = pieces(text, run);
            // Прогон справа налево выводится с конца: куски меняются местами,
            // а глифы внутри куска `harfrust` уже отдаёт в порядке отображения.
            if rtl {
                run_pieces.reverse();
            }
            for piece in run_pieces {
                self.shape_piece(&shaper_font, &face, &features, text, piece, rtl, &mut placed);
            }
        }
        Some(placed)
    }

    #[allow(clippy::too_many_arguments)]
    fn shape_piece(
        &self,
        shaper_font: &ShaperFont<'_, '_>,
        face: &ttf_parser::Face<'_>,
        features: &[Feature],
        text: &str,
        piece: Range<usize>,
        rtl: bool,
        out: &mut Vec<Placed>,
    ) {
        let slice = &text[piece.clone()];
        let mut buffer = Buffer::new();
        buffer.push_str(slice);
        buffer.guess_segment_properties();
        buffer.set_direction(if rtl {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        });
        // Глифы кладутся в сам буфер: отдельного результата у шейпинга больше
        // нет. Отказ — значит кусок не размечен вовсе, и текст в нём остаётся
        // несложенным, а не рассыпанным.
        if harfrust::shape(shaper_font, &mut buffer, ShapeOptions::new().features(features)).is_err() {
            return;
        }

        // Кластер — байтовое смещение начала в куске; конец — начало
        // следующего по тексту кластера.
        let mut starts: Vec<usize> = buffer.glyph_infos().iter().map(|info| info.cluster as usize).collect();
        starts.sort_unstable();
        starts.dedup();
        let end_of = |start: usize| {
            starts
                .iter()
                .find(|&&s| s > start)
                .copied()
                .unwrap_or(slice.len())
        };

        let first = out.len();
        for (info, position) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
            let gid = info.glyph_id as u16;
            let natural_units = face
                .glyph_hor_advance(ttf_parser::GlyphId(gid))
                .unwrap_or(0) as i32;
            let natural = self.thousandths(natural_units);
            // Поправка кернинга округляется отдельно: без кернинга продвижение
            // обязано совпасть с `/W` в точности, а не с точностью до единицы.
            let kern = self.thousandths(natural_units - position.x_advance);
            let start = info.cluster as usize;
            out.push(Placed {
                gid,
                natural,
                advance: natural - kern,
                x_offset: self.thousandths(position.x_offset),
                y_offset: self.thousandths(position.y_offset),
                cluster: piece.start + start..piece.start + end_of(start),
                first_in_cluster: false,
                meaning: String::new(),
            });
        }
        assign_meanings(&mut out[first..], text, face);
    }

    /// Регистрирует все глифы строки: для `/W`, `ToUnicode` и подмножества.
    /// Вызывать до `install`.
    pub fn prepare(&mut self, text: &str) {
        if self.always_embed || !Self::is_plain_ascii(text) {
            self.embed.store(true, Ordering::Relaxed);
        }
        // Направление абзаца строке неизвестно, а от него зависит, какие
        // скобки зеркалятся. Текст справа налево шейпится в обе стороны:
        // глиф, который понадобится `show_in`, обязан попасть в подмножество.
        let directions: &[Option<bool>] = if visual_runs(text, None).iter().any(|(_, rtl)| *rtl) {
            &[Some(false), Some(true)]
        } else {
            &[None]
        };
        for direction in directions {
            // Без кэша: здесь шейпится целый абзац, а кэш держит слова.
            // Абзац в нём — это память впустую и лишние копии глифов.
            let Some(glyphs) = self.shape_uncached(text, *direction) else { return };
            self.register(&glyphs);
        }
    }

    /// Запоминает глифы, которые пошли в набор: из них собирается подмножество
    /// шрифта, `/W` и `ToUnicode`.
    ///
    /// Запоминаются именно те глифы, которые рисуются: набор идёт раньше,
    /// чем шрифт встанет в документ, и всё, что не попало сюда, ушло бы в
    /// документ пустым прямоугольником.
    fn register(&self, glyphs: &[Placed]) {
        let Ok(mut used) = self.used.lock() else {
            return;
        };
        for glyph in glyphs {
            let entry = used
                .entry(glyph.gid)
                .or_insert((glyph.natural, String::new()));
            if entry.1.is_empty() {
                entry.1 = glyph.meaning.clone();
            }
        }
    }

    /// Внедрять шрифт всегда.
    ///
    /// Решение принимается до набора: строки в документе пишутся либо кодами
    /// символов (базовый шрифт), либо номерами глифов (подмножество), и
    /// поменять это на ходу нельзя — ранее записанные строки останутся в
    /// чужой кодировке.
    pub fn embed_always(&mut self) {
        self.embed.store(true, Ordering::Relaxed);
    }

    /// Ширина строки в пунктах при заданном кегле — ровно та, что нарисует
    /// [`TextFont::show`].
    pub fn width(&self, text: &str, size: f32) -> f32 {
        match self.shape(text, None) {
            Some(glyphs) => glyphs.iter().map(|g| g.advance).sum::<i32>() as f32 / 1000.0 * size,
            // Шрифт не найден — грубая, но предсказуемая оценка.
            None => text.chars().count() as f32 * size * 0.5,
        }
    }

    /// Сколько глифов нарисует строка. `Tc` добавляется после каждого, и у
    /// арабского «лям-алиф» глиф один на две буквы.
    pub fn glyph_count(&self, text: &str) -> usize {
        match self.shape(text, None) {
            Some(glyphs) => glyphs.len(),
            None => text.chars().count(),
        }
    }

    /// Жадный перенос абзаца в строки не шире `width` при кегле `size`.
    ///
    /// Строки рвутся в тех же местах, что и у перевода ([`break_points`]): в
    /// тексте с пробелами — по словам, у иероглифов — между знаками. Пробелы
    /// сводятся к одному, на концах строк их нет. Кусок шире строки встаёт на
    /// отдельную строку целиком: резать слова мы не умеем, а терять нельзя.
    ///
    /// Неразрывные пробелы остаются как набраны: «10 кг», «т. е.», «№ 5» по
    /// строкам не рвутся. `split_whitespace`, стоявший здесь раньше, считал их
    /// обычными и сводил к пробелу, после которого перенос разрешён, — а узкий
    /// U+202F заодно терял свою ширину. Глифа U+202F нет в Courier New и в
    /// шрифтах для иероглифов, но `.notdef` от этого не будет: `harfrust`, как
    /// и HarfBuzz, рисует такой пробел глифом обычного в половину ширины.
    pub fn wrap(&self, paragraph: &str, size: f32, width: f32) -> Vec<String> {
        let text = paragraph
            .split(is_break_space)
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let pieces = wrap_pieces(&text, |piece| self.width(piece, size));
        first_fit(pieces.len(), |line| WrapPiece::line_width(&pieces[line]) <= width)
            .into_iter()
            .map(|line| text[pieces[line.start].start..pieces[line.end - 1].end].to_string())
            .collect()
    }

    pub fn ascent(&self, size: f32) -> f32 {
        self.ascender / 1000.0 * size
    }

    /// Глубина выносных элементов: число отрицательное, как в самом шрифте.
    pub fn descent(&self, size: f32) -> f32 {
        self.descender / 1000.0 * size
    }

    pub fn cap_height(&self, size: f32) -> f32 {
        self.cap_height / 1000.0 * size
    }

    /// Операторы, рисующие строку: `Tj`, если поправок нет, иначе `TJ` с
    /// кернингом и, у диакритики, `Ts`. Ставить внутри `BT…ET` после `Tf`
    /// того же кегля — от него зависит подъём диакритики.
    pub fn show(&self, text: &str, size: f32) -> Vec<Operation> {
        self.show_in(text, size, None)
    }

    /// То же, в абзаце известного направления (`Some(true)` — справа налево).
    pub fn show_in(&self, text: &str, size: f32, base_rtl: Option<bool>) -> Vec<Operation> {
        let (Some(glyphs), Some(face)) = (self.shape(text, base_rtl), self.face()) else {
            return vec![Operation::new("Tj", vec![self.fallback_operand(text)])];
        };
        // Глифы, которые сейчас рисуются, обязаны попасть в подмножество:
        // набор идёт раньше, чем шрифт встанет в документ.
        self.register(&glyphs);
        let embed = self.embed.load(Ordering::Relaxed);
        let format = if embed {
            StringFormat::Hexadecimal
        } else {
            StringFormat::Literal
        };
        let mut emitter = Emitter::new(format, size);
        for glyph in &glyphs {
            if embed {
                emitter.glyph(&glyph.gid.to_be_bytes(), glyph.natural, glyph);
            } else if glyph.first_in_cluster {
                // Базовый шрифт пишет коды символов, и ширина кода — ширина
                // символа, а не глифа. Метрики те же: Arial совместим с
                // Helvetica по ширинам.
                let bytes: Vec<u8> = text[glyph.cluster.clone()]
                    .chars()
                    .map(|c| if (' '..='~').contains(&c) { c as u8 } else { b'?' })
                    .collect();
                let natural = bytes
                    .iter()
                    .map(|&b| {
                        let units = face
                            .glyph_index(b as char)
                            .and_then(|g| face.glyph_hor_advance(g))
                            .unwrap_or(0);
                        self.thousandths(units as i32)
                    })
                    .sum();
                emitter.glyph(&bytes, natural, glyph);
            } else {
                emitter.glyph(&[], 0, glyph);
            }
        }
        emitter.finish()
    }

    /// Операнд на случай, когда шрифта нет вовсе.
    fn fallback_operand(&self, text: &str) -> Object {
        if !self.embed.load(Ordering::Relaxed) {
            let bytes: Vec<u8> = text
                .chars()
                .map(|c| if (' '..='~').contains(&c) { c as u8 } else { b'?' })
                .collect();
            return Object::String(bytes, StringFormat::Literal);
        }
        Object::String(vec![0; text.chars().count() * 2], StringFormat::Hexadecimal)
    }

    /// Записывает шрифт в документ и возвращает id объекта `/Font`.
    pub fn install(&self, doc: &mut Document) -> AppResult<ObjectId> {
        if !self.embed.load(Ordering::Relaxed) {
            return Ok(doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => Object::Name(self.family.standard_base().as_bytes().to_vec()),
                "Encoding" => "WinAnsiEncoding",
            }));
        }

        let data = self
            .face_data
            .as_deref()
            .map(|bytes| bytes.as_slice())
            .ok_or_else(|| AppError::msg("Системный шрифт с поддержкой Unicode не найден"))?;
        let program = self.program(data)?;

        // Подмножество по спецификации (PDF 32000-1, 9.6.4) помечается шестью
        // прописными буквами перед именем: два разных подмножества одного
        // шрифта в одном документе иначе считались бы одним шрифтом.
        let name = if program.subset {
            format!("{}+{}", self.subset_tag(), self.ps_name)
        } else {
            self.ps_name.clone()
        };

        // --- Файл шрифта ---
        let mut font_file = Stream::new(
            dictionary! { "Length1" => Object::Integer(program.bytes.len() as i64) },
            program.bytes,
        );
        let _ = font_file.compress();
        let font_file_id = doc.add_object(font_file);

        // --- Дескриптор ---
        // Flags: бит 3 (значение 4) — Symbolic. Для Identity-H это корректная
        // пометка: соответствие «код → символ» задаётся не встроенной таблицей
        // cmap, а нашим ToUnicode.
        let flags = 4 | if self.family.is_serif() { 2 } else { 0 };
        let descriptor_id = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => Object::Name(name.clone().into_bytes()),
            "Flags" => Object::Integer(flags),
            "FontBBox" => vec![
                Object::Integer(self.bbox.0), Object::Integer(self.bbox.1),
                Object::Integer(self.bbox.2), Object::Integer(self.bbox.3),
            ],
            "ItalicAngle" => Object::Integer(self.italic_angle),
            "Ascent" => Object::Integer(self.ascender as i64),
            "Descent" => Object::Integer(self.descender as i64),
            "CapHeight" => Object::Integer(self.cap_height as i64),
            "StemV" => Object::Integer(80),
            "FontFile2" => Object::Reference(font_file_id),
        });

        // Код в строке — номер глифа в исходном шрифте. У подмножества номера
        // другие, и таблица переводит одни в другие.
        let cid_to_gid = match program.cid_to_gid {
            Some(map) => {
                let mut stream = Stream::new(dictionary! {}, map);
                let _ = stream.compress();
                Object::Reference(doc.add_object(stream))
            }
            None => Object::Name(b"Identity".to_vec()),
        };

        // --- Потомок CIDFontType2 ---
        let cid_font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => Object::Name(name.clone().into_bytes()),
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::String(b"Adobe".to_vec(), StringFormat::Literal),
                "Ordering" => Object::String(b"Identity".to_vec(), StringFormat::Literal),
                "Supplement" => 0,
            },
            "FontDescriptor" => Object::Reference(descriptor_id),
            "DW" => Object::Integer(1000),
            "W" => Object::Array(self.widths_array()),
            "CIDToGIDMap" => cid_to_gid,
        });

        let to_unicode_id = doc.add_object(Stream::new(dictionary! {}, self.to_unicode_cmap()));

        Ok(doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => Object::Name(name.into_bytes()),
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![Object::Reference(cid_font_id)],
            "ToUnicode" => Object::Reference(to_unicode_id),
        }))
    }

    /// Файл шрифта для внедрения: подмножество, если лицензия его разрешает.
    fn program(&self, data: &[u8]) -> AppResult<Program> {
        let face = ttf_parser::Face::parse(data, self.face_index)
            .map_err(|error| AppError::msg(format!("Шрифт не читается: {error}")))?;
        let collection = ttf_parser::fonts_in_collection(data).is_some();
        let allowed = face
            .tables()
            .os2
            .map(|os2| os2.is_subsetting_allowed())
            .unwrap_or(true);

        // Подмножество запрещено: одиночный файл идёт как есть, а из
        // коллекции шрифт извлекается целиком — всеми глифами.
        if !allowed && !collection {
            return Ok(Program::whole(data.to_vec()));
        }
        let used = self.used.lock().ok();
        let glyphs: Vec<u16> = if allowed {
            used.as_ref()
                .map(|map| map.keys().copied().collect())
                .unwrap_or_default()
        } else {
            (0..face.number_of_glyphs()).collect()
        };
        let remapper = subsetter::GlyphRemapper::new_from_glyphs_sorted(&glyphs);
        match subsetter::subset(data, self.face_index, &remapper) {
            Ok(bytes) => {
                let top = used
                    .as_ref()
                    .and_then(|map| map.keys().next_back().copied())
                    .unwrap_or(0) as usize;
                let mut map = vec![0u8; (top + 1) * 2];
                if let Some(used) = used.as_ref() {
                    for &gid in used.keys() {
                        let new = remapper.get(gid).unwrap_or(0);
                        map[gid as usize * 2..gid as usize * 2 + 2].copy_from_slice(&new.to_be_bytes());
                    }
                }
                Ok(Program {
                    bytes,
                    cid_to_gid: Some(map),
                    subset: allowed,
                })
            }
            // Одиночный файл годится и целиком — лишь бы документ собрался.
            Err(error) if !collection => {
                log::warn!("Подмножество шрифта {} не собралось: {error}", self.ps_name);
                Ok(Program::whole(data.to_vec()))
            }
            Err(error) => Err(AppError::msg(format!(
                "Шрифт {} не извлекается из коллекции: {error}",
                self.ps_name
            ))),
        }
    }

    /// Метка подмножества: шесть прописных, одинаковые для одного набора
    /// глифов — повторная сборка того же документа даёт тот же файл.
    fn subset_tag(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let glyphs: Vec<u16> = self
            .used
            .lock()
            .map(|map| map.keys().copied().collect())
            .unwrap_or_default();
        let bytes = self
            .ps_name
            .bytes()
            .chain(glyphs.iter().flat_map(|gid| gid.to_be_bytes()));
        for byte in bytes {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        (0..6)
            .map(|_| {
                let letter = (b'A' + (hash % 26) as u8) as char;
                hash /= 26;
                letter
            })
            .collect()
    }

    /// `/W` в компактной форме: подряд идущие глифы группируются в один блок.
    fn widths_array(&self) -> Vec<Object> {
        let mut out: Vec<Object> = Vec::new();
        let mut run_start: Option<u16> = None;
        let mut run: Vec<Object> = Vec::new();
        let mut prev: u16 = 0;
        let used: Vec<(u16, i32)> = self
            .used
            .lock()
            .map(|map| map.iter().map(|(&gid, (width, _))| (gid, *width)).collect())
            .unwrap_or_default();

        for (gid, width) in &used {
            let gid = *gid;
            let w = Object::Integer(*width as i64);
            match run_start {
                Some(_) if gid == prev.wrapping_add(1) => run.push(w),
                Some(start) => {
                    out.push(Object::Integer(start as i64));
                    out.push(Object::Array(std::mem::take(&mut run)));
                    run_start = Some(gid);
                    run.push(w);
                }
                None => {
                    run_start = Some(gid);
                    run.push(w);
                }
            }
            prev = gid;
        }
        if let Some(start) = run_start {
            out.push(Object::Integer(start as i64));
            out.push(Object::Array(run));
        }
        out
    }

    /// Обратная таблица «идентификатор глифа → Unicode»: без неё текст в PDF
    /// нельзя ни скопировать, ни найти поиском.
    ///
    /// Значение — строка, а не символ: арабское «лям-алиф» — один глиф на две
    /// буквы. Глиф `.notdef` таблица не описывает: им рисуются все символы,
    /// которых в шрифте нет, и любой ответ был бы неверен для остальных.
    fn to_unicode_cmap(&self) -> Vec<u8> {
        let mut s = String::from(
            "/CIDInit /ProcSet findresource begin\n\
             12 dict begin\n\
             begincmap\n\
             /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
             /CMapName /Adobe-Identity-UCS def\n\
             /CMapType 2 def\n\
             1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
        );

        let used: Vec<(u16, String)> = self
            .used
            .lock()
            .map(|map| {
                map.iter()
                    .map(|(&gid, (_, meaning))| (gid, meaning.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let entries: Vec<(u16, &str)> = used
            .iter()
            .filter(|(gid, meaning)| *gid != 0 && !meaning.is_empty())
            .map(|(gid, meaning)| (*gid, meaning.as_str()))
            .collect();
        // Спецификация ограничивает блок bfchar сотней записей.
        for chunk in entries.chunks(100) {
            s.push_str(&format!("{} beginbfchar\n", chunk.len()));
            for (gid, meaning) in chunk {
                let hex: String = meaning.encode_utf16().map(|u| format!("{u:04X}")).collect();
                s.push_str(&format!("<{gid:04X}> <{hex}>\n"));
            }
            s.push_str("endbfchar\n");
        }

        s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        s.into_bytes()
    }
}

/// Файл шрифта, подготовленный к внедрению.
struct Program {
    bytes: Vec<u8>,
    /// Таблица `CIDToGIDMap`; `None` — номера совпадают (`/Identity`).
    cid_to_gid: Option<Vec<u8>>,
    /// Подмножество — тогда имени нужна метка.
    subset: bool,
}

impl Program {
    fn whole(bytes: Vec<u8>) -> Program {
        Program {
            bytes,
            cid_to_gid: None,
            subset: false,
        }
    }
}

/// Раздаёт глифам кластера их значение для `ToUnicode`.
///
/// Глиф, который `cmap` даёт какой-то букве кластера, означает эту букву —
/// это обычный случай и диакритика. Остальное (арабские формы, лигатуры,
/// недостающие в шрифте знаки) целиком достаётся первому глифу без значения.
fn assign_meanings(glyphs: &mut [Placed], text: &str, face: &ttf_parser::Face<'_>) {
    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut order: Vec<usize> = Vec::new();
    for (index, glyph) in glyphs.iter().enumerate() {
        let members = clusters.entry(glyph.cluster.start).or_default();
        if members.is_empty() {
            order.push(glyph.cluster.start);
        }
        members.push(index);
    }
    for start in order {
        let members = &clusters[&start];
        glyphs[members[0]].first_in_cluster = true;
        let chars: Vec<char> = text[glyphs[members[0]].cluster.clone()].chars().collect();
        let mut claimed = vec![false; chars.len()];
        for &index in members {
            let gid = glyphs[index].gid;
            let found = chars.iter().enumerate().position(|(k, c)| {
                !claimed[k] && face.glyph_index(*c).map(|g| g.0) == Some(gid) && gid != 0
            });
            if let Some(k) = found {
                claimed[k] = true;
                glyphs[index].meaning = chars[k].to_string();
            }
        }
        let rest: String = chars
            .iter()
            .zip(&claimed)
            .filter(|(_, claimed)| !**claimed)
            .map(|(c, _)| *c)
            .collect();
        if rest.is_empty() {
            continue;
        }
        if let Some(&index) = members.iter().find(|&&index| glyphs[index].meaning.is_empty()) {
            glyphs[index].meaning = rest;
        }
    }
}

/// Собирает операторы строки из глифов.
///
/// Кернинг — числа внутри `TJ`: число вычитается из позиции, то есть
/// положительное сдвигает влево. Подъём диакритики — `Ts`, потому что `TJ`
/// двигает только по горизонтали.
struct Emitter {
    format: StringFormat,
    size: f32,
    ops: Vec<Operation>,
    parts: Vec<Object>,
    run: Vec<u8>,
    /// Число, которое надо вычесть из позиции перед следующим кодом, чтобы
    /// перо просмотрщика встало туда, где его ждёт шейпинг.
    pending: i32,
    rise: i32,
}

impl Emitter {
    fn new(format: StringFormat, size: f32) -> Emitter {
        Emitter {
            format,
            size,
            ops: Vec::new(),
            parts: Vec::new(),
            run: Vec::new(),
            pending: 0,
            rise: 0,
        }
    }

    /// Один глиф: `code` — что писать в строку (пусто — ничего, глиф уже
    /// представлен кодом своего кластера), `natural` — ширина этого кода в
    /// шрифте документа.
    fn glyph(&mut self, code: &[u8], natural: i32, glyph: &Placed) {
        if code.is_empty() {
            // Просмотрщик на месте, а строка ушла вперёд.
            self.pending -= glyph.advance;
            return;
        }
        if glyph.y_offset != self.rise {
            self.flush_array();
            self.rise = glyph.y_offset;
            self.ops.push(Operation::new(
                "Ts",
                vec![Object::Real(self.rise as f32 / 1000.0 * self.size)],
            ));
        }
        let shift = self.pending - glyph.x_offset;
        if shift != 0 {
            self.flush_run();
            self.parts.push(Object::Integer(shift as i64));
        }
        self.run.extend_from_slice(code);
        // После кода перо просмотрщика ушло на `natural` от места глифа, а
        // строка — на `advance` от места до сдвига.
        self.pending = glyph.x_offset + natural - glyph.advance;
    }

    fn flush_run(&mut self) {
        if !self.run.is_empty() {
            self.parts.push(Object::String(std::mem::take(&mut self.run), self.format));
        }
    }

    fn flush_array(&mut self) {
        self.flush_run();
        if self.parts.is_empty() {
            return;
        }
        let parts = std::mem::take(&mut self.parts);
        if parts.len() == 1 && matches!(parts[0], Object::String(..)) {
            self.ops.push(Operation::new("Tj", parts));
        } else {
            self.ops.push(Operation::new("TJ", vec![Object::Array(parts)]));
        }
    }

    fn finish(mut self) -> Vec<Operation> {
        self.flush_array();
        // Подъём — текстовое состояние, оно пережило бы строку.
        if self.rise != 0 {
            self.ops.push(Operation::new("Ts", vec![Object::Integer(0)]));
        }
        self.ops
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кэш шейпинга держит два поколения: слово из прошлой таблицы ещё
    /// находится, а встреченное снова возвращается в свежую.
    ///
    /// Раньше переполнение сбрасывало кэш целиком, и частотные слова
    /// шейпились заново по несколько раз за книгу.
    #[test]
    fn кэш_шейпинга_держит_два_поколения() {
        let mut cache = ShapeCache::default();
        cache.insert("частое", None, &[]);
        assert!(cache.get("частое", None).is_some(), "слово должно лежать в кэше");

        // Заполняем свежую таблицу до предела: следующее слово её переполнит.
        for index in 0..SHAPE_CACHE_LIMIT {
            cache.insert(&format!("редкое-{index}"), None, &[]);
        }
        assert!(
            cache.get("частое", None).is_some(),
            "слово из прошлой таблицы должно ещё находиться"
        );

        // Повторная встреча возвращает слово в свежую таблицу.
        cache.insert("частое", None, &[]);
        assert!(cache.current.contains_key("частое"), "слово должно вернуться в свежую");
        assert!(!cache.previous.contains_key("частое"), "дубликат в прошлой не нужен");
    }

    #[test]
    fn a_named_font_is_told_apart_from_a_generic_one() {
        assert_eq!(parse_named("Times New Roman|bold|italic"), Some(("Times New Roman".into(), true, true)));
        assert_eq!(parse_named("Arial|"), Some(("Arial".into(), false, false)));
        // Без черты — прежнее имя обобщённой гарнитуры, его разбирает
        // `FontFamily::parse`.
        assert_eq!(parse_named("serif-bold"), None);
        assert_eq!(parse_named("|bold"), None);
    }

    /// Times New Roman и Arial стоят в любой Windows — на них и проверяем,
    /// что список собирается из настоящей папки шрифтов, а выбранный шрифт
    /// внедряется, даже когда текст чисто латинский.
    #[cfg(windows)]
    #[test]
    fn times_new_roman_is_found_and_embedded_by_name() {
        let families = system_families();
        let times = families
            .iter()
            .find(|family| family.name == "Times New Roman")
            .expect("Times New Roman обязан найтись в папке шрифтов");
        assert!(times.bold && times.italic, "у Times New Roman есть все четыре начертания");
        assert!(families.iter().any(|family| family.name == "Arial"));

        let mut font = TextFont::load_named("Times New Roman|bold");
        font.prepare("Latin only");
        assert!(
            font.embed.load(Ordering::Relaxed),
            "названный шрифт обязан внедряться и под латиницу"
        );
        assert!(font.ps_name.contains("TimesNewRoman"), "{}", font.ps_name);
        assert!(font.ps_name.contains("Bold"), "взято не то начертание: {}", font.ps_name);

        // Шрифта нет — остаётся похожая обобщённая гарнитура, а не отказ.
        let fallback = TextFont::load_named("Шрифт, которого нет|bold");
        assert!(!fallback.always_embed);
        assert_eq!(fallback.family, FontFamily::SansBold);
    }

    #[test]
    fn the_language_picks_the_writing() {
        assert_eq!(Writing::of_language("zh"), Writing::Chinese);
        assert_eq!(Writing::of_language("zh-TW"), Writing::Chinese);
        assert_eq!(Writing::of_language("ja"), Writing::Japanese);
        assert_eq!(Writing::of_language("ko"), Writing::Korean);
        assert_eq!(Writing::of_language("ru"), Writing::Common);
        assert_eq!(Writing::of_language("ar"), Writing::Common);

        assert_eq!(Writing::of_text("人工智能"), Writing::Chinese);
        assert_eq!(Writing::of_text("日本語のテキスト"), Writing::Japanese);
        assert_eq!(Writing::of_text("한국어 텍스트"), Writing::Korean);
        assert_eq!(Writing::of_text("Привет, world"), Writing::Common);
    }

    #[test]
    fn cjk_text_breaks_between_characters_and_latin_only_at_spaces() {
        let text = "Санкт-Петербург стоит";
        let points = break_points(text);
        assert_eq!(points, vec!["Санкт-Петербург ".len(), text.len()]);

        // Иероглифы переносятся поштучно, но «。» и закрывающая скобка строку
        // не начинают, а открывающая не заканчивает.
        let text = "人工（智能）。表";
        let cuts: Vec<&str> = {
            let mut last = 0;
            break_points(text)
                .into_iter()
                .map(|at| {
                    let piece = &text[last..at];
                    last = at;
                    piece
                })
                .collect()
        };
        assert_eq!(cuts, vec!["人", "工", "（智", "能）。", "表"]);
    }

    #[test]
    fn pieces_split_at_spaces_and_between_ideographs_only() {
        let text = "PDF-файл 人工 x";
        let cut: Vec<&str> = pieces(text, 0..text.len()).into_iter().map(|r| &text[r]).collect();
        assert_eq!(cut, vec!["PDF-файл", " ", "人", "工", " ", "x"]);
        // Селектор варианта остаётся со своим иероглифом.
        let text = "葛\u{E0100}飾";
        let cut: Vec<&str> = pieces(text, 0..text.len()).into_iter().map(|r| &text[r]).collect();
        assert_eq!(cut, vec!["葛\u{E0100}", "飾"]);
    }

    /// Куски для переноса: слово отдельно от пробелов за ним, неразрывный
    /// пробел — внутри слова, отступ — кусок с пустым словом. Мерка — число
    /// знаков, так ширины считаются в уме.
    #[test]
    fn wrap_pieces_keep_words_apart_from_the_spaces_after_them() {
        let text = "  10\u{00A0}кг\tи  人工";
        let pieces = wrap_pieces(text, |s| s.chars().count() as f32);
        let cut: Vec<(&str, &str)> =
            pieces.iter().map(|p| (&text[p.start..p.end], &text[p.end..p.gap_end])).collect();
        assert_eq!(
            cut,
            vec![("", "  "), ("10\u{00A0}кг", "\t"), ("и", "  "), ("人", ""), ("工", "")]
        );
        // Табуляция и двойной пробел рисуются обычными пробелами по счёту.
        let widths: Vec<(f32, f32)> = pieces.iter().map(|p| (p.width, p.gap)).collect();
        assert_eq!(widths, vec![(0.0, 2.0), (5.0, 1.0), (1.0, 2.0), (1.0, 0.0), (1.0, 0.0)]);
        // Пробелы за последним куском строки в ширину не идут.
        assert_eq!(WrapPiece::line_width(&pieces[1..3]), 5.0 + 1.0 + 1.0);
        assert_eq!(WrapPiece::line_width(&[]), 0.0);
        assert!(wrap_pieces("", |_| 1.0).is_empty());
    }

    /// Жадный перенос: кусок идёт в строку, пока она проходит проверку, — и
    /// строка ровно в предел тоже проходит. Кусок, не проходящий и в
    /// одиночку, встаёт на свою строку: терять текст нельзя.
    #[test]
    fn first_fit_is_greedy_and_never_loses_a_piece() {
        // Слова в 2, 2, 6, 1 и 1 знак через пробел, строка — 5 знаков.
        let words = [2.0f32, 2.0, 6.0, 1.0, 1.0];
        let line = |r: Range<usize>| words[r.clone()].iter().sum::<f32>() + (r.len() - 1) as f32;
        let lines = first_fit(words.len(), |r| line(r) <= 5.0);
        assert_eq!(lines, vec![0..2, 2..3, 3..5]);

        assert!(first_fit(0, |_| true).is_empty());
        assert_eq!(first_fit(3, |_| true), vec![0..3]);
        // Одиночный кусок не проверяется вовсе: строка без него осталась бы
        // пустой, и перенос не сдвинулся бы с места.
        let lone = first_fit(3, |r| {
            assert!(r.len() > 1, "одиночный кусок проверять незачем: {r:?}");
            false
        });
        assert_eq!(lone, vec![0..1, 1..2, 2..3]);
    }

    #[test]
    fn arabic_is_rtl_and_joins_letters() {
        assert!(is_rtl("مرحبا بالعالم"));
        assert!(is_rtl("123 مرحبا"), "цифры нейтральны, решает первая буква");
        assert!(!is_rtl("Hello مرحبا"));
        assert!(joins_letters("كتاب"));
        assert!(!joins_letters("Книга"));
        assert!(!joins_letters("שלום"), "иврит пишется раздельно");
    }

    /// Все проверки ниже — на настоящем Arial: шейпинг без таблиц шрифта
    /// проверять не на чем.
    #[cfg(windows)]
    fn arial() -> TextFont {
        let font = TextFont::load(FontFamily::Sans);
        assert!(font.face_data.is_some(), "Arial обязан найтись в папке шрифтов");
        font
    }

    #[cfg(windows)]
    #[test]
    fn width_is_additive_over_the_pieces_a_line_is_built_from() {
        let font = arial();
        let line = "Результаты AVATAR исследования, Тверь";
        let sum: f32 = line.split(' ').map(|word| font.width(word, 10.0)).sum::<f32>()
            + 3.0 * font.width(" ", 10.0);
        assert!((font.width(line, 10.0) - sum).abs() < 1e-4, "{} против {sum}", font.width(line, 10.0));
        assert_eq!(font.glyph_count(line), line.chars().count(), "без лигатур глиф на букву");
    }

    /// Ширина, которую обещает `width`, — ровно то, что нарисует поток:
    /// сумма `/W` минус числа внутри `TJ`.
    #[cfg(windows)]
    #[test]
    fn the_stream_advances_exactly_by_the_promised_width() {
        let mut font = arial();
        let line = "ТОВАРИЩ Уважаемый Гость, AVATAR";
        font.prepare(line);
        let ops = font.show(line, 10.0);
        let widths: HashMap<u16, i32> = font
            .used
            .lock()
            .unwrap()
            .iter()
            .map(|(&g, (w, _))| (g, *w))
            .collect();
        let mut drawn = 0i32;
        let mut adjusted = false;
        for op in &ops {
            let items: Vec<Object> = match op.operator.as_str() {
                "Tj" => op.operands.clone(),
                "TJ" => op.operands[0].as_array().unwrap().clone(),
                other => panic!("неожиданный оператор {other}"),
            };
            for item in items {
                match item {
                    Object::String(bytes, _) => {
                        for pair in bytes.chunks(2) {
                            drawn += widths[&u16::from_be_bytes([pair[0], pair[1]])];
                        }
                    }
                    Object::Integer(n) => {
                        drawn -= n as i32;
                        adjusted = true;
                    }
                    other => panic!("неожиданный операнд {other:?}"),
                }
            }
        }
        assert!(adjusted, "в этой строке у Arial есть кернинг — «AV», «То», «Ув»");
        let promised = font.width(line, 1000.0);
        assert!((drawn as f32 - promised).abs() < 1e-3, "поток {drawn}, обещано {promised}");
    }

    /// Арабская строка выходит в порядке отображения и контекстными формами:
    /// последнее слово логического порядка — первым слева.
    #[cfg(windows)]
    #[test]
    fn arabic_comes_out_shaped_and_right_to_left() {
        let mut font = arial();
        let text = "مرحبا بالعالم";
        font.prepare(text);
        let glyphs = font.shape(text, None).unwrap();
        let face = font.face().unwrap();
        let isolated: Vec<u16> = text.chars().map(|c| face.glyph_index(c).unwrap().0).collect();
        let forms = glyphs.iter().zip(isolated.iter().rev()).filter(|(g, i)| g.gid != **i).count();
        assert!(forms >= 8, "контекстные формы не подставились: отличаются только {forms}");
        // Слева — конец текста: кластеры убывают.
        let clusters: Vec<usize> = glyphs.iter().map(|g| g.cluster.start).collect();
        assert!(clusters.windows(2).all(|w| w[0] >= w[1]), "{clusters:?}");
        // Всякая буква, кроме пробела, названа в `ToUnicode`.
        let named: String = glyphs
            .iter()
            .rev()
            .map(|g| font.used.lock().unwrap()[&g.gid].1.clone())
            .collect();
        assert_eq!(named.replace(' ', ""), text.replace(' ', ""));
    }

    #[cfg(windows)]
    #[test]
    fn the_subset_is_small_and_maps_the_original_glyph_numbers() {
        let mut font = arial();
        font.prepare("Съешь же ещё этих мягких французских булок");
        let data = font.face_data.clone().unwrap();
        let program = font.program(data.as_slice()).unwrap();
        assert!(program.subset);
        assert!(
            program.bytes.len() * 10 < data.len(),
            "подмножество {} Б от {} Б",
            program.bytes.len(),
            data.len()
        );
        let subset = ttf_parser::Face::parse(&program.bytes, 0).expect("подмножество разбирается");
        let map = program.cid_to_gid.unwrap();
        let original = ttf_parser::Face::parse(&data, 0).unwrap();
        for c in "Съешь".chars() {
            let old = original.glyph_index(c).unwrap().0;
            let new = u16::from_be_bytes([map[old as usize * 2], map[old as usize * 2 + 1]]);
            assert_ne!(new, 0, "глиф «{c}» не попал в подмножество");
            assert_eq!(
                subset.glyph_hor_advance(ttf_parser::GlyphId(new)),
                original.glyph_hor_advance(ttf_parser::GlyphId(old)),
                "под номером {new} лежит не «{c}»"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_chinese_font_is_taken_from_a_collection_and_subset() {
        let mut font = TextFont::load_for(FontFamily::Sans, Writing::Chinese);
        let text = "人工智能翻译";
        font.prepare(text);
        let face = font.face().expect("шрифт для иероглифов обязан найтись");
        assert!(text.chars().all(|c| face.glyph_index(c).is_some()));
        assert!(
            font.embed.load(Ordering::Relaxed),
            "шрифт иероглифов внедряется всегда"
        );
        let data = font.face_data.clone().unwrap();
        let program = font.program(data.as_slice()).unwrap();
        assert!(program.bytes.len() < 200_000, "{} Б", program.bytes.len());
    }

    /// Водяной знак по-китайски обобщённой гарнитурой, а равно и названным
    /// шрифтом без иероглифов, получает шрифт письменности; русский текст и
    /// названный шрифт с нужными знаками остаются при своём.
    #[cfg(windows)]
    #[test]
    fn the_text_decides_when_a_font_lacks_its_characters() {
        let face_name = |font: &TextFont| font.ps_name.clone();
        assert!(face_name(&TextFont::load_named_for("sans-bold", "人工智能")).contains("YaHei"));
        assert!(face_name(&TextFont::load_named_for("Arial|", "人工智能")).contains("YaHei"));
        assert!(face_name(&TextFont::load_named_for("serif", "日本語のテキスト")).contains("Yu"));
        assert!(face_name(&TextFont::load_named_for("sans", "한국어")).contains("Malgun"));
        assert!(face_name(&TextFont::load_named_for("sans", "Секретно")).contains("Arial"));
        assert!(face_name(&TextFont::load_named_for("Arial|bold", "Секретно")).contains("Arial"));
    }

    /// Перенос по-прежнему словный в тексте с пробелами и поштучный у
    /// иероглифов; кусок шире строки не теряется.
    #[cfg(windows)]
    #[test]
    fn wrapping_follows_the_break_points() {
        let font = arial();
        let lines = font.wrap("один  два три\nот", 10.0, font.width("один два три", 10.0) + 0.01);
        assert_eq!(lines, vec!["один два три", "от"]);
        let long = "Санкт-Петербург";
        assert_eq!(font.wrap(long, 10.0, 5.0), vec![long], "слово не режется по дефису");

        let cjk = TextFont::load_for(FontFamily::Sans, Writing::Chinese);
        let one = cjk.width("人", 10.0);
        // Поштучный перенос дал бы «人工智能» и «。翻译»; точка строку не
        // начинает и уходит вместе со знаком перед ней.
        let lines = cjk.wrap("人工智能。翻译", 10.0, one * 4.0 + 0.01);
        assert_eq!(lines, vec!["人工智", "能。翻译"]);
        assert!(lines.iter().all(|line| !line.contains(' ')));
    }

    /// Неразрывный пробел — обычный (U+00A0) и узкий (U+202F) — держит
    /// связку: «10 кг» не рвётся по строкам и доходит до строки как набран.
    #[cfg(windows)]
    #[test]
    fn wrapping_keeps_no_break_spaces_together() {
        let font = arial();
        // Строка впритык под «масса 10»: с обычным пробелом «кг» уходит на
        // следующую строку — значит, проверка ниже не пустая.
        let width = font.width("масса 10", 10.0) + 0.01;
        assert_eq!(font.wrap("масса 10 кг ровно", 10.0, width)[0], "масса 10");
        for tie in ['\u{00A0}', '\u{202F}'] {
            let tied = format!("10{tie}кг");
            let lines = font.wrap(&format!("масса  {tied}\tровно"), 10.0, width);
            assert_eq!(lines[0], "масса", "{tie:?}: {lines:?}");
            assert!(lines[1].starts_with(&tied), "{tie:?}: {lines:?}");
        }
        // Сам знак сохраняется: раньше он становился обычным пробелом.
        assert_eq!(font.wrap("№\u{00A0}5", 10.0, 100.0), vec!["№\u{00A0}5"]);
    }

    /// Узкого неразрывного пробела нет в шрифтах для иероглифов (и в Courier
    /// New). `harfrust` рисует его глифом пробела в половину ширины, а не
    /// `.notdef`, — на этом держится то, что `wrap` оставляет его в строке.
    #[cfg(windows)]
    #[test]
    fn a_narrow_no_break_space_the_font_lacks_is_half_a_space() {
        let cjk = TextFont::load_for(FontFamily::Sans, Writing::Chinese);
        let face = cjk.face().expect("шрифт для китайского обязан найтись");
        assert!(
            face.glyph_index('\u{202F}').is_none(),
            "у шрифта появился свой узкий пробел — тест больше ничего не проверяет"
        );
        let space = cjk.shape(" ", None).expect("шейпинг").remove(0);
        let narrow = cjk.shape("\u{202F}", None).expect("шейпинг").remove(0);
        assert_eq!(narrow.gid, space.gid, "не .notdef, а пробел");
        assert!(
            (narrow.advance * 2 - space.advance).abs() <= 1,
            "{} против {}",
            narrow.advance,
            space.advance
        );
    }
}
