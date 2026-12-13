//! Приватность: умная анонимизация и глубокая очистка метаданных.
//!
//! ## Чем это отличается от «нарисовать чёрный прямоугольник»
//!
//! Самая частая и самая дорогая ошибка при работе с PDF — закрасить текст
//! прямоугольником и решить, что дело сделано. Текст под заливкой никуда не
//! девается: он выделяется мышью, находится поиском и вытаскивается любым
//! конвертером за две секунды. Именно так утекали материалы судебных дел и
//! договоров.
//!
//! Здесь текст удаляется физически. Порядок работы:
//!
//! 1. Находим, что прятать — по регулярным выражениям, по точному тексту или по
//!    прямоугольникам, отмеченным мышью.
//! 2. Через PDFium получаем координаты **каждого символа** и определяем, какие
//!    символы попали в зону.
//! 3. Правим объекты страницы: если под зачёркивание попал весь объект — он
//!    удаляется целиком; если часть — объект переписывается так, что уцелевшие
//!    фрагменты остаются на своих исходных местах **и в своём шрифте**.
//!    Подменять шрифт нельзя: см. оговорку у `ObjectPlan::Rewrite`. А если
//!    шрифт-подмножество не может нарисовать уцелевшее — на его место
//!    ложится растровая заплатка, снятая с нетронутой страницы
//!    (`erase_text_in_zones`).
//! 4. Аннотации и поля формы, задетые зоной, снимаются целиком — ещё до
//!    правки страницы (`remove_annotations_in_zones`). Их рисуют поверх
//!    содержимого, и заметка над замазанным словом осталась бы на плашке.
//! 5. Только после этого поверх рисуется непрозрачная плашка.
//!
//! ## Почему `regex`
//!
//! Штатный крейт `regex` даёт линейное время работы независимо от входных
//! данных: он компилирует выражение в конечный автомат и в принципе не
//! подвержен катастрофическому забегу с возвратами. Для документа на тысячу
//! страниц, по которому гоняют десяток шаблонов, это решающее свойство —
//! библиотека с бэктрекингом могла бы зависнуть на неудачном сочетании.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use lopdf::{Dictionary, Document, Object, ObjectId};
use pdfium_render::prelude::*;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::ops::info::PageDisplay;
use crate::ops::offpage::{self, OffPageHit};
use crate::ops::{active, sanitize, BoxRect, OpOutcome, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::pdfium_engine;
use crate::util;

// ---------------------------------------------------------------------------
// Готовые шаблоны персональных данных
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PiiPreset {
    Snils,
    PassportRu,
    Inn,
    Email,
    Phone,
    BankCard,
    BankAccount,
    FullNameRu,
    FullNameLat,
    BirthDate,
    IpAddress,
}

impl PiiPreset {
    pub fn pattern(self) -> &'static str {
        match self {
            // 123-456-789 01 — допускаем пробелы и дефисы в любых сочетаниях.
            PiiPreset::Snils => r"\b\d{3}[\s-]?\d{3}[\s-]?\d{3}[\s-]?\d{2}\b",
            // Серия и номер паспорта РФ: 12 34 567890.
            PiiPreset::PassportRu => r"\b\d{2}\s?\d{2}\s?\d{6}\b",
            // ИНН физлица (12 цифр) и организации (10).
            PiiPreset::Inn => r"\b(\d{12}|\d{10})\b",
            // Адрес почты. Домен должен кончиться буквами: иначе в находку
            // уезжает точка после адреса («...@google.com.»), и под плашкой
            // пропадает знак препинания.
            PiiPreset::Email => r"[\w.+-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)*\.\p{L}{2,}",
            // Телефон: российский номер и международный с кодом страны.
            // Сколько именно цифр — проверяет phone_is_valid: без проверки
            // под шаблон попадали номера страниц и куски формул.
            PiiPreset::Phone => r"(?:\+7|\b8)[ \t\-(]?\d{3}[ \t\-)]?\d{3}[ \t-]?\d{2}[ \t-]?\d{2}\b|\+\d[\d \t.\-()]{6,18}\d",
            PiiPreset::BankCard => r"\b\d{4}[\s-]?\d{4}[\s-]?\d{4}[\s-]?\d{4}\b",
            // Расчётный счёт — 20 цифр.
            PiiPreset::BankAccount => r"\b\d{20}\b",
            // Имя латиницей шаблоном не ловится: его находят по месту, рядом с
            // адресом почты (см. `find_names_near_mail`). Здесь — описание для
            // подсказки в интерфейсе.
            PiiPreset::FullNameLat => r"\p{Lu}\p{Ll}+ \p{Lu}\p{Ll}+ — рядом с адресом почты",
            // «Иванов Иван Иванович», «Иванов И. И.», «И. И. Иванов».
            //
            // Инициалы стоят и перед фамилией, и после неё, а в распознанном
            // слое между ними и точкой гуляют пробелы («Р .Г . Кузнецов»): их
            // шаблон терпит. Через перевод строки шаблон не переходит — этим
            // занимается `CompiledRule::single_line`, см. `find_in_page`.
            PiiPreset::FullNameRu => concat!(
                // «Иванов И. И.» и «Иванов И.» — фамилия впереди.
                r"\b[А-ЯЁ][а-яё]+\s+[А-ЯЁ]\s?\.(?:\s?[А-ЯЁ]\s?\.)?",
                // «И. И. Иванов», «И.И.Иванов» и «И. Иванов» — инициалы впереди.
                //
                // Инициалы должны начинать слово: иначе «О.О. НИИ» — это
                // сокращение, а не человек.
                r"|(?:(?m:^)|\s)[А-ЯЁ]\s?\.[А-ЯЁ]\s?\.\s*[А-ЯЁ][а-яё]+",
                r"|(?:(?m:^)|\s)[А-ЯЁ]\s?\.\s+[А-ЯЁ][а-яё]+",
                // «Иванов Иван Иванович».
                r"|\b[А-ЯЁ][а-яё]+\s+[А-ЯЁ][а-яё]+\s+[А-ЯЁ][а-яё]+(?:ович|евич|ьич|овна|евна|ична|инична)",
            ),
            PiiPreset::BirthDate => r"\b(?:0?[1-9]|[12]\d|3[01])[./-](?:0?[1-9]|1[0-2])[./-](?:19|20)\d{2}\b",
            PiiPreset::IpAddress => r"\b(?:\d{1,3}\.){3}\d{1,3}\b",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PiiPreset::Snils => "СНИЛС",
            PiiPreset::PassportRu => "Паспорт РФ",
            PiiPreset::Inn => "ИНН",
            PiiPreset::Email => "Электронная почта",
            PiiPreset::Phone => "Телефон",
            PiiPreset::BankCard => "Банковская карта",
            PiiPreset::BankAccount => "Расчётный счёт",
            PiiPreset::FullNameRu => "ФИО",
            PiiPreset::FullNameLat => "ФИО (латиница)",
            PiiPreset::BirthDate => "Дата рождения",
            PiiPreset::IpAddress => "IP-адрес",
        }
    }

    /// Проверка совпадения сверх шаблона — контрольное число номера.
    ///
    /// Шаблон видит только число цифр: под ИНН попадали телефоны и номера
    /// счетов (десять или двенадцать цифр подряд), под карту — любые
    /// шестнадцать, под СНИЛС — одиннадцать. У настоящего номера последние
    /// цифры вычисляются из остальных, и совпадение без верной суммы — не он.
    fn check(self) -> Option<fn(&str) -> bool> {
        match self {
            PiiPreset::Snils => Some(snils_is_valid),
            PiiPreset::Inn => Some(inn_is_valid),
            PiiPreset::BankCard => Some(luhn_is_valid),
            PiiPreset::Phone => Some(phone_is_valid),
            _ => None,
        }
    }

    pub fn all() -> &'static [PiiPreset] {
        &[
            PiiPreset::Snils,
            PiiPreset::PassportRu,
            PiiPreset::Inn,
            PiiPreset::Email,
            PiiPreset::Phone,
            PiiPreset::BankCard,
            PiiPreset::BankAccount,
            PiiPreset::FullNameRu,
            PiiPreset::FullNameLat,
            PiiPreset::BirthDate,
            PiiPreset::IpAddress,
        ]
    }
}

/// Цифры совпадения по порядку, без пробелов и дефисов.
///
/// `\d` в `regex` — юникодный и пропускает, например, арабско-индийские
/// цифры, а `to_digit` знает только ASCII. Такой «номер» выйдет короче и
/// проверку не пройдёт: настоящих ИНН другими цифрами не пишут.
fn digits_of(text: &str) -> Vec<u32> {
    text.chars().filter_map(|c| c.to_digit(10)).collect()
}

/// Контрольная цифра ИНН: взвешенная сумма по модулю 11, затем по модулю 10.
fn inn_digit(digits: &[u32], weights: &[u32]) -> u32 {
    digits.iter().zip(weights).map(|(d, w)| d * w).sum::<u32>() % 11 % 10
}

/// ИНН организации (10 цифр, одна контрольная) или физического лица (12
/// цифр, две: одиннадцатая считается по первым десяти, двенадцатая — по
/// первым одиннадцати).
fn inn_is_valid(text: &str) -> bool {
    const W10: [u32; 9] = [2, 4, 10, 3, 5, 9, 4, 6, 8];
    const W11: [u32; 10] = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    const W12: [u32; 11] = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    let d = digits_of(text);
    match d.len() {
        10 => d[9] == inn_digit(&d[..9], &W10),
        12 => d[10] == inn_digit(&d[..10], &W11) && d[11] == inn_digit(&d[..11], &W12),
        _ => false,
    }
}

/// СНИЛС: девять цифр номера и две контрольные.
///
/// Сумма цифр номера с весами 9…1; меньше 100 — это и есть контрольное
/// число, 100 и 101 дают «00», больше — остаток от деления на 101 (и снова
/// «00» вместо 100). Номера до 001-001-998 выдавались без контрольного числа,
/// для них правило не определено, и они принимаются как есть.
fn snils_is_valid(text: &str) -> bool {
    let d = digits_of(text);
    if d.len() != 11 {
        return false;
    }
    let number = d[..9].iter().fold(0u32, |acc, x| acc * 10 + x);
    if number <= 1_001_998 {
        return true;
    }
    let sum: u32 = d[..9].iter().zip((1..=9).rev()).map(|(x, w)| x * w).sum();
    let expected = match sum {
        0..=99 => sum,
        100 | 101 => 0,
        _ => match sum % 101 {
            100 => 0,
            rest => rest,
        },
    };
    d[9] * 10 + d[10] == expected
}

/// Алгоритм Луна: каждая вторая цифра справа удваивается, у двузначного
/// результата вычитается 9, сумма обязана делиться на 10.
fn luhn_is_valid(text: &str) -> bool {
    let d = digits_of(text);
    if !(13..=19).contains(&d.len()) {
        return false;
    }
    let sum: u32 = d
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &x)| match (i % 2, x * 2) {
            (0, _) => x,
            (_, doubled) if doubled > 9 => doubled - 9,
            (_, doubled) => doubled,
        })
        .sum();
    sum % 10 == 0
}

/// Телефон: российский номер и международный.
///
/// Российский — код 8 или +7 и десять цифр после него. Международный — код
/// страны и от девяти до пятнадцати цифр. Проверка нужна потому, что сам
/// шаблон ловит и просто длинное число: без неё под телефон попадали номера
/// страниц и куски формул.
fn phone_is_valid(text: &str) -> bool {
    let trimmed = text.trim();
    let digits = digits_of(text);
    if trimmed.starts_with('+') {
        if !(9..=15).contains(&digits.len()) {
            return false;
        }
        // Код страны — до первого разделителя; дальше идёт сам номер.
        let code = trimmed[1..].chars().take_while(|c| c.is_ascii_digit()).count();
        return (1..=3).contains(&code);
    }
    // Российский номер: код 8 или +7 и десять цифр после него.
    digits.len() == 11
}

/// Описание одного шаблона для интерфейса.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetInfo {
    pub id: PiiPreset,
    pub label: &'static str,
    pub pattern: &'static str,
}

pub fn available_presets() -> Vec<PresetInfo> {
    PiiPreset::all()
        .iter()
        .map(|p| PresetInfo {
            id: *p,
            label: p.label(),
            pattern: p.pattern(),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Параметры анонимизации
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RedactMode {
    /// Точечно вырезать попавшие символы и объекты, остальное оставить живым
    /// текстом. Документ остаётся доступным для поиска и копирования.
    #[default]
    RemoveObjects,
    /// Превратить затронутые страницы в картинку. Самый надёжный вариант:
    /// текстового слоя не остаётся вообще, восстановить нечего. Платой идёт
    /// потеря выделяемого текста и рост размера файла.
    Rasterize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactOptions {
    /// Готовые шаблоны персональных данных.
    #[serde(default)]
    pub presets: Vec<PiiPreset>,
    /// Собственные регулярные выражения.
    #[serde(default)]
    pub patterns: Vec<String>,
    /// Точные строки для поиска.
    #[serde(default)]
    pub literals: Vec<String>,
    /// Учитывать регистр в точных строках и шаблонах.
    #[serde(default)]
    pub case_sensitive: bool,
    /// Прямоугольники, отмеченные вручную.
    #[serde(default)]
    pub rects: Vec<PageRect>,
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default)]
    pub mode: RedactMode,
    /// Разрешение растеризации для режима `rasterize`.
    #[serde(default = "default_raster_dpi")]
    pub raster_dpi: u32,
    /// Запас вокруг найденного текста, пункты.
    #[serde(default = "default_padding")]
    pub padding: f32,
    /// Цвет плашки. По умолчанию чёрный.
    #[serde(default)]
    pub box_color: Option<String>,
    /// Не закрашивать, а только удалить содержимое (полезно для «вырезать
    /// водяной знак»).
    #[serde(default)]
    pub skip_boxes: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for RedactOptions {
    fn default() -> Self {
        RedactOptions {
            presets: Default::default(),
            patterns: Default::default(),
            literals: Default::default(),
            case_sensitive: Default::default(),
            rects: Default::default(),
            pages: Default::default(),
            mode: Default::default(),
            raster_dpi: default_raster_dpi(),
            padding: default_padding(),
            box_color: Default::default(),
            skip_boxes: Default::default(),
        }
    }
}

fn default_raster_dpi() -> u32 {
    200
}
fn default_padding() -> f32 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRect {
    pub page: u32,
    #[serde(flatten)]
    pub rect: BoxRect,
}

/// Рамка находки в координатах экрана: от левого верхнего угла страницы.
///
/// Ядро считает рамки в своих координатах (начало — левый нижний угол), а
/// просмотрщик рисует лист так, как его видно: с поворотом `/Rotate` и от
/// левого верхнего угла. Пересчёт лежит в [`PageDisplay`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactionZone {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactionHit {
    pub page: u32,
    /// Что именно совпало — показывается в предпросмотре перед применением.
    pub preview: String,
    pub source: String,
    pub rect: BoxRect,
    /// Где находка лежит на экране. `None` — посчитать нечем: значение поля
    /// формы лежит в словаре документа, а не на листе.
    pub display: Option<RedactionZone>,
}

/// Предпросмотр: находки на листе и вне его.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactScan {
    /// Зоны на страницах: текст листа, отмеченное вручную и поля формы, чьё
    /// значение видно на виджете.
    pub hits: Vec<RedactionHit>,
    /// Закладки, свойства, XMP, ссылки, примечания, вложения, дерево
    /// структуры — см. `ops::offpage`.
    pub elsewhere: Vec<OffPageHit>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactReport {
    pub outcome: OpOutcome,
    pub hits: Vec<RedactionHit>,
    pub objects_removed: u32,
    pub objects_rewritten: u32,
    /// Объекты, которые пришлось заменить растровой заплаткой: шрифт
    /// документа не смог перерисовать уцелевшие фрагменты.
    pub objects_patched: u32,
    pub pages_rasterized: u32,
    /// Аннотации, задетые зонами: они рисуются поверх плашки и хранят свой
    /// текст отдельно от страницы.
    pub annotations_removed: u32,
    /// Поля формы, ушедшие вместе с последним своим виджетом.
    pub fields_removed: u32,
    /// Что нашлось и убрано вне листа.
    pub elsewhere: Vec<OffPageHit>,
    /// Слова из закрытых мест, которые всё ещё встречаются в результате.
    pub carryover: Vec<CarryoverHit>,
}

/// Слово, которое осталось на листе, хотя уже попадало под удаление.
///
/// Автопоиск находит имя по шаблону, а на листе оно может стоять в другой
/// форме: «Зайцева О.В.» закрыта в тексте, а в подписи осталась
/// «О.В. Зайцева». Повторный проход по результату ловит именно такие
/// места — их видно в отчёте, а не молча.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CarryoverHit {
    pub page: u32,
    pub word: String,
}

// ---------------------------------------------------------------------------
// Поиск совпадений
// ---------------------------------------------------------------------------

pub(crate) struct CompiledRule {
    regex: Regex,
    pub(crate) label: String,
    /// Контрольное число у шаблонов номеров: см. [`PiiPreset::check`].
    check: Option<fn(&str) -> bool>,
    /// Искать только внутри одной строки.
    ///
    /// Перевод строки в тексте страницы — это граница между двумя разными
    /// людьми. Шаблон ФИО, которому перевод строки не запрещён, склеивал
    /// фамилию одного человека с инициалами следующего: «Кузнецов\\r\\nМ.Е.»
    /// закрывал Кузнецова и Ермакова, а настоящие «Р.Г.» и «Зайцева»
    /// оставались на листе. Номерам перенос строки нужен — там он означает
    /// продолжение числа, — поэтому запрет касается только имён.
    pub(crate) single_line: bool,
    /// Искать в тексте, где латиница-двойник заменена кириллицей.
    ///
    /// Распознавание путает «O» и «О», «M» и «М», «E» и «Е»: в инициалах
    /// «O.В.Зайцева» шаблон видел латинскую букву и проходил мимо.
    pub(crate) fold: bool,
    /// Правило пишет фамилию, подтверждённую инициалами.
    ///
    /// По ней второй проход узнаёт, какие фамилии в документе уже
    /// подтверждены.
    pub(crate) captures_surname: bool,
}

impl CompiledRule {
    /// Совпадения, прошедшие проверку контрольного числа.
    ///
    /// Отвергнутое совпадение соседним не мешает: поиск идёт дальше с его
    /// конца, а границы `\b` в шаблонах не дают номеру начаться посреди
    /// другого числа.
    pub(crate) fn find_iter<'r, 't: 'r>(&'r self, text: &'t str) -> impl Iterator<Item = regex::Match<'t>> + 'r {
        self.regex
            .find_iter(text)
            .filter(move |m| self.check.map_or(true, |check| check(m.as_str())))
    }
}

pub(crate) fn compile_rules(options: &RedactOptions) -> AppResult<Vec<CompiledRule>> {
    let mut rules = Vec::new();

    let build = |pattern: &str, label: String| -> AppResult<CompiledRule> {
        let source = if options.case_sensitive {
            pattern.to_string()
        } else {
            format!("(?i){pattern}")
        };
        Regex::new(&source)
            .map(|regex| CompiledRule {
                regex,
                label,
                check: None,
                single_line: false,
                fold: false,
                captures_surname: false,
            })
            .map_err(|e| AppError::msg(format!("Некорректное выражение «{pattern}»: {e}")))
    };

    for preset in &options.presets {
        // Имя латиницей шаблоном не ищется: оно находится по месту, рядом с
        // адресом почты (см. `find_names_near_mail`).
        if *preset == PiiPreset::FullNameLat {
            continue;
        }
        // Шаблоны состоят из цифр и явных классов, регистр им безразличен —
        // кроме ФИО, где заглавные буквы несут смысл.
        let pattern = preset.pattern();
        let names = *preset == PiiPreset::FullNameRu;
        let regex = if names {
            Regex::new(pattern)
        } else {
            Regex::new(&format!("(?i){pattern}"))
        }
        .map_err(|e| AppError::msg(format!("Шаблон «{}» некорректен: {e}", preset.label())))?;
        rules.push(CompiledRule {
            regex,
            label: preset.label().to_string(),
            check: preset.check(),
            single_line: names,
            fold: names,
            captures_surname: names,
        });
    }

    for pattern in &options.patterns {
        if pattern.trim().is_empty() {
            continue;
        }
        rules.push(build(pattern, format!("Выражение: {pattern}"))?);
    }

    for literal in &options.literals {
        if literal.trim().is_empty() {
            continue;
        }
        rules.push(build(
            &regex::escape(literal),
            format!("Текст: {literal}"),
        )?);
    }

    Ok(rules)
}

/// Текст страницы вместе с картой символов и разбивкой на строки.
struct PageText {
    text: String,
    /// Тот же текст, где латиница-двойник заменена кириллицей: см.
    /// [`fold_lookalike`]. Длины строк в байтах разные, поэтому смещения
    /// считаются отдельно.
    folded: String,
    /// Для каждого символа — его прямоугольник на странице.
    rects: Vec<Rect>,
    /// Байтовое смещение каждого символа в `text`; последним — конец строки.
    offsets: Vec<usize>,
    /// То же для `folded`.
    folded_offsets: Vec<usize>,
    /// Строки: диапазоны индексов символов, идущих по одной строке.
    lines: Vec<(usize, usize)>,
    /// Символы по отдельности — к ним обращаются по номеру.
    chars: Vec<char>,
    /// Соответствие «индекс символа в тексте страницы → номер здесь».
    ///
    /// Нужно для сборки уцелевших фрагментов: у текстового объекта пробелов
    /// между словами нет — их вставляет PDFium, и в общем тексте страницы
    /// они есть.
    by_page_index: HashMap<usize, usize>,
}

/// Латиница, которую распознавание путает с кириллицей.
///
/// В инициалах «O.В.Зайцева» первая буква — латинская «O», и шаблон ФИО
/// проходил мимо целого имени. Замена идёт посимвольно и не меняет числа
/// символов, поэтому рамки совпадения остаются теми же.
fn fold_lookalike(ch: char) -> char {
    match ch {
        'A' => 'А',
        'B' => 'В',
        'C' => 'С',
        'E' => 'Е',
        'H' => 'Н',
        'K' => 'К',
        'M' => 'М',
        'O' => 'О',
        'P' => 'Р',
        'T' => 'Т',
        'X' => 'Х',
        'Y' => 'У',
        'a' => 'а',
        'c' => 'с',
        'e' => 'е',
        'o' => 'о',
        'p' => 'р',
        'x' => 'х',
        'y' => 'у',
        other => other,
    }
}

fn fold_lookalikes(text: &str) -> String {
    text.chars().map(fold_lookalike).collect()
}

/// Перевод строки в тексте страницы: PDFium вставляет его сам между строками.
fn is_line_break(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
    )
}

/// Лежат ли две рамки символов на одной строке — по пересечению по
/// вертикали.
///
/// Проверка строгая: рамки с нулевой высотой (пробел, вставленный PDFium)
/// пересечения не дают, и зона цензуры не должна растягиваться до слова,
/// которое стоит в другом месте строки.
fn same_line(a: Rect, b: Rect) -> bool {
    let overlap = a.y1.min(b.y1) - a.y0.max(b.y0);
    overlap > (a.height().min(b.height())) * 0.4
}

/// Мягкая проверка для разбивки текста на строки.
///
/// У пробела, вставленного PDFium, рамка вырожденная, и по пересечению с
/// соседом строка рвалась бы на каждом слове. Для разбивки это не важно:
/// важно лишь, что строка не прервалась.
fn on_same_line(a: Rect, b: Rect) -> bool {
    if a.height() < 0.5 || b.height() < 0.5 {
        return true;
    }
    same_line(a, b)
}

impl PageText {
    /// Собирает текст страницы из глифов.
    ///
    /// Третий элемент тройки — индекс символа в тексте страницы PDFium: по
    /// нему символ объекта сопоставляется со своей частью общего текста.
    fn from_glyphs(glyphs: impl IntoIterator<Item = (char, Rect, usize)>) -> PageText {
        let mut text = String::new();
        let mut folded = String::new();
        let mut rects = Vec::new();
        let mut offsets = Vec::new();
        let mut folded_offsets = Vec::new();
        let mut chars: Vec<char> = Vec::new();
        let mut by_page_index: HashMap<usize, usize> = HashMap::new();
        let mut lines: Vec<(usize, usize)> = Vec::new();
        let mut line_start: Option<usize> = None;
        let mut last_rect: Option<Rect> = None;

        for (ch, rect, page_index) in glyphs {
            let index = rects.len();
            if is_line_break(ch) {
                if let Some(start) = line_start.take() {
                    lines.push((start, index - 1));
                }
                last_rect = None;
            } else {
                let breaks = last_rect.map(|prev| !on_same_line(prev, rect)).unwrap_or(false);
                if breaks {
                    if let Some(start) = line_start.take() {
                        lines.push((start, index - 1));
                    }
                }
                if line_start.is_none() {
                    line_start = Some(index);
                }
                last_rect = Some(rect);
            }
            offsets.push(text.len());
            folded_offsets.push(folded.len());
            by_page_index.insert(page_index, index);
            chars.push(ch);
            text.push(ch);
            folded.push(fold_lookalike(ch));
            rects.push(rect);
        }
        if let Some(start) = line_start {
            lines.push((start, rects.len() - 1));
        }
        offsets.push(text.len());
        folded_offsets.push(folded.len());

        PageText {
            text,
            folded,
            rects,
            offsets,
            folded_offsets,
            lines,
            chars,
            by_page_index,
        }
    }

    fn offsets(&self, folded: bool) -> &[usize] {
        if folded {
            &self.folded_offsets
        } else {
            &self.offsets
        }
    }

    fn haystack(&self, folded: bool) -> &str {
        if folded {
            &self.folded
        } else {
            &self.text
        }
    }

    /// Байтовые границы диапазона символов.
    fn byte_range(&self, folded: bool, range: (usize, usize)) -> (usize, usize) {
        let offsets = self.offsets(folded);
        (offsets[range.0], offsets[range.1 + 1])
    }

    /// Диапазон символов по байтовым границам совпадения.
    fn char_range(&self, folded: bool, start: usize, end: usize) -> Option<(usize, usize)> {
        let offsets = self.offsets(folded);
        let first = offsets.binary_search(&start).ok()?;
        let after = offsets.binary_search(&end).ok()?;
        if after <= first {
            return None;
        }
        Some((first, after - 1))
    }

    /// Исходный текст совпадения — из `text`, а не из свёрнутого: в
    /// предпросмотре пользователь должен увидеть то, что написано на листе.
    fn original(&self, range: (usize, usize)) -> String {
        self.text
            .chars()
            .skip(range.0)
            .take(range.1 - range.0 + 1)
            .collect()
    }

    /// Текст в прямоугольнике: по строкам, с границами знаков.
    ///
    /// В прямоугольник попадают только знаки, целиком в него помещающиеся:
    /// знак, разрезанный краем, в находку не берётся.
    fn region_text(&self, region: Rect) -> Vec<(usize, usize, String)> {
        let mut out = Vec::new();
        for (start, end) in &self.lines {
            let mut first = None;
            let mut last = 0;
            for index in *start..=*end {
                let rect = self.rects[index];
                if rect.x0 < region.x0
                    || rect.x1 > region.x1
                    || rect.y0 < region.y0
                    || rect.y1 > region.y1
                {
                    continue;
                }
                if first.is_none() {
                    first = Some(index);
                }
                last = index;
            }
            let Some(first) = first else {
                continue;
            };
            let text: String = self.chars[first..=last].iter().collect();
            out.push((first, last, text));
        }
        out
    }
}

fn build_page_text(page: &PdfPage) -> AppResult<PageText> {
    let glyphs = crate::ops::info::page_glyphs(page)?;
    Ok(PageText::from_glyphs(
        glyphs
            .iter()
            .map(|glyph| (glyph.ch, glyph.rect, glyph.index)),
    ))
}

/// Что нашло одно правило на странице.
struct RuleMatch {
    /// Исходный текст совпадения.
    preview: String,
    /// Зоны: по одной на строку, если совпадение перенеслось.
    rects: Vec<Rect>,
    /// Фамилия из совпадения — если правило её пишет.
    ///
    /// По ней второй проход узнаёт, какие фамилии в документе уже
    /// подтверждены инициалами.
    surname: Option<String>,
}

/// Ищет совпадения правила на странице.
fn find_in_page(page_text: &PageText, rule: &CompiledRule, padding: f32) -> Vec<RuleMatch> {
    if page_text.rects.is_empty() {
        return Vec::new();
    }
    let spans: Vec<(usize, usize)> = if rule.single_line {
        page_text.lines.clone()
    } else {
        vec![(0, page_text.rects.len() - 1)]
    };
    let haystack = page_text.haystack(rule.fold);

    let mut out = Vec::new();
    for span in spans {
        let (start, end) = page_text.byte_range(rule.fold, span);
        for m in rule.find_iter(&haystack[start..end]) {
            let Some(range) = page_text.char_range(rule.fold, start + m.start(), start + m.end())
            else {
                continue;
            };
            out.push(RuleMatch {
                preview: page_text.original(range).trim().to_string(),
                rects: match_rects(page_text, range, padding),
                surname: if rule.captures_surname {
                    surname_of(m.as_str())
                } else {
                    None
                },
            });
        }
    }
    out
}

/// Схлопывает прямоугольники символов совпадения в один или несколько
/// прямоугольников — по одному на строку, если совпадение перенеслось.
fn match_rects(page_text: &PageText, range: (usize, usize), padding: f32) -> Vec<Rect> {
    let (first, last) = range;
    if first > last || last >= page_text.rects.len() {
        return Vec::new();
    }

    let mut lines: Vec<Rect> = Vec::new();
    for rect in &page_text.rects[first..=last] {
        // Пробел не имеет ни чернил, ни высоты: он ничего не значит, но рвал
        // находку на части — «Ashish Vaswani» превращался в три находки, по
        // одной на слово. Пустые рамки в зону не идут.
        if rect.height() < 0.5 {
            continue;
        }
        // Символы на одной строке имеют близкие вертикальные границы.
        let on_same_line = lines.last().map(|last: &Rect| same_line(*last, *rect));
        match on_same_line {
            Some(true) => {
                let last = lines.last_mut().unwrap();
                *last = Rect::new(
                    last.x0.min(rect.x0),
                    last.y0.min(rect.y0),
                    last.x1.max(rect.x1),
                    last.y1.max(rect.y1),
                );
            }
            _ => lines.push(*rect),
        }
    }

    lines
        .into_iter()
        .map(|r| Rect::new(r.x0 - padding, r.y0 - padding, r.x1 + padding, r.y1 + padding))
        .collect()
}

fn is_cyrillic_upper(ch: char) -> bool {
    matches!(ch, 'А'..='Я' | 'Ё')
}

fn is_cyrillic_lower(ch: char) -> bool {
    matches!(ch, 'а'..='я' | 'ё')
}

fn push_name_word(current: &mut String, out: &mut Vec<String>) {
    let mut chars = current.chars();
    let capitalized = chars.next().map(is_cyrillic_upper).unwrap_or(false)
        && current.chars().count() >= 4
        && current.chars().skip(1).all(is_cyrillic_lower);
    if capitalized {
        out.push(std::mem::take(current));
    } else {
        current.clear();
    }
}

/// Слова-имена в тексте: заглавная буква и строчные, не короче четырёх.
///
/// «Выделенная область» и «ООО» сюда не попадают: у первого слово не имя, у
/// второго нет строчных букв.
fn name_words(text: &str) -> Vec<String> {
    let folded = fold_lookalikes(text);
    let mut out = Vec::new();
    let mut current = String::new();
    for ch in folded.chars() {
        if is_cyrillic_upper(ch) || is_cyrillic_lower(ch) {
            current.push(ch);
        } else {
            push_name_word(&mut current, &mut out);
        }
    }
    push_name_word(&mut current, &mut out);
    out
}

/// Слова, по которым стоит перепроверить результат.
fn carryover_tokens(hits: &[RedactionHit]) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for hit in hits {
        // Рамка, отмеченная мышью, ничего не говорит о том, что под ней.
        if hit.source == "Вручную" {
            continue;
        }
        for word in name_words(&hit.preview) {
            if !tokens.contains(&word) {
                tokens.push(word);
            }
        }
    }
    tokens
}

/// Повторный проход по сохранённому файлу: не осталось ли там слов, которые
/// уже закрывались в других местах.
///
/// Проверка не заменяет поиск по шаблонам, а ловит его промахи: шаблон мог
/// не узнать имя в другой форме, а слово из закрытого места — выдать его.
/// Ошибка открытия файла не должна ронять уже сохранённый результат, поэтому
/// молча возвращаем пустой список.
fn carryover_check(output: &Path, hits: &[RedactionHit]) -> Vec<CarryoverHit> {
    let tokens = carryover_tokens(hits);
    if tokens.is_empty() {
        return Vec::new();
    }
    let rules: Vec<(String, Regex)> = tokens
        .into_iter()
        .filter_map(|word| {
            let source = format!(r"(?i)\b{}\b", regex::escape(&fold_lookalikes(&word)));
            Regex::new(&source).ok().map(|regex| (word, regex))
        })
        .collect();

    let Ok(doc) = pdfium_engine::open(output, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for index in 0..doc.pages().len() {
        let Ok(page) = doc.pages().get(index as i32) else {
            continue;
        };
        let Ok(page_text) = build_page_text(&page) else {
            continue;
        };
        for (word, regex) in &rules {
            if regex.is_match(&page_text.folded) {
                out.push(CarryoverHit {
                    page: index as u32 + 1,
                    word: word.clone(),
                });
            }
        }
    }
    out
}

/// Ищет всё, что подлежит скрытию, но ничего не меняет.
/// Интерфейс вызывает эту функцию для предпросмотра: пользователь видит список
/// находок и решает, применять ли.
pub fn scan(source: &SourceRef, options: &RedactOptions) -> AppResult<RedactScan> {
    let rules = compile_rules(options)?;
    let hits = page_hits(source, options, &rules)?;
    // Поиск вне листа правит документ по ходу дела. Здесь правится копия в
    // памяти и тут же выбрасывается: так предпросмотр показывает ровно то, что
    // сделает применение, и не расходится с ним.
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let prepared = prepare(&mut doc, &rules, options, hits)?;
    Ok(RedactScan {
        hits: prepared.hits,
        elsewhere: prepared.elsewhere,
    })
}

/// Находки в тексте выбранных страниц и отмеченные вручную прямоугольники.
fn page_hits(source: &SourceRef, options: &RedactOptions, rules: &[CompiledRule]) -> AppResult<Vec<RedactionHit>> {
    let doc = pdfium_engine::open(&source.as_path(), source.password())?;
    let total = doc.pages().len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let mut hits = Vec::new();
    // Фамилии, подтверждённые инициалами: по ним пойдёт второй проход.
    let mut surnames: Vec<String> = Vec::new();
    for number in targets {
        let page = doc.pages().get((number - 1) as i32)?;
        let display = PageDisplay::of(&page);
        let page_text = build_page_text(&page)?;
        for rule in rules {
            for found in find_in_page(&page_text, rule, options.padding) {
                if let Some(surname) = &found.surname {
                    if surname.chars().count() >= 5 && !surnames.contains(surname) {
                        surnames.push(surname.clone());
                    }
                }
                for rect in found.rects {
                    hits.push(RedactionHit {
                        page: number,
                        preview: found.preview.clone(),
                        source: rule.label.clone(),
                        rect: BoxRect::from_rect(rect),
                        display: Some(display_zone(&display, rect)),
                    });
                }
            }
        }
        // Имя латиницей: рядом с адресом почты, а не по всему листу.
        if options.presets.contains(&PiiPreset::FullNameLat) {
            for found in find_names_near_mail(&page_text, options.padding) {
                for rect in found.rects {
                    hits.push(RedactionHit {
                        page: number,
                        preview: found.preview.clone(),
                        source: "ФИО (рядом с почтой)".into(),
                        rect: BoxRect::from_rect(rect),
                        display: Some(display_zone(&display, rect)),
                    });
                }
            }
        }
    }
    for manual in &options.rects {
        hits.push(RedactionHit {
            page: manual.page,
            preview: "Выделенная область".into(),
            source: "Вручную".into(),
            rect: manual.rect,
            display: None,
        });
    }

    // Второй проход: одиночные фамилии, которые в документе уже подтверждены
    // инициалами.
    let context = find_context_surnames(source, options, &surnames, &hits)?;
    hits.extend(context);

    Ok(hits)
}

/// Одиночная фамилия: слово с заглавной буквы, совпадающее с фамилией,
/// подтверждённой инициалами в этом же документе.
///
/// В шапке акта стоит «Соколов», а в подписи — «Э. Соколов»: первый проход
/// берёт только подпись, а второй — одиночное вхождение.
fn find_context_surnames(
    source: &SourceRef,
    options: &RedactOptions,
    surnames: &[String],
    known: &[RedactionHit],
) -> AppResult<Vec<RedactionHit>> {
    if surnames.is_empty() {
        return Ok(Vec::new());
    }
    let doc = pdfium_engine::open(&source.as_path(), source.password())?;
    let total = doc.pages().len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let mut out = Vec::new();
    for number in targets {
        let page = doc.pages().get((number - 1) as i32)?;
        let display = PageDisplay::of(&page);
        let page_text = build_page_text(&page)?;
        // Уже закрытое первым проходом и отмеченное мышью повторно не берём.
        let covered: Vec<Rect> = known
            .iter()
            .filter(|hit| hit.page == number)
            .map(|hit| hit.rect.to_rect())
            .collect();
        for found in context_surname_hits(&page_text, surnames, &covered, options.padding) {
            for rect in found.rects {
                out.push(RedactionHit {
                    page: number,
                    preview: found.preview.clone(),
                    source: "ФИО (по контексту)".into(),
                    rect: BoxRect::from_rect(rect),
                    display: Some(display_zone(&display, rect)),
                });
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Имя латиницей рядом с адресом почты
// ---------------------------------------------------------------------------

/// Насколько выше адреса искать имя, в пунктах.
///
/// Имя в шапке стоит над своим адресом, а между ними может быть строка с
/// местом работы: «Ashish Vaswani — Google Brain — avaswani@google.com».
/// Полосы в 34 пункта хватает на обе строки и не достаёт до заголовка.
const NAME_BAND: f32 = 34.0;

/// Допуск по горизонтали: имя может начинаться левее адреса.
const NAME_SLACK: f32 = 8.0;

/// Насколько далеко от адреса ищется имя слева на той же строке, в пунктах.
const NAME_BESIDE: f32 = 140.0;

/// Насколько близко к адресу должно стоять имя на той же строке, в пунктах.
const NAME_NEAR: f32 = 24.0;

const NOT_A_PERSON_FIRST: &[&str] = &["the", "this", "that", "these", "those", "we", "our", "they", "them",
     "it", "its", "he", "she", "his", "her", "you", "your", "in", "on", "at", "of", "and", "or", "but",
     "if", "for", "to", "by", "with", "from", "as", "is", "are", "was", "were", "be", "been", "have", "has",
     "had", "do", "does", "did", "can", "could", "will", "would", "shall", "should", "may", "might", "must",
     "not", "no", "all", "any", "some", "each", "every", "other", "another", "both", "more", "most", "less",
     "very", "much", "many", "few", "such", "what", "which", "who", "when", "where", "while", "why", "how",
     "there", "here", "then", "than", "so", "too", "also", "just", "now", "new", "use", "used", "using",
     "based", "given", "let", "see", "note", "thus", "hence", "therefore", "however", "moreover",
     "furthermore", "figure", "table", "equation", "tab", "fig", "layer", "layers", "input", "output",
     "model", "models", "data", "result", "results", "method", "methods", "approach", "approaches", "paper",
     "work", "works", "study", "studies", "section", "appendix", "abstract", "introduction", "conclusion",
     "references", "acknowledgements", "keywords", "attention", "present", "presents", "presented",
     "propose", "proposed", "introduce", "introduced", "overview", "background", "related", "future",
     "summary", "index", "volume", "chapter", "part", "case", "cases", "example", "examples", "problem",
     "problems", "solution", "solutions", "task", "tasks", "training", "test", "tests", "testing",
     "evaluation", "experiment", "experiments", "performance", "accuracy", "first", "second", "third",
     "next", "previous", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
     "author", "authors", "editor", "editors", "affiliation", "affiliations", "email", "e-mail", "mail",
     "phone", "tel", "address", "website", "url", "http", "https", "www", "version", "revision", "draft",
     "category", "subject", "highlights", "supplement", "we", "i", "my", "our", "ours", "yours", "theirs",
     "him", "them", "whose", "whom",];

const NOT_A_PERSON_LAST: &[&str] = &["brain", "research", "university", "institute", "college", "school",
     "laboratory", "lab", "labs", "center", "centre", "academy", "foundation", "association", "society",
     "group", "company", "corporation", "inc", "ltd", "llc", "corp", "technologies", "technology",
     "systems", "networks", "media", "publishing", "press", "studio", "works", "team", "project",
     "department", "faculty", "engineering", "science", "sciences", "intelligence", "robotics", "analytics",
     "solutions", "services", "software", "ventures", "capital", "holdings", "industries", "global",
     "digital", "data", "communications", "electronics", "energy", "health", "pharma", "bank", "insurance",
     "consulting", "partners", "associates", "limited", "plc", "gmbh", "ag", "sa", "bv", "oy", "ab", "kg",
     "pte", "llp", "hospital", "museum", "ministry", "agency", "authority", "commission", "committee",
     "council", "board", "union", "office", "government", "parliament", "congress", "senate", "party",
     "movement", "army", "navy", "campus", "staff", "division", "gallery", "festival", "summit", "forum",
     "symposium", "workshop", "conference", "journal", "proceedings", "transactions", "letters", "review",
     "reviews", "house", "homes", "properties", "industry", "polytechnic", "observatory", "conservatory",
     "clinic", "bureau", "panel", "force", "service", "unit", "section", "branch", "headquarters", "tower",
     "hall", "yard", "gardens", "square", "avenue", "boulevard", "street", "road", "lane", "court", "plaza",
     "mall", "market", "hub", "engineering", "engineer", "manager", "director", "president", "officer",
     "consultant", "specialist", "analyst", "designer", "developer", "scientist", "researcher", "professor",
     "doctor", "dr", "head", "chief", "lead", "coordinator", "administrator", "reviewer", "assistant",
     "intern", "member", "founder", "ceo", "cto", "cfo", "coo", "teacher", "student", "writer", "reporter",
     "journalist", "secretary", "treasurer", "chairman", "chairwoman", "speaker", "moderator", "panelist",
     "associate", "technician", "operator", "driver", "worker", "clerk", "cashier", "customer", "client",
     "visitor", "guest", "delegate", "applicant", "candidate", "patient", "citizen", "resident", "taxpayer",
     "voter", "employee", "employer", "toronto", "london", "paris", "berlin", "munich", "hamburg",
     "amsterdam", "brussels", "vienna", "prague", "warsaw", "kyiv", "kiev", "moscow", "cambridge", "oxford",
     "harvard", "stanford", "berkeley", "yale", "princeton", "cornell", "waterloo", "vancouver", "montreal",
     "melbourne", "sydney", "auckland", "singapore", "mumbai", "delhi", "bangalore", "beijing", "shanghai",
     "tokyo", "seoul", "taipei", "dubai", "cairo", "lagos", "nairobi", "johannesburg", "rome", "milan",
     "madrid", "lisbon", "dublin", "edinburgh", "glasgow", "stockholm", "oslo", "helsinki", "copenhagen",
     "zurich", "geneva", "athens", "boston", "seattle", "denver", "austin", "chicago", "houston", "miami",
     "dallas", "phoenix", "portland", "aviv", "haifa", "jerusalem", "usa", "uk", "germany", "france",
     "canada", "china", "japan", "india",];

/// Имя латиницей рядом с адресом почты.
///
/// ## Почему не шаблоном
///
/// «Ashish Vaswani» и «Google Brain» устроены одинаково: две заглавные
/// слова. Отличаются они не формой, а местом: имя стоит в шапке над своим
/// адресом. Поэтому имя ищется рядом с адресом, а слова, которыми называют
/// организации и должности, отсекаются списком (см. [`not_a_person`]).
///
/// Это отдельный проход, а не шаблон: шаблон по листу не умеет смотреть по
/// месту.
fn find_names_near_mail(page_text: &PageText, padding: f32) -> Vec<NameHit> {
    let rule = CompiledRule {
        regex: email_regex().clone(),
        label: PiiPreset::Email.label().to_string(),
        check: None,
        single_line: false,
        fold: false,
        captures_surname: false,
    };
    let mut out: Vec<NameHit> = Vec::new();
    let mut seen: Vec<(usize, usize)> = Vec::new();
    for address in find_in_page(page_text, &rule, 0.0) {
        for rect in address.rects {
            for found in names_around(page_text, rect, padding) {
                // Одно имя находится по нескольким адресам рядом — по первому.
                if seen.contains(&found.range) {
                    continue;
                }
                seen.push(found.range);
                out.push(found);
            }
        }
    }
    out
}

/// Найденное имя рядом с адресом.
struct NameHit {
    /// Текст имени — как он написан в документе.
    preview: String,
    /// Зоны: по одной на строку, если имя перенесено.
    rects: Vec<Rect>,
    /// Диапазон знаков на странице: по нему находка не считается дважды.
    range: (usize, usize),
}

/// Имена рядом с адресом почты.
///
/// Смотрятся две зоны: полоса над адресом и кусок той же строки слева от
/// него («Ashish Vaswani <avaswani@google.com>»).
fn names_around(page_text: &PageText, mail: Rect, padding: f32) -> Vec<NameHit> {
    let mut out = Vec::new();
    // Полоса над адресом: там стоит имя.
    let above = Rect::new(
        mail.x0 - NAME_SLACK,
        mail.y1,
        mail.x1 + NAME_SLACK,
        mail.y1 + NAME_BAND,
    );
    // Слева на той же строке: имя перед адресом в угловых скобках.
    let beside = Rect::new(
        mail.x0 - NAME_BESIDE,
        mail.y0 - 1.0,
        mail.x0 - 1.0,
        mail.y1 + 1.0,
    );
    for (region, must_be_near) in [(above, false), (beside, true)] {
        for (first, _, text) in page_text.region_text(region) {
            for found in latin_name_regex().find_iter(&text) {
                let start = first + char_index(&text, found.start());
                let end = first + char_index(&text, found.end()).saturating_sub(1);
                let preview = page_text.original((start, end)).trim().to_string();
                if preview.is_empty() || not_a_person(&preview) {
                    continue;
                }
                let rects = match_rects(page_text, (start, end), padding);
                // На той же строке имя стоит вплотную к адресу: иначе в зону
                // попал бы конец соседней колонки.
                if must_be_near && !rects.iter().all(|rect| mail.x0 - rect.x1 <= NAME_NEAR) {
                    continue;
                }
                out.push(NameHit {
                    preview,
                    rects,
                    range: (start, end),
                });
            }
        }
    }
    out
}

/// Не человек ли это: организация, должность или город.
fn not_a_person(name: &str) -> bool {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else {
        return true;
    };
    let last = words.next_back().unwrap_or(first);
    let first = plain_word(first);
    let last = plain_word(last);
    NOT_A_PERSON_FIRST.contains(&first.as_str()) || NOT_A_PERSON_LAST.contains(&last.as_str())
}

/// Слово без знаков препинания и в нижнем регистре.
fn plain_word(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
}

/// Номер знака в строке по номеру байта.
fn char_index(text: &str, byte: usize) -> usize {
    text[..byte].chars().count()
}

/// Шаблон адреса почты — тот же, что у шаблона «Электронная почта».
fn email_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!("(?i){}", PiiPreset::Email.pattern())).expect("шаблон адреса почты")
    })
}

/// Имя латиницей: имя и фамилия, между ними может стоять инициал.
///
/// `\p{Lu}\p{Ll}` отсекает «ABC» и «РФ», а внутри слова разрешена вторая
/// заглавная (`McDonald`): иначе фамилии на две буквы терялись бы.
fn latin_name_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        const WORD: &str = r"\p{Lu}\p{Ll}[\p{Ll}\p{Lu}]*(?:-\p{Lu}\p{Ll}[\p{Ll}\p{Lu}]*)*";
        Regex::new(&format!(r"\b{WORD}(?:\s+\p{{Lu}}\.)?\s+{WORD}\b")).expect("шаблон имени")
    })
}

/// Рамка в координатах экрана — из рамки в координатах страницы.
fn display_zone(display: &PageDisplay, rect: Rect) -> RedactionZone {
    let (ax, ay) = display.to_display(rect.x0, rect.y1);
    let (bx, by) = display.to_display(rect.x1, rect.y0);
    RedactionZone {
        left: ax.min(bx),
        top: ay.min(by),
        width: (bx - ax).abs(),
        height: (by - ay).abs(),
    }
}

/// Находка второго прохода.
struct ContextHit {
    /// Текст слова — как он написан в документе.
    preview: String,
    /// Зоны: по одной на строку, если слово перенесено.
    rects: Vec<Rect>,
}

/// Ищет на странице слова, совпадающие с известными фамилиями.
fn context_surname_hits(
    page_text: &PageText,
    surnames: &[String],
    covered: &[Rect],
    padding: f32,
) -> Vec<ContextHit> {
    let mut out = Vec::new();
    for line in &page_text.lines {
        for (begin, end) in capitalised_words(page_text, *line) {
            let word: String = page_text.chars[begin..=end].iter().collect();
            if !surnames.iter().any(|known| same_stem(known, &word)) {
                continue;
            }
            let rects = match_rects(page_text, (begin, end), padding);
            if rects
                .iter()
                .any(|rect| covered.iter().any(|other| intersects(*rect, *other)))
            {
                continue;
            }
            // Слово в начале предложения, похожее на обычное слово, фамилией
            // не считаем: «Порядок» в начале фразы — не человек.
            if starts_sentence(page_text, *line, begin) && is_common_word(&word) {
                continue;
            }
            out.push(ContextHit {
                preview: page_text.original((begin, end)),
                rects,
            });
        }
    }
    out
}

/// Одно ли это слово по основе: «Соколов» и «Соколова» — одно, а
/// «Соколов» и «Кувшинов» — нет.
fn same_stem(known: &str, word: &str) -> bool {
    let first: Vec<char> = known.chars().collect();
    let second: Vec<char> = word.chars().collect();
    if first.len() < 5 || second.len() < 5 {
        return false;
    }
    // Разница длины — падежное окончание, а не другое слово.
    if (first.len() as i32 - second.len() as i32).abs() > 3 {
        return false;
    }
    let common = first
        .iter()
        .zip(second.iter())
        .take_while(|(a, b)| a == b)
        .count();
    common >= 5
}

/// Слова строки с заглавной буквы: их границы в тексте.
fn capitalised_words(page_text: &PageText, line: (usize, usize)) -> Vec<(usize, usize)> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for index in line.0..=line.1 {
        let ch = page_text.chars[index];
        if is_cyrillic_letter(ch) {
            if start.is_none() {
                start = Some(index);
            }
        } else if let Some(begin) = start.take() {
            words.push((begin, index - 1));
        }
    }
    if let Some(begin) = start {
        words.push((begin, line.1));
    }
    words
        .into_iter()
        .filter(|(begin, end)| {
            is_cyrillic_upper(page_text.chars[*begin])
                && page_text.chars[*begin + 1..=*end]
                    .iter()
                    .all(|ch| is_cyrillic_lower(*ch))
                && end - begin + 1 >= 5
        })
        .collect()
}

fn is_cyrillic_letter(ch: char) -> bool {
    is_cyrillic_upper(ch) || is_cyrillic_lower(ch)
}

/// Начинает ли слово предложение: перед ним точка, вопросительный или
/// восклицательный знак — либо начало строки.
fn starts_sentence(page_text: &PageText, line: (usize, usize), word_start: usize) -> bool {
    let mut index = word_start;
    while index > line.0 {
        index -= 1;
        let ch = page_text.chars[index];
        if ch.is_whitespace() {
            continue;
        }
        return matches!(ch, '.' | '!' | '?' | '…');
    }
    true
}

/// Обычные слова, которые стоят в начале предложения и потому не годятся в
/// фамилии.
///
/// Список короткий: в нём только слова, что встречаются в деловых бумагах
/// первыми и легко спутать с фамилией.
const COMMON_WORDS: &[&str] = &[
    "порядок",
    "приказ",
    "правила",
    "положение",
    "список",
    "состав",
    "раздел",
    "статья",
    "часть",
    "пункт",
    "приложение",
    "акт",
    "договор",
    "соглашение",
    "отчет",
    "сведения",
    "информация",
    "данные",
    "результат",
    "итоги",
    "работа",
    "задача",
    "цель",
    "цели",
    "основы",
    "основное",
    "государственный",
    "федеральный",
    "министерство",
    "ведомство",
    "учреждение",
    "организация",
    "предприятие",
    "общество",
    "больница",
    "клиника",
    "центр",
    "институт",
    "университет",
    "управление",
    "здравоохранение",
    "образование",
    "медицина",
    "диагностика",
    "профилактика",
    "лечение",
    "система",
    "комплекс",
    "программа",
    "проект",
    "мероприятие",
    "мероприятия",
    "введение",
    "заключение",
    "изменение",
    "дополнение",
    "текст",
    "случай",
    "время",
    "год",
    "года",
    "теперь",
    "также",
    "кроме",
    "после",
    "перед",
    "через",
    "между",
    "среди",
    "таким",
    "образом",
    "вместе",
    "всего",
    "всей",
    "всем",
    "всех",
    "может",
    "можно",
    "нужно",
    "следует",
    "необходимо",
    "является",
    "были",
    "было",
    "есть",
    "имеет",
    "имеют",
    "будут",
    "будет",
    "надо",
    "новый",
    "новая",
    "новое",
    "первый",
    "первая",
    "первое",
    "второй",
    "третий",
    "общий",
    "общая",
    "общее",
    "полный",
    "полная",
    "полное",
    "весь",
    "вся",
    "всё",
    "свой",
    "своя",
    "своё",
    "должен",
    "должна",
    "должно",
    "может",
    "поэтому",
    "однако",
    "либо",
    "иначе",
    "затем",
    "пока",
    "кроме",
    "сюда",
    "туда",
    "здесь",
    "там",
    "тогда",
    "тоже",
    "так",
    "тем",
    "тех",
    "этих",
    "этот",
    "эта",
    "это",
    "того",
    "том",
    "тем",
    "того",
];

/// Обычное ли это слово — без учёта регистра.
fn is_common_word(word: &str) -> bool {
    let lower = word.to_lowercase();
    COMMON_WORDS.contains(&lower.as_str())
}

/// Фамилия в найденном имени.
///
/// «Иванов И. И.» — фамилия первая, «И. И. Иванов» и «И.И.Иванов» — последняя.
/// Только эти формы и подтверждают фамилию инициалами: «Иванов Иван Иванович»
/// фамилию тоже называет, но инициалов в ней нет, а второй проход ходит
/// только по тем фамилиям, что подтверждены инициалами.
fn surname_of(found: &str) -> Option<String> {
    static LAST_TWO: OnceLock<Regex> = OnceLock::new();
    static LAST_ONE: OnceLock<Regex> = OnceLock::new();
    static FIRST: OnceLock<Regex> = OnceLock::new();
    let last_two = LAST_TWO.get_or_init(|| {
        Regex::new(r"^[А-ЯЁ]\s?\.[А-ЯЁ]\s?\.\s*([А-ЯЁ][а-яё]+)").expect("шаблон фамилии")
    });
    let last_one = LAST_ONE.get_or_init(|| {
        Regex::new(r"^[А-ЯЁ]\s?\.\s+([А-ЯЁ][а-яё]+)").expect("шаблон фамилии")
    });
    let first = FIRST.get_or_init(|| {
        Regex::new(r"^([А-ЯЁ][а-яё]+)\s+[А-ЯЁ]\s?\.(?:\s?[А-ЯЁ]\s?\.)?").expect("шаблон фамилии")
    });
    for template in [last_two, last_one, first] {
        if let Some(found) = template.captures(found.trim()) {
            if let Some(word) = found.get(1) {
                return Some(word.as_str().to_string());
            }
        }
    }
    None
}

/// Итог работы `lopdf`, сделанной до PDFium.
struct Prepared {
    /// Зоны: найденное на листе и поля формы со значением на виджете.
    hits: Vec<RedactionHit>,
    annotations: AnnotationStats,
    elsewhere: Vec<OffPageHit>,
    /// Страницы, чей поток не удалось распаковать: их не смотрели.
    unreadable: Vec<u32>,
}

impl Prepared {
    /// Правился ли документ. Каждая правка вне листа оставляет находку,
    /// поэтому пустой список значит, что вне листа ничего не тронуто.
    fn changed(&self) -> bool {
        !self.annotations.is_empty() || !self.elsewhere.is_empty()
    }
}

/// Всё, что делается через `lopdf` до PDFium.
///
/// Поля формы, чьё значение совпало, становятся зонами (`offpage::widget_hits`);
/// аннотации под зонами снимаются; вне листа ищется и убирается то же, что на
/// листе (`offpage::clean`). Порядок важен: снятые под зонами аннотации в
/// отчёт «вне листа» уже не попадают и не двоятся.
fn prepare(
    doc: &mut Document,
    rules: &[CompiledRule],
    options: &RedactOptions,
    mut hits: Vec<RedactionHit>,
) -> AppResult<Prepared> {
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, pdfdoc::page_count(doc))?;
    hits.extend(offpage::widget_hits(doc, rules, &targets, options.padding));
    let annotations = remove_annotations_in_zones(doc, &zones_by_page(&hits));
    let cleaned = offpage::clean(doc, rules, &targets);
    Ok(Prepared {
        hits,
        annotations,
        elsewhere: cleaned.hits,
        unreadable: cleaned.unreadable,
    })
}

fn zones_by_page(hits: &[RedactionHit]) -> HashMap<u32, Vec<Rect>> {
    let mut by_page: HashMap<u32, Vec<Rect>> = HashMap::new();
    for hit in hits {
        by_page.entry(hit.page).or_default().push(hit.rect.to_rect());
    }
    by_page
}

/// Пояснение для отчёта: какие страницы остались непроверенными.
///
/// Страница с нераспакованным потоком проверена не вся: в ней могло
/// остаться то, что искали. Молчать об этом — значит отдать человеку
/// пустой отчёт и сказать, что документ чист.
fn unreadable_note(pages: &[u32]) -> Option<String> {
    if pages.is_empty() {
        return None;
    }
    let list: Vec<String> = pages.iter().map(|page| page.to_string()).collect();
    Some(format!(
        "Не проверены страницы: {} — их поток не удалось распаковать",
        list.join(", ")
    ))
}

/// Пояснение для отчёта: где вне листа что нашлось.
fn elsewhere_note(hits: &[OffPageHit]) -> Option<String> {
    if hits.is_empty() {
        return None;
    }
    let mut places: Vec<&str> = Vec::new();
    for hit in hits {
        if !places.contains(&hit.place.as_str()) {
            places.push(&hit.place);
        }
    }
    Some(format!(
        "Вне листа убрано совпадений: {} — {}",
        hits.len(),
        places.join(", ")
    ))
}

// ---------------------------------------------------------------------------
// Применение
// ---------------------------------------------------------------------------

pub(crate) fn intersects(a: Rect, b: Rect) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// Лежит ли `inner` целиком внутри `outer`.
pub(crate) fn contains(outer: Rect, inner: Rect) -> bool {
    // Полпункта запаса: рамки объектов и зон считаются по-разному, и точное
    // совпадение краёв здесь недостижимо.
    inner.x0 >= outer.x0 - 0.5
        && inner.y0 >= outer.y0 - 0.5
        && inner.x1 <= outer.x1 + 0.5
        && inner.y1 <= outer.y1 + 0.5
}

pub(crate) fn quad_to_rect(q: PdfQuadPoints) -> Rect {
    Rect::new(
        q.left().value,
        q.bottom().value,
        q.right().value,
        q.top().value,
    )
}

/// Снимает объект со страницы, не освобождая его.
///
/// PDFium возвращает снятый объект во владение вызывающей стороне, и по
/// документации его положено уничтожить. На практике движок продолжает держать
/// на него ссылку, и вызов освобождения валит процесс нарушением доступа.
/// Поэтому хэндл отпускается без освобождения: память вернётся вместе с
/// закрытием документа. Для разовой обработки файла это ничтожная плата за то,
/// чтобы приложение не падало.
pub(crate) fn detach_object(page: &mut PdfPage, index: usize) -> bool {
    match page.objects_mut().remove_object_at_index(index) {
        Ok(object) => {
            std::mem::forget(object);
            true
        }
        Err(_) => false,
    }
}

//// Уцелевший фрагмент текста: что написать, откуда начать и каким кеглем.
struct Survivor {
    text: String,
    /// Начало **базовой линии**, а не нижний край рамки.
    ///
    /// PDFium ставит текстовый объект по базовой линии. Раньше сюда попадал
    /// низ рамки символа, и уцелевшие слова садились ниже строки ровно на
    /// глубину выносных элементов — на глаз это выглядело как съехавшая
    /// строка.
    x: f32,
    y: f32,
    size: f32,
    /// Ширина, которую фрагмент занимал в оригинале.
    ///
    /// По ней проверяем, что шрифт вообще смог нарисовать глифы: см.
    /// [`build_survivors`].
    expected_width: f32,
}

/// Что делать с объектом страницы.
enum ObjectPlan {
    Keep,
    Remove,
    Rewrite {
        /// Фрагменты, не попавшие в зону: их надо вернуть на страницу.
        runs: Vec<Survivor>,
        /// Шрифт **исходного** объекта.
        ///
        /// Здесь была самая заметная ошибка всей анонимизации: уцелевшие
        /// фрагменты перерисовывались встроенной Helvetica. У неё кодировка
        /// WinAnsi и кириллических глифов нет вовсе — соседние с зачёркнутым
        /// местом слова превращались в мусор, и файл выглядел испорченным.
        /// Шрифт не подменяем: берём тот же, которым текст был набран.
        font: PdfFontToken,
        /// Режим отрисовки исходного объекта.
        ///
        /// У распознанного скана текстовый слой невидимый (`Tr 3`). Новый
        /// объект по умолчанию заливается краской — и поверх картинки скана
        /// проступал бы чёрный дубль строки.
        render_mode: PdfPageTextRenderMode,
        /// Цвет исходного объекта: по умолчанию новый текст рисуется чёрным.
        fill: PdfColor,
        /// Рамка объекта — по ней вырезается растровая заплатка, если шрифт
        /// подведёт.
        bounds: Rect,
    },
    /// Переписать нельзя (текст под углом) — сразу растровая заплатка.
    Patch { bounds: Rect },
}

/// Итог правки одной страницы.
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct EraseStats {
    /// Объекты, снятые целиком.
    pub removed: u32,
    /// Объекты, пересобранные из уцелевших фрагментов.
    pub rewritten: u32,
    /// Объекты, заменённые растровой заплаткой.
    pub patched: u32,
}

//// Снимает со страницы текст, попавший в зоны, сохраняя соседей.
///
/// ## Зачем понадобился запасной план
///
/// Уцелевшие фрагменты возвращаются на страницу тем же шрифтом, которым были
/// набраны, — и обычно это работает. Но встроенный шрифт в PDF почти всегда
/// **подмножество**: в нём лежат только те глифы, что реально встретились в
/// документе. PDFium собирает новый текстовый объект по юникоду, отыскивая для
/// каждого символа код в шрифте, и на подмножестве находит не все. Вызов при
/// этом проходит успешно, объект получает правдоподобную ширину — а на
/// странице от строки остаются огрызки. Так и пропадали слова по соседству с
/// закрашенным местом.
///
/// Поэтому результат **проверяется глазами движка**: страница снимается до
/// правки и после, и в рамке каждого пересобранного объекта сравнивается
/// количество чернил. Проверка по свойствам объекта (ширина, число символов) с
/// этой задачей не справляется — она смотрит на намерение, а нам нужен факт.
///
/// Не прошедший проверку объект заменяется растровой заплаткой из снимка
/// нетронутой страницы: соседние слова остаются пиксель в пиксель, текста под
/// плашкой в файле не остаётся, и перестроение шрифта не запускается вовсе.
/// Платой идёт потеря выделяемого текста в этой одной строке.
///
/// `patch_dpi = 0` отключает и заплатки, и проверку: не сумевший переписаться
/// объект тогда просто удаляется целиком.
pub(crate) fn erase_text_in_zones<'a>(
    document: &PdfDocument<'a>,
    page: &mut PdfPage<'a>,
    zones: &[Rect],
    patch_dpi: u32,
) -> AppResult<EraseStats> {
    let mut stats = EraseStats::default();
    if zones.is_empty() {
        return Ok(stats);
    }

    // --- Шаг 1: разбор, без единой правки ---
    // Общий текст страницы нужен не только для поиска: по нему видно, где
    // между символами объекта стоял пробел, вставленный PDFium.
    let page_text = build_page_text(page)?;
    let plans: Vec<ObjectPlan> = {
        let text = page.text()?;
        let objects = page.objects();
        let mut plans = Vec::with_capacity(objects.len() as usize);
        for object in objects.iter() {
            plans.push(plan_for_object(&object, &text, &page_text, zones));
        }
        plans
    };

    // --- Шаг 2: собираем уцелевшие фрагменты, пока страница цела ---
    enum Action<'b> {
        Drop,
        Restore(Rect, Vec<PdfPageTextObject<'b>>),
        Patch(Rect),
    }

    let mut actions: Vec<(usize, Action<'a>)> = Vec::new();
    for (index, plan) in plans.into_iter().enumerate() {
        match plan {
            ObjectPlan::Keep => {}
            ObjectPlan::Remove => actions.push((index, Action::Drop)),
            ObjectPlan::Patch { bounds } => actions.push((index, Action::Patch(bounds))),
            ObjectPlan::Rewrite {
                runs,
                font,
                render_mode,
                fill,
                bounds,
            } => match build_survivors(document, &runs, font, render_mode, fill) {
                Some(objects) => actions.push((index, Action::Restore(bounds, objects))),
                None => actions.push((index, Action::Patch(bounds))),
            },
        }
    }

    // --- Шаг 3: снимок нетронутой страницы ---
    // Снимаем до первой правки: он нужен и как источник заплаток, и как
    // эталон для проверки. Потом восстановить исходный вид будет уже неоткуда.
    let interesting = actions
        .iter()
        .any(|(_, action)| matches!(action, Action::Patch(_) | Action::Restore(_, _)));
    let before = if patch_dpi > 0 && interesting {
        Some(PageSnapshot::take(page, patch_dpi)?)
    } else {
        None
    };

    // --- Шаг 4: правки, с конца к началу ---
    // Снятие объекта сдвигает индексы, поэтому идём в обратном порядке.
    actions.sort_by(|a, b| b.0.cmp(&a.0));

    let mut restored: Vec<(Rect, Vec<PdfPageTextObject<'a>>)> = Vec::new();
    let mut patches: Vec<Rect> = Vec::new();
    for (index, action) in actions {
        if !detach_object(page, index) {
            continue;
        }
        match action {
            Action::Drop => stats.removed += 1,
            Action::Restore(bounds, objects) => {
                // Без снимка проверить результат нечем — фрагменты просто
                // возвращаются на место, как было раньше.
                stats.rewritten += 1;
                restored.push((bounds, objects));
            }
            Action::Patch(bounds) => {
                if before.is_some() {
                    stats.patched += 1;
                    patches.push(bounds);
                } else {
                    stats.removed += 1;
                }
            }
        }
    }

    // --- Шаг 5: возвращаем фрагменты, запоминая, где чьи ---
    // Объекты добавляются в конец списка, поэтому каждая группа занимает
    // непрерывный отрезок индексов — по нему её потом можно снять обратно.
    let mut placed: Vec<(Rect, usize, usize)> = Vec::new();
    for (bounds, objects) in restored {
        let first = page.objects().len() as usize;
        let count = objects.len();
        for object in objects {
            page.objects_mut().add_text_object(object)?;
        }
        if count > 0 {
            placed.push((bounds, first, count));
        }
    }

    // --- Шаг 6: проверка результата и замена того, что не нарисовалось ---
    if let Some(before) = &before {
        if !placed.is_empty() {
            page.regenerate_content()?;
            let after = PageSnapshot::take(page, patch_dpi)?;

            let mut failed: Vec<(Rect, usize, usize)> = Vec::new();
            for (bounds, first, count) in &placed {
                // Считаем чернила вне зон: внутри зоны текст исчез по делу.
                let was = before.ink(*bounds, zones);
                let now = after.ink(*bounds, zones);
                // Половина — с запасом на сглаживание и на то, что зона режет
                // символ пополам. Пропажа слова даёт куда более резкий провал.
                if was > 30 && (now as f32) < was as f32 * 0.5 {
                    failed.push((*bounds, *first, *count));
                }
            }

            // Снимаем неудачные фрагменты с конца: у групп впереди индексы от
            // этого не съедут.
            failed.sort_by(|a, b| b.1.cmp(&a.1));
            for (bounds, first, count) in failed {
                for index in (first..first + count).rev() {
                    detach_object(page, index);
                }
                stats.rewritten = stats.rewritten.saturating_sub(1);
                stats.patched += 1;
                patches.push(bounds);
            }
        }

        // Заплатка внутри заплатки не нужна: внешняя содержит те же пиксели,
        // а лишняя картинка — это лишний вес файла. У совпадающих рамок
        // остаётся первая.
        let area_of = |rect: Rect| rect.width() * rect.height();
        for (index, bounds) in patches.iter().enumerate() {
            let swallowed = patches.iter().enumerate().any(|(other, area)| {
                other != index
                    && contains(*area, *bounds)
                    && (area_of(*area) > area_of(*bounds) + 0.5 || other < index)
            });
            if swallowed {
                continue;
            }
            before.stamp(document, page, *bounds, zones)?;
        }
    }

    Ok(stats)
}
// Собирает уцелевшие фрагменты в неприкреплённые текстовые объекты.
///
/// Возвращает `None`, если шрифт документа не смог нарисовать хотя бы один из
/// них: проверяем по ширине готового объекта. Пустая или невероятная ширина
/// означает, что вместо глифов подставились «пустышки», и на странице ничего
/// не появится.
fn build_survivors<'a>(
    document: &PdfDocument<'a>,
    runs: &[Survivor],
    font: PdfFontToken,
    render_mode: PdfPageTextRenderMode,
    fill: PdfColor,
) -> Option<Vec<PdfPageTextObject<'a>>> {
    let mut out = Vec::with_capacity(runs.len());
    for run in runs {
        let mut object =
            PdfPageTextObject::new(document, &run.text, font, PdfPoints::new(run.size)).ok()?;
        // Неизвестный режим не выставляем: PDFium отвергнет значение, и
        // вполне здоровый фрагмент уехал бы в растр без причины.
        if render_mode != PdfPageTextRenderMode::Unknown {
            object.set_render_mode(render_mode).ok()?;
        }
        let _ = object.set_fill_color(fill);
        object
            .translate(PdfPoints::new(run.x), PdfPoints::new(run.y))
            .ok()?;

        let bounds = object.bounds().ok()?;
        let width = (bounds.right().value - bounds.left().value).abs();
        if width < 0.5 {
            return None;
        }
        if run.expected_width > 0.5 {
            // Полтора раза в любую сторону — запас на округление метрик и на
            // символы, чью рамку PDFium считает по-своему. Всё, что за
            // пределами, — уже не тот текст.
            let ratio = width / run.expected_width;
            if !(0.5..=1.8).contains(&ratio) {
                return None;
            }
        }
        out.push(object);
    }
    Some(out)
}

/// Снимок страницы в её **собственных** координатах — без учёта `/Rotate`.
struct PageSnapshot {
    image: image::RgbImage,
    width_pt: f32,
    height_pt: f32,
}

impl PageSnapshot {
    fn take(page: &PdfPage, dpi: u32) -> AppResult<PageSnapshot> {
        let dpi = dpi.clamp(72, 600);
        let scale = dpi as f32 / 72.0;
        let display_w = page.width().value;
        let display_h = page.height().value;

        let config = PdfRenderConfig::new()
            .set_target_width((display_w * scale).round().max(1.0) as i32)
            .render_annotations(true)
            .render_form_data(true);
        // Битмап заимствует страницу, поэтому забираем пиксели и сразу его
        // отпускаем — дальше страницу нужно менять.
        let rendered = {
            let bitmap = page.render_with_config(&config)?;
            bitmap.as_image().map_err(AppError::from)?.to_rgb8()
        };

        // PDFium рисует страницу такой, какой её видно, — с применённым
        // `/Rotate`. А рамки объектов живут в собственном пространстве
        // страницы, где поворота нет. Разворачиваем картинку обратно, и дальше
        // обе системы совпадают.
        let rotation = match page.rotation() {
            Ok(PdfPageRenderRotation::Degrees90) => 90,
            Ok(PdfPageRenderRotation::Degrees180) => 180,
            Ok(PdfPageRenderRotation::Degrees270) => 270,
            _ => 0,
        };
        let image = match rotation {
            90 => image::imageops::rotate270(&rendered),
            180 => image::imageops::rotate180(&rendered),
            270 => image::imageops::rotate90(&rendered),
            _ => rendered,
        };
        let (width_pt, height_pt) = if rotation == 90 || rotation == 270 {
            (display_h, display_w)
        } else {
            (display_w, display_h)
        };

        Ok(PageSnapshot {
            image,
            width_pt,
            height_pt,
        })
    }

    /// Пиксельные границы области страницы в этом снимке.
    fn window(&self, area: Rect) -> (u32, u32, u32, u32) {
        let sx = self.image.width() as f32 / self.width_pt.max(1.0);
        let sy = self.image.height() as f32 / self.height_pt.max(1.0);
        let x0 = (area.x0 * sx).floor().clamp(0.0, self.image.width() as f32) as u32;
        let x1 = (area.x1 * sx).ceil().clamp(0.0, self.image.width() as f32) as u32;
        // Ось Y в PDF направлена вверх, в растре — вниз.
        let y0 = ((self.height_pt - area.y1) * sy)
            .floor()
            .clamp(0.0, self.image.height() as f32) as u32;
        let y1 = ((self.height_pt - area.y0) * sy)
            .ceil()
            .clamp(0.0, self.image.height() as f32) as u32;
        (x0, y0, x1, y1)
    }

    /// Сколько тёмных пикселей в области — за вычетом зон цензуры.
    ///
    /// Это и есть мерило «нарисовалось или нет». Внутри зон считать нельзя:
    /// там содержимое исчезает по делу, и разница была бы у любой удачной
    /// правки.
    fn ink(&self, area: Rect, zones: &[Rect]) -> u32 {
        let (x0, y0, x1, y1) = self.window(area);
        let sx = self.image.width() as f32 / self.width_pt.max(1.0);
        let sy = self.image.height() as f32 / self.height_pt.max(1.0);

        let mut count = 0;
        for y in y0..y1 {
            let point_y = self.height_pt - (y as f32 + 0.5) / sy;
            for x in x0..x1 {
                let point_x = (x as f32 + 0.5) / sx;
                if zones.iter().any(|zone| {
                    point_x >= zone.x0 && point_x <= zone.x1 && point_y >= zone.y0 && point_y <= zone.y1
                }) {
                    continue;
                }
                let pixel = self.image.get_pixel(x, y).0;
                // Яркость по общепринятым весам: жёлтый маркер и серый текст
                // не должны считаться пустотой.
                let luma = (pixel[0] as u32 * 299 + pixel[1] as u32 * 587 + pixel[2] as u32 * 114) / 1000;
                if luma < 170 {
                    count += 1;
                }
            }
        }
        count
    }

    /// Кладёт на страницу картинку куска, вырезанного из снимка.
    fn stamp<'a>(
        &self,
        document: &PdfDocument<'a>,
        page: &mut PdfPage<'a>,
        area: Rect,
        zones: &[Rect],
    ) -> AppResult<()> {
        // Небольшой запас по краям: рамка объекта считается по метрикам
        // шрифта, а глифы иногда вылезают за неё на доли пункта.
        let area = Rect::new(area.x0 - 0.6, area.y0 - 0.6, area.x1 + 0.6, area.y1 + 0.6);
        let sx = self.image.width() as f32 / self.width_pt.max(1.0);
        let sy = self.image.height() as f32 / self.height_pt.max(1.0);
        let (x0, y0, x1, y1) = self.window(area);
        if x1 <= x0 + 1 || y1 <= y0 + 1 {
            return Ok(());
        }

        let mut patch = image::imageops::crop_imm(&self.image, x0, y0, x1 - x0, y1 - y0).to_image();

        // Секрет не должен уехать в картинку: зоны затираем прямо в пикселях.
        // Белым, а не цветом плашки: плашка рисуется отдельно и поверх, а без
        // неё (режим «вырезать водяной знак») белое — то же, что пусто.
        let blank = image::Rgb([255u8, 255, 255]);
        for zone in zones {
            let zx0 = ((zone.x0 * sx).floor() as i64 - x0 as i64).clamp(0, patch.width() as i64);
            let zx1 = ((zone.x1 * sx).ceil() as i64 - x0 as i64).clamp(0, patch.width() as i64);
            let zy0 = (((self.height_pt - zone.y1) * sy).floor() as i64 - y0 as i64)
                .clamp(0, patch.height() as i64);
            let zy1 = (((self.height_pt - zone.y0) * sy).ceil() as i64 - y0 as i64)
                .clamp(0, patch.height() as i64);
            for y in zy0..zy1 {
                for x in zx0..zx1 {
                    patch.put_pixel(x as u32, y as u32, blank);
                }
            }
        }

        // Размер и место берём из пикселей, а не из исходной рамки: округление
        // при вырезании сдвигает края на доли пункта, и картинка обязана лечь
        // ровно туда, откуда снята.
        let width_pt = patch.width() as f32 / sx;
        let height_pt = patch.height() as f32 / sy;
        let left_pt = x0 as f32 / sx;
        let bottom_pt = self.height_pt - y1 as f32 / sy;

        let dynamic = image::DynamicImage::ImageRgb8(patch);
        let mut object = PdfPageImageObject::new_with_size(
            document,
            &dynamic,
            PdfPoints::new(width_pt),
            PdfPoints::new(height_pt),
        )?;
        object.translate(PdfPoints::new(left_pt), PdfPoints::new(bottom_pt))?;
        page.objects_mut().add_image_object(object)?;
        Ok(())
    }
}

pub fn redact(
    source: &SourceRef,
    options: &RedactOptions,
    output: &Path,
) -> AppResult<RedactReport> {
    let timer = Timer::start();
    let rules = compile_rules(options)?;
    let hits = page_hits(source, options, &rules)?;
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let prepared = prepare(&mut doc, &rules, options, hits)?;

    if prepared.hits.is_empty() && prepared.elsewhere.is_empty() {
        return Err(AppError::msg(
            "Не найдено ничего, что подходит под заданные условия",
        ));
    }

    let staging = util::scratch_dir("redact")?;
    // Отдельной функцией, чтобы документ PDFium закрылся раньше, чем
    // удаляется папка: открытый файл Windows удалить не даст.
    let result = redact_zones(source, options, doc, prepared, &staging, output, timer);
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn redact_zones(
    source: &SourceRef,
    options: &RedactOptions,
    mut prepared_doc: Document,
    prepared: Prepared,
    staging: &Path,
    output: &Path,
    timer: Timer,
) -> AppResult<RedactReport> {
    // --- Работа `lopdf` — до PDFium ---
    // Почему аннотации снимаются не им и раньше него — у
    // `remove_annotations_in_zones`; почему так же и всё вне листа — у
    // `ops::offpage`. Копия пишется уже расшифрованной, как всё, что проходит
    // через `lopdf`; без правок PDFium читает исходник с его паролем.
    let by_page = zones_by_page(&prepared.hits);
    let cleaned = staging.join("prepared.pdf");
    let (input, password) = if prepared.changed() {
        pdfdoc::save(&mut prepared_doc, &cleaned)?;
        (cleaned, None)
    } else {
        (source.as_path(), source.password())
    };
    drop(prepared_doc);

    let doc = pdfium_engine::open(&input, password)?;
    let page_count = doc.pages().len() as u32;
    let box_color = options
        .box_color
        .as_deref()
        .map(crate::ops::Rgb::parse)
        .unwrap_or_default();
    let fill = PdfColor::new(
        (box_color.r * 255.0) as u8,
        (box_color.g * 255.0) as u8,
        (box_color.b * 255.0) as u8,
        255,
    );

    let mut totals = EraseStats::default();
    let mut pages_rasterized = 0u32;

    for (number, zones) in by_page.iter() {
        if *number == 0 || *number > page_count {
            continue;
        }
        let mut page = doc.pages().get((*number - 1) as i32)?;
        // По умолчанию движок перестраивает содержимое после каждой правки. На
        // странице с сотнями объектов это сотни лишних перестроений; собираем
        // все изменения и перестраиваем один раз в конце.
        page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);

        if options.mode == RedactMode::Rasterize {
            rasterize_page(&doc, &mut page, zones, options, fill)?;
            pages_rasterized += 1;
            continue;
        }

        // --- Текст под зонами снимается со страницы ---
        let stats = erase_text_in_zones(&doc, &mut page, zones, options.raster_dpi)?;
        totals.removed += stats.removed;
        totals.rewritten += stats.rewritten;
        totals.patched += stats.patched;

        // --- Плашки поверх ---
        if !options.skip_boxes {
            for zone in zones {
                let rect = PdfRect::new_from_values(zone.y0, zone.x0, zone.y1, zone.x1);
                let mut path = PdfPagePathObject::new_rect(&doc, rect, None, None, Some(fill))?;
                path.set_fill_color(fill)?;
                page.objects_mut().add_path_object(path)?;
            }
        }

        page.regenerate_content()?;
    }

    let protected_by_engine = crate::ops::save_pdfium(&doc, output)?;
    // Документ ещё открыт, но проверять надо именно записанный файл: то, что
    // лежит на диске, и есть результат.
    drop(doc);

    let carryover = carryover_check(output, &prepared.hits);

    let mut outcome = OpOutcome::single(output, page_count, timer.ms());
    if protected_by_engine {
        outcome = outcome.note(crate::ops::NOTE_PROTECTION_BY_ENGINE);
    }
    for note in prepared.annotations.notes() {
        outcome = outcome.note(note);
    }
    if let Some(note) = elsewhere_note(&prepared.elsewhere) {
        outcome = outcome.note(note);
    }
    if let Some(note) = unreadable_note(&prepared.unreadable) {
        outcome = outcome.note(note);
    }

    Ok(RedactReport {
        outcome,
        hits: prepared.hits,
        objects_removed: totals.removed,
        objects_rewritten: totals.rewritten,
        objects_patched: totals.patched,
        pages_rasterized,
        annotations_removed: prepared.annotations.removed,
        fields_removed: prepared.annotations.fields,
        elsewhere: prepared.elsewhere,
        carryover,
    })
}

/// Решает судьбу одного объекта страницы.
fn plan_for_object(
    object: &PdfPageObject,
    text: &PdfPageText,
    page_text: &PageText,
    zones: &[Rect],
) -> ObjectPlan {
    let Ok(bounds) = object.bounds() else {
        return ObjectPlan::Keep;
    };
    let object_rect = quad_to_rect(bounds);
    if !zones.iter().any(|z| intersects(object_rect, *z)) {
        return ObjectPlan::Keep;
    }

    // Не текст — картинка или векторный путь. Разрезать их по границе зоны
    // нельзя, а оставить нельзя тем более: секрет лежит в самих пикселях.
    //
    // Но и удалять целиком — плохо. У скана вся страница состоит из одного
    // объекта-картинки, и стирать её из-за одного закрашенного слова значит
    // стереть документ. Поэтому объект, лежащий в зоне целиком, удаляется, а
    // задетый краем — заменяется растровой заплаткой, в которой зона уже
    // затёрта.
    let Some(text_object) = object.as_text_object() else {
        return if zones.iter().any(|zone| contains(*zone, object_rect)) {
            ObjectPlan::Remove
        } else {
            ObjectPlan::Patch {
                bounds: object_rect,
            }
        };
    };

    let Ok(chars) = text_object.chars(text) else {
        return ObjectPlan::Remove;
    };

    // Всё, что делает объект собой, забираем сразу: шрифт, режим отрисовки и
    // цвет. Уцелевшие фрагменты должны вернуться неотличимыми от оригинала.
    let font = text_object.font().token();
    let render_mode = text_object.render_mode();
    let fill = object.fill_color().unwrap_or(PdfColor::new(0, 0, 0, 255));

    // Разбираем объект посимвольно и собираем уцелевшие связные фрагменты.
    let mut runs: Vec<Survivor> = Vec::new();
    let mut current: Option<Survivor> = None;
    let mut any_hit = false;
    let mut slanted = false;
    // Номер последнего символа в общем тексте страницы: между символами
    // объекта в нём могут стоять пробелы, которых у самого объекта нет.
    let mut previous_position: Option<usize> = None;

    for ch in chars.iter() {
        let Some(value) = ch.unicode_char() else {
            continue;
        };
        let Ok(rect) = ch.loose_bounds().or_else(|_| ch.tight_bounds()) else {
            continue;
        };
        let char_rect = quad_to_rect(PdfQuadPoints::from_rect(&rect));
        let hit = zones.iter().any(|z| intersects(char_rect, *z));
        // Повёрнутый текст пересобрать нельзя: новый объект встанет строго
        // горизонтально, и строка развернётся поперёк страницы.
        if ch.angle_degrees().map(|a| a.abs() > 0.5).unwrap_or(false) {
            slanted = true;
        }

        if hit {
            any_hit = true;
            if let Some(run) = current.take() {
                runs.push(run);
            }
            previous_position = None;
            continue;
        }

        // Пробел между словами в распознанном слое нередко не записан
        // символом: PDFium вставляет его сам, а у текстового объекта такого
        // символа нет. Собранный заново фрагмент тогда теряет пробел, и слова
        // слипаются («клиничесаябольница»). Пробел виден в общем тексте
        // страницы: он стоит между символами объекта.
        let position = page_text.by_page_index.get(&ch.index()).copied();
        if let (Some(previous), Some(current_position)) = (previous_position, position) {
            let between = &page_text.chars[previous + 1..current_position.min(page_text.chars.len())];
            if !between.is_empty() && between.iter().any(|c| c.is_whitespace()) {
                if let Some(run) = current.as_mut() {
                    if !run.text.ends_with(char::is_whitespace) && !value.is_whitespace() {
                        run.text.push(' ');
                    }
                }
            }
        }
        previous_position = position;

        match current.as_mut() {
            Some(run) => {
                run.text.push(value);
                run.expected_width = char_rect.x1 - run.x;
            }
            None => {
                let (x, y) = match ch.origin() {
                    Ok((x, y)) => (x.value, y.value),
                    Err(_) => (char_rect.x0, char_rect.y0),
                };
                current = Some(Survivor {
                    text: value.to_string(),
                    x,
                    y,
                    size: ch.scaled_font_size().value,
                    expected_width: char_rect.x1 - x,
                });
            }
        }
    }
    if let Some(run) = current {
        runs.push(run);
    }

    if !any_hit {
        return ObjectPlan::Keep;
    }
    // Уцелело только то, что состоит из пробелов, — смысла возвращать нет.
    runs.retain(|run| !run.text.trim().is_empty());
    if runs.is_empty() {
        return ObjectPlan::Remove;
    }
    if slanted {
        return ObjectPlan::Patch {
            bounds: object_rect,
        };
    }

    ObjectPlan::Rewrite {
        runs,
        font,
        render_mode,
        fill,
        bounds: object_rect,
    }
}

// Превращает страницу в изображение с уже вжжёнными плашками.
fn rasterize_page<'a>(
    doc: &PdfDocument<'a>,
    page: &mut PdfPage<'a>,
    zones: &[Rect],
    options: &RedactOptions,
    fill: PdfColor,
) -> AppResult<()> {
    let dpi = options.raster_dpi.clamp(72, 600);
    let scale = dpi as f32 / 72.0;
    let (page_w, page_h) = (page.width().value, page.height().value);

    let config = PdfRenderConfig::new()
        .set_target_width((page_w * scale).round().max(1.0) as i32)
        .render_annotations(true)
        .render_form_data(true);
    // Битмап заимствует страницу, поэтому забираем пиксели и сразу его
    // отпускаем — дальше страницу нужно менять.
    let mut image = {
        let bitmap = page.render_with_config(&config)?;
        bitmap.as_image().map_err(AppError::from)?.to_rgb8()
    };

    // Закрашиваем зоны прямо в пикселях: под краской не остаётся ничего,
    // потому что страница целиком заменяется этой картинкой.
    if !options.skip_boxes {
        let px = image::Rgb([
            (fill.red() as u32).min(255) as u8,
            (fill.green() as u32).min(255) as u8,
            (fill.blue() as u32).min(255) as u8,
        ]);
        let sx = image.width() as f32 / page_w.max(1.0);
        let sy = image.height() as f32 / page_h.max(1.0);
        for zone in zones {
            // Ось Y в PDF направлена вверх, в растре — вниз.
            let x0 = (zone.x0 * sx).floor().max(0.0) as u32;
            let x1 = (zone.x1 * sx).ceil().min(image.width() as f32) as u32;
            let y0 = ((page_h - zone.y1) * sy).floor().max(0.0) as u32;
            let y1 = ((page_h - zone.y0) * sy).ceil().min(image.height() as f32) as u32;
            for y in y0..y1 {
                for x in x0..x1 {
                    image.put_pixel(x, y, px);
                }
            }
        }
    }

    // Выбрасываем всё содержимое страницы и кладём вместо него картинку.
    page.set_content_regeneration_strategy(PdfPageContentRegenerationStrategy::Manual);
    let existing = page.objects().len();
    for _ in 0..existing {
        detach_object(page, 0);
    }

    let dynamic = image::DynamicImage::ImageRgb8(image);
    // Картинка растягивается на всю страницу: ширину задаём явно, высота
    // подбирается из пропорций, поэтому геометрия листа не меняется.
    let object = PdfPageImageObject::new_with_size(
        doc,
        &dynamic,
        PdfPoints::new(page_w),
        PdfPoints::new(page_h),
    )?;
    page.objects_mut().add_image_object(object)?;
    page.regenerate_content()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Аннотации под плашками
// ---------------------------------------------------------------------------
//
// Правка содержимого страницы аннотаций не касается вовсе: они лежат в
// `/Annots`, отдельно от потока содержимого, и любой просмотрщик рисует их
// **поверх** страницы. Заметка `/FreeText` над замазанной фамилией остаётся
// видна прямо на чёрной плашке, а её текст лежит в `/Contents`, в `/RC` и в
// потоке внешнего вида `/AP`. Поле формы — то же самое, только значение ещё и
// в самой форме (`/V`).
//
// Снимаем через `lopdf`, а не через PDFium, по двум причинам:
//
// * Дерево полей `/AcroForm` публичным API PDFium не правится, а значение
//   поля живёт там, а не в виджете.
// * `FPDFPage_RemoveAnnot` только вынимает ссылку из `/Annots`. Сироту PDFium
//   при записи не сохраняет — проверено пробником на сборке 7881, — но на
//   словарь заметки ссылаются и другие: дерево структуры (`/OBJR`), ответы
//   (`/IRT`), окно (`/Parent`). С такой ссылкой словарь уехал бы в результат
//   со всем текстом. Здесь он заменяется на `null`.
//
// И снимаем **до** PDFium: снимок страницы для растровых заплаток и режим
// «в картинку» рисуются с аннотациями, и снятая позже заметка успела бы
// впечататься в содержимое страницы.

/// Итог снятия аннотаций под плашками.
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct AnnotationStats {
    /// Аннотации, снятые со страниц, вместе с ответами на них. Всплывающие
    /// окна не считаются: окно — часть своей аннотации, а не отдельная находка.
    pub removed: u32,
    /// Поля формы, убранные из `/AcroForm` вместе с последним своим виджетом.
    pub fields: u32,
    /// Снят шаблон XFA.
    pub xfa: bool,
}

impl AnnotationStats {
    pub fn is_empty(&self) -> bool {
        self.removed == 0 && self.fields == 0 && !self.xfa
    }

    /// Пояснения для отчёта: человек должен понять, почему с листа пропало
    /// то, чего он не замазывал целиком.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.removed > 0 {
            notes.push(format!(
                "Под плашками снято аннотаций: {} — их рисуют поверх страницы, и текст \
                 заметки остался бы виден на плашке и лежал бы в файле",
                self.removed
            ));
        }
        if self.fields > 0 {
            notes.push(format!(
                "Убрано полей формы: {} — значение поля хранится в самой форме и пережило бы плашку",
                self.fields
            ));
        }
        if self.xfa {
            notes.push("Снят шаблон формы XFA: в нём дублируются значения полей".into());
        }
        notes
    }
}

/// Аннотация, как она нужна для решения: что это, где лежит и с кем связана.
pub(crate) struct AnnotEntry {
    /// Сам элемент `/Annots` — ссылка или, изредка, словарь прямо в массиве.
    item: Object,
    id: Option<ObjectId>,
    pub(crate) subtype: Vec<u8>,
    pub(crate) rect: Option<Rect>,
    /// У всплывающего окна — аннотация, которой оно принадлежит.
    parent: Option<ObjectId>,
    /// `/IRT`: на какую аннотацию это ответ.
    reply_to: Option<ObjectId>,
    /// `/Popup`: окно этой аннотации.
    popup: Option<ObjectId>,
}

impl AnnotEntry {
    /// Нечитаемый элемент (битая ссылка, `null`) получает пустые поля: он
    /// ничего не задевает и остаётся в массиве как был — чинить чужой файл
    /// здесь не наша задача.
    fn read(doc: &Document, item: Object) -> AnnotEntry {
        let id = item.as_reference().ok();
        let dict = match &item {
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            Object::Dictionary(dict) => Some(dict),
            _ => None,
        };
        let reference = |key: &[u8]| {
            dict.and_then(|d| d.get(key).ok())
                .and_then(|o| o.as_reference().ok())
        };
        let subtype = dict
            .and_then(|d| d.get(b"Subtype").and_then(Object::as_name).ok())
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let rect = dict
            .and_then(|d| d.get(b"Rect").ok())
            .and_then(|o| match o {
                Object::Reference(id) => doc.get_object(*id).ok(),
                other => Some(other),
            })
            .and_then(|o| o.as_array().ok())
            .and_then(|values| {
                let numbers: Vec<f32> = values.iter().filter_map(|v| v.as_float().ok()).collect();
                (numbers.len() == 4)
                    .then(|| Rect::new(numbers[0], numbers[1], numbers[2], numbers[3]))
            });
        AnnotEntry {
            id,
            subtype,
            rect,
            parent: reference(b"Parent"),
            reply_to: reference(b"IRT"),
            popup: reference(b"Popup"),
            item,
        }
    }

    pub(crate) fn is_popup(&self) -> bool {
        self.subtype == b"Popup"
    }

    /// Словарь аннотации — прямо из массива или по ссылке.
    pub(crate) fn dict<'d>(&'d self, doc: &'d Document) -> Option<&'d Dictionary> {
        match &self.item {
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            Object::Dictionary(dict) => Some(dict),
            _ => None,
        }
    }
}

/// Снимает со страниц аннотации, задетые зонами цензуры.
///
/// `zones` — по номерам страниц с единицы, в пользовательском пространстве
/// страницы, то есть там же, где `/Rect` аннотаций: без учёта `/Rotate`.
///
/// Правило одно для всех видов, ссылки не исключение: задела рамка зону —
/// аннотация уходит. Вслед за ней уходят её всплывающее окно и ответы на неё
/// (`/IRT`): окно показывает её же текст, а ответ без исходной реплики —
/// обсуждение того, что замазали. Собственная рамка окна при этом не решает
/// ничего: окно не содержит страницы и ничего на ней не открывает.
///
/// Словари снятых аннотаций заменяются на `null`, а не просто теряют ссылку:
/// на аннотацию может ссылаться ещё и дерево структуры (`/OBJR`), и тогда
/// при записи уцелел бы объект со всем текстом.
pub(crate) fn remove_annotations_in_zones(
    doc: &mut Document,
    zones: &HashMap<u32, Vec<Rect>>,
) -> AnnotationStats {
    let pages: Vec<u32> = zones
        .iter()
        .filter(|(_, rects)| !rects.is_empty())
        .map(|(number, _)| *number)
        .collect();
    remove_annotations_where(doc, &pages, |_, number, entry| {
        entry.rect.is_some_and(|rect| {
            zones
                .get(&number)
                .is_some_and(|rects| rects.iter().any(|zone| intersects(rect, *zone)))
        })
    })
}

/// Снимает со страниц `pages` аннотации, о которых `decide` сказал «да», —
/// по тем же правилам, что и под зонами: вслед уходят окна и ответы, словари
/// заменяются на `null`, поле формы уходит с последним виджетом.
///
/// Окно, у которого есть хозяин, `decide` не спрашивается: оно решается по
/// хозяину. Так же снимает аннотации по совпавшему тексту анонимизация вне
/// листа (`ops::offpage`).
pub(crate) fn remove_annotations_where(
    doc: &mut Document,
    pages: &[u32],
    mut decide: impl FnMut(&Document, u32, &AnnotEntry) -> bool,
) -> AnnotationStats {
    let mut stats = AnnotationStats::default();
    let page_ids = pdfdoc::page_ids(doc);
    let mut doomed: Vec<ObjectId> = Vec::new();
    let mut widgets: Vec<ObjectId> = Vec::new();

    for &number in pages {
        let Some(&page_id) = (number as usize)
            .checked_sub(1)
            .and_then(|index| page_ids.get(index))
        else {
            continue;
        };

        // Массив бывает прямо в словаре страницы и бывает отдельным объектом.
        let (holder, items) = match doc.get_dictionary(page_id).ok().and_then(|d| d.get(b"Annots").ok()) {
            Some(Object::Reference(id)) => match doc.get_object(*id).and_then(Object::as_array) {
                Ok(items) => (Some(*id), items.clone()),
                Err(_) => continue,
            },
            Some(Object::Array(items)) => (None, items.clone()),
            _ => continue,
        };

        let entries: Vec<AnnotEntry> = items
            .into_iter()
            .map(|item| AnnotEntry::read(doc, item))
            .collect();
        let mut gone = vec![false; entries.len()];

        for (index, entry) in entries.iter().enumerate() {
            // Окно с хозяином решается по хозяину — ниже.
            if entry.is_popup() && entry.parent.is_some() {
                continue;
            }
            if decide(doc, number, entry) {
                gone[index] = true;
            }
        }

        // Окна и ответы — до неподвижной точки: ответ на ответ тоже уходит.
        loop {
            let mut owners: Vec<ObjectId> = Vec::new();
            let mut popups: Vec<ObjectId> = Vec::new();
            for (entry, &removed) in entries.iter().zip(&gone) {
                if removed {
                    owners.extend(entry.id);
                    popups.extend(entry.popup);
                }
            }
            let mut changed = false;
            for (index, entry) in entries.iter().enumerate() {
                if gone[index] {
                    continue;
                }
                let follows = entry.reply_to.is_some_and(|id| owners.contains(&id))
                    || (entry.is_popup() && entry.parent.is_some_and(|id| owners.contains(&id)))
                    || entry.id.is_some_and(|id| popups.contains(&id));
                if follows {
                    gone[index] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }

        if !gone.contains(&true) {
            continue;
        }

        let mut kept: Vec<Object> = Vec::with_capacity(entries.len());
        for (entry, removed) in entries.into_iter().zip(gone) {
            if !removed {
                kept.push(entry.item);
                continue;
            }
            if !entry.is_popup() {
                stats.removed += 1;
            }
            if entry.subtype == b"Widget" {
                widgets.extend(entry.id);
            }
            doomed.extend(entry.id);
            // Окно, которого нет в `/Annots`, всё равно объект со ссылкой.
            doomed.extend(entry.popup);
        }

        match holder {
            Some(id) => {
                if let Ok(object) = doc.get_object_mut(id) {
                    *object = Object::Array(kept);
                }
            }
            None => {
                if let Ok(page) = doc.get_dictionary_mut(page_id) {
                    page.set("Annots", kept);
                }
            }
        }
    }

    if !widgets.is_empty() {
        detach_widgets(doc, &widgets, &mut doomed, &mut stats);
    }

    for id in doomed {
        if let Some(object) = doc.objects.get_mut(&id) {
            *object = Object::Null;
        }
    }
    stats
}

/// Убирает снятые виджеты из дерева полей формы.
///
/// Значение поля (`/V`) живёт в словаре **поля**, а виджет — только его
/// изображение на странице. Сними один виджет — и значение осталось бы в
/// `/AcroForm`, откуда его достаёт любая читалка форм.
///
/// Поле уходит вместе с последним своим виджетом. Если у поля есть виджеты
/// вне зон — например, то же поле повторено на другой странице, — поле
/// остаётся: там его значение видно и без нас, и замазывали не его.
fn detach_widgets(
    doc: &mut Document,
    widgets: &[ObjectId],
    doomed: &mut Vec<ObjectId>,
    stats: &mut AnnotationStats,
) {
    let Some(form) = acro_form_id(doc) else {
        return;
    };

    for &widget in widgets {
        let mut node = widget;
        // Поле считаем один раз — по первому словарю с именем `/T`: у виджета,
        // слитого с полем, это он сам, у отдельного виджета — его поле.
        let mut counted = false;
        loop {
            let (named, parent) = match doc.get_dictionary(node) {
                Ok(dict) => (
                    dict.has(b"T"),
                    dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok()),
                ),
                Err(_) => break,
            };
            if named && !counted {
                stats.fields += 1;
                counted = true;
            }
            // Корневое поле лежит в `/Fields`; кривые файлы кладут туда и
            // вложенные. Порядок вычислений `/CO` ссылается на поля напрямую.
            unlink(doc, form, b"Fields", node);
            unlink(doc, form, b"CO", node);

            let Some(parent) = parent else { break };
            // Родитель остался без детей — значит, и сам больше не нужен:
            // пустое поле с именем и значением — та же утечка.
            if unlink(doc, parent, b"Kids", node) == Some(0) {
                doomed.push(parent);
                node = parent;
            } else {
                break;
            }
        }
    }

    // Форма XFA хранит значения полей своим пакетом данных, мимо `/Fields`.
    // Читалки с поддержкой XFA показали бы снятое поле оттуда.
    if let Ok(dict) = doc.get_dictionary_mut(form) {
        if dict.remove(b"XFA").is_some() {
            stats.xfa = true;
        }
    }
}

/// Словарь `/AcroForm` отдельным объектом.
///
/// Встроенный прямо в каталог словарь выносится в свой объект: так его можно
/// править по номеру, как любой другой, а смысл документа не меняется.
fn acro_form_id(doc: &mut Document) -> Option<ObjectId> {
    let form = doc.catalog().ok()?.get(b"AcroForm").ok()?.clone();
    match form {
        Object::Reference(id) => Some(id),
        Object::Dictionary(dict) => {
            let id = doc.add_object(dict);
            doc.catalog_mut().ok()?.set("AcroForm", Object::Reference(id));
            Some(id)
        }
        _ => None,
    }
}

/// Убирает ссылку на `target` из массива `key` в словаре `owner`.
///
/// Массив бывает прямо в словаре и бывает отдельным объектом по ссылке — во
/// втором случае правка словаря завела бы новый массив рядом со старым.
/// Возвращает, сколько элементов осталось, или `None`, если ссылки не было.
fn unlink(doc: &mut Document, owner: ObjectId, key: &[u8], target: ObjectId) -> Option<usize> {
    let value = doc.get_dictionary(owner).ok()?.get(key).ok()?.clone();
    let (array_id, mut items) = match value {
        Object::Reference(id) => (Some(id), doc.get_object(id).ok()?.as_array().ok()?.clone()),
        Object::Array(items) => (None, items),
        _ => return None,
    };
    let before = items.len();
    items.retain(|item| item.as_reference().map_or(true, |id| id != target));
    if items.len() == before {
        return None;
    }
    let left = items.len();
    match array_id {
        Some(id) => *doc.get_object_mut(id).ok()? = Object::Array(items),
        None => doc.get_dictionary_mut(owner).ok()?.set(key.to_vec(), items),
    }
    Some(left)
}

// ---------------------------------------------------------------------------
// Шредер метаданных
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShredderOptions {
    /// Сведения о документе: автор, заголовок, программа-создатель, даты.
    #[serde(default = "yes")]
    pub clear_document_info: bool,
    /// Поток XMP — второй, «скрытый» набор метаданных, про который часто
    /// забывают. Именно там остаются идентификаторы правок и учётных записей.
    #[serde(default = "yes")]
    pub clear_xmp: bool,
    /// Приватные данные программ (`/PieceInfo`): Word, Illustrator и другие
    /// оставляют там свои внутренние структуры.
    #[serde(default = "yes")]
    pub clear_piece_info: bool,
    /// Вложенные файлы и встроенный JavaScript.
    #[serde(default = "yes")]
    pub clear_attachments: bool,
    /// Скрытые сведения каталога: `/SpiderInfo` и вложения в `/Names`.
    #[serde(default = "yes")]
    pub clear_hidden_data: bool,
    /// Имена авторов, даты и темы примечаний. Текст самих примечаний остаётся.
    #[serde(default = "yes")]
    pub clear_annotation_authors: bool,
    /// Удалить примечания и комментарии целиком — вместе с текстом.
    #[serde(default)]
    pub remove_annotations: bool,
    /// Exif, XMP и IPTC внутри встроенных изображений.
    #[serde(default = "yes")]
    pub clear_image_exif: bool,
    /// Идентификатор файла `/ID`. Он одинаков у всех версий документа и
    /// позволяет связать копии между собой.
    #[serde(default = "yes")]
    pub randomize_file_id: bool,
    /// Структурное дерево доступности. Иногда содержит исходные заголовки и
    /// альтернативные тексты с личными данными.
    #[serde(default)]
    pub clear_structure_tree: bool,
    /// Закладки документа: по ним видно, что человек читал и что отмечал.
    #[serde(default)]
    pub clear_outlines: bool,
}

fn yes() -> bool {
    true
}

impl Default for ShredderOptions {
    fn default() -> Self {
        ShredderOptions {
            clear_document_info: true,
            clear_xmp: true,
            clear_piece_info: true,
            clear_attachments: true,
            clear_hidden_data: true,
            clear_annotation_authors: true,
            remove_annotations: false,
            clear_image_exif: true,
            randomize_file_id: true,
            clear_structure_tree: false,
            clear_outlines: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShredderReport {
    pub outcome: OpOutcome,
    /// Что именно было найдено и удалено — построчный отчёт для пользователя.
    pub removed: Vec<String>,
}

/// Глубокая очистка документа от всего, что может рассказать о его
/// происхождении.
///
/// Отдельно отмечу неочевидное: пересохранение документа целиком само по себе
/// стирает историю инкрементальных правок. В PDF каждое сохранение может
/// дописываться в конец файла, а прежние версии объектов остаются лежать
/// рядом — вместе с удалёнными когда-то страницами и старыми редакциями
/// текста. `lopdf` пишет файл заново, поэтому «хвосты» исчезают.
/// Снимает сведения о документе (`/Info` в трейлере).
///
/// Возвращает, что именно нашли, — чтобы вызывающий мог сказать об этом
/// человеку, а не промолчать.
pub fn clear_document_info(doc: &mut Document) -> Vec<String> {
    let info = pdfdoc::info_dict(doc);
    let found: Vec<String> = info
        .iter()
        .map(|(k, _)| String::from_utf8_lossy(k).to_string())
        .collect();
    if let Ok(Object::Reference(id)) = doc.trailer.get(b"Info").cloned() {
        doc.objects.remove(&id);
    }
    doc.trailer.remove(b"Info");
    if found.is_empty() {
        Vec::new()
    } else {
        vec![format!("Сведения о документе: {}", found.join(", "))]
    }
}

/// Снимает потоки XMP — второй, «скрытый» набор метаданных.
///
/// XMP встречается не только в каталоге: его прикрепляют к страницам,
/// изображениям и формам.
pub fn clear_xmp(doc: &mut Document) -> Vec<String> {
    let mut count = 0;
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        if let Ok(object) = doc.get_object_mut(id) {
            let removed_here = match object {
                Object::Dictionary(d) => d.remove(b"Metadata").is_some(),
                Object::Stream(s) => s.dict.remove(b"Metadata").is_some(),
                _ => false,
            };
            if removed_here {
                count += 1;
            }
        }
    }
    if let Ok(catalog) = doc.catalog_mut() {
        if catalog.remove(b"Metadata").is_some() {
            count += 1;
        }
    }
    if count > 0 {
        vec![format!("Потоки XMP: {count}")]
    } else {
        Vec::new()
    }
}

/// Снимает приватные данные программ (`/PieceInfo`): Word, Illustrator и
/// другие оставляют там свои внутренние структуры.
pub fn clear_piece_info(doc: &mut Document) -> Vec<String> {
    let mut count = 0;
    if let Ok(catalog) = doc.catalog_mut() {
        if catalog.remove(b"PieceInfo").is_some() {
            count += 1;
        }
    }
    for page_id in pdfdoc::page_ids(doc) {
        if let Ok(page) = doc.get_dictionary_mut(page_id) {
            if page.remove(b"PieceInfo").is_some() {
                count += 1;
            }
        }
    }
    if count > 0 {
        vec![format!("Приватные данные программ (/PieceInfo): {count}")]
    } else {
        Vec::new()
    }
}

/// Снимает все метаданные документа разом.
///
/// Один проход на все три места, где они лежат. Зовут и шредер, и компрессор:
/// наборы снимать по-разному нельзя, иначе обещание панели перестаёт
/// совпадать с результатом — человек жмёт «Удалить метаданные» и отправляет
/// файл, в котором автор и заголовок остались.
pub fn strip_metadata(doc: &mut Document) -> Vec<String> {
    let mut removed = Vec::new();
    removed.extend(clear_document_info(doc));
    removed.extend(clear_xmp(doc));
    removed.extend(clear_piece_info(doc));
    removed
}

pub fn shred_metadata(
    source: &SourceRef,
    options: &ShredderOptions,
    output: &Path,
) -> AppResult<ShredderReport> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let mut removed: Vec<String> = Vec::new();

    if options.clear_document_info {
        removed.extend(clear_document_info(&mut doc));
    }

    if options.clear_xmp {
        removed.extend(clear_xmp(&mut doc));
    }

    if options.clear_piece_info {
        removed.extend(clear_piece_info(&mut doc));
    }

    if options.clear_attachments {
        let mut what: Vec<String> = Vec::new();
        // `/Names` целиком не снимаем: там же именованные назначения, на
        // которых держатся ссылки и закладки.
        let stripped = active::strip_names(&mut doc);
        if stripped.embedded_files {
            what.push("вложенные файлы документа".into());
        }
        if stripped.javascript {
            what.push("сценарии JavaScript документа".into());
        }
        if let Ok(catalog) = doc.catalog_mut() {
            // `/OpenAction` снимает шредер сам: `active::strip_active_content`
            // делает это для всех, кто его зовёт.
            if catalog.remove(b"AA").is_some() {
                what.push("дополнительные действия документа".into());
            }
            if catalog.remove(b"EmbeddedFiles").is_some() {
                what.push("встроенные файлы".into());
            }
        }
        // Каталогом дело не кончается: вложения и сценарии живут и в
        // аннотациях, ссылках, закладках, полях.
        let deep = active::strip_active_content(&mut doc);
        for (count, label) in [
            (deep.attachment_annotations, "аннотации-вложения"),
            (deep.associated_files, "связанные файлы (/AF)"),
            (deep.embedded_elsewhere, "прочие встроенные файлы"),
            (deep.actions, "действия JavaScript, запуска и внешних файлов"),
            (deep.additional_actions, "дополнительные действия страниц, аннотаций и полей (/AA)"),
            (deep.open_action, "действие при открытии документа (/OpenAction)"),
            (deep.xfa, "формы XFA (/XFA)"),
            (deep.rich_media, "мультимедиа (/RichMedia, /RichMediaExecute)"),
            (deep.script_uris, "адреса сценариев (javascript:)"),
        ] {
            if count > 0 {
                what.push(format!("{label}: {count}"));
            }
        }
        if !what.is_empty() {
            removed.push(format!("Активное содержимое: {}", what.join(", ")));
        }
    }

    if options.clear_structure_tree {
        if let Ok(catalog) = doc.catalog_mut() {
            let mut hit = false;
            hit |= catalog.remove(b"StructTreeRoot").is_some();
            hit |= catalog.remove(b"MarkInfo").is_some();
            if hit {
                removed.push("Дерево структуры документа".into());
            }
        }
    }

    if options.clear_hidden_data {
        removed.extend(sanitize::clear_catalog_extras(&mut doc));
    }

    if options.clear_outlines {
        removed.extend(sanitize::clear_outlines(&mut doc));
    }

    // Два режима примечаний: удалить целиком или оставить текст без авторов.
    // Молча выбирать один из них нельзя — человек должен знать, что получит.
    if options.remove_annotations {
        removed.extend(sanitize::remove_annotations(&mut doc));
    } else {
        if options.clear_annotation_authors {
            let count = sanitize::anonymize_annotations(&mut doc);
            if count > 0 {
                removed.push(format!("Авторы, даты и темы примечаний: {count}"));
            }
        }
        // Опасные действия у оставшихся ссылок и полей снимаются и здесь:
        // примечание ушло, а ссылка осталась — с ней остаётся и действие.
        let actions = sanitize::clear_unsafe_annotation_actions(&mut doc);
        if actions > 0 {
            removed.push(format!("Снято опасных действий у ссылок и полей: {actions}"));
        }
    }

    if options.clear_image_exif {
        removed.extend(sanitize::clean_images(&mut doc));
    }

    if options.randomize_file_id {
        let fresh = Object::Array(vec![
            Object::String(uuid::Uuid::new_v4().as_bytes().to_vec(), lopdf::StringFormat::Hexadecimal),
            Object::String(uuid::Uuid::new_v4().as_bytes().to_vec(), lopdf::StringFormat::Hexadecimal),
        ]);
        doc.trailer.set("ID", fresh);
        removed.push("Идентификатор файла заменён на новый".into());
    }

    let page_count = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    // `save` возвращает Producer «marinPDF»; если пользователь просил стереть
    // сведения о документе — убираем и его.
    if options.clear_document_info {
        let mut reopened = Document::load(output)?;
        if let Ok(Object::Reference(id)) = reopened.trailer.get(b"Info").cloned() {
            reopened.objects.remove(&id);
        }
        reopened.trailer.remove(b"Info");
        // Писатель общий: формат остаётся тем же, что и у остальных операций.
        // `prepare_trailer` здесь не зовём намеренно — он бы создал `/Info`
        // заново, вместе с `Producer`.
        pdfdoc::write_document(&mut reopened, output)?;
    }

    removed.push("История инкрементальных правок стёрта пересборкой файла".into());

    Ok(ShredderReport {
        outcome: OpOutcome::single(output, page_count, timer.ms()),
        removed,
    })
}

// Разбор примечаний и чистка картинок живут в `ops::sanitize`: шредер зовёт
// их по флагам, а `audit` — чтобы показать, что именно найдётся.

/// Быстрая проверка: что интересного припрятано в файле. Показывается перед
/// очисткой, чтобы человек понимал, от чего избавляется.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyAudit {
    pub document_info: Vec<(String, String)>,
    pub has_xmp: bool,
    pub has_piece_info: bool,
    pub has_attachments: bool,
    pub has_open_action: bool,
    pub annotations_with_author: u32,
    pub images_with_exif: u32,
    pub has_structure_tree: bool,
}

pub fn audit(source: &SourceRef) -> AppResult<PrivacyAudit> {
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let info: Dictionary = pdfdoc::info_dict(&doc);

    let document_info: Vec<(String, String)> = info
        .iter()
        .filter_map(|(k, v)| {
            let key = String::from_utf8_lossy(k).to_string();
            let value = match v {
                // Только `decode_text_string`, и никакого `from_utf8_lossy`.
                // Текстовые строки PDF бывают в двух кодировках: однобайтовой
                // PDFDocEncoding и UTF-16BE с меткой порядка байтов. Word и
                // все, кто пишет кириллицу, выбирают вторую — и разбор её как
                // UTF-8 давал в панели шредера ровно те «кракозябры», которые
                // пользователь и увидел. Панель свойств читала те же поля
                // правильно, отчего казалось, что виноват документ.
                Object::String(..) => lopdf::decode_text_string(v)
                    .unwrap_or_else(|_| String::from_utf8_lossy(v.as_str().unwrap_or(b"")).to_string()),
                other => format!("{other:?}"),
            };
            if value.trim().is_empty() {
                None
            } else {
                Some((key, value))
            }
        })
        .collect();

    let catalog_has = |key: &[u8]| doc.catalog().map(|c| c.has(key)).unwrap_or(false);

    let mut annotations_with_author = 0;
    for page_id in pdfdoc::page_ids(&doc) {
        if let Ok(Object::Array(items)) = doc
            .get_dictionary(page_id)
            .and_then(|d| d.get(b"Annots"))
            .cloned()
        {
            for item in items {
                if let Ok(id) = item.as_reference() {
                    if let Ok(annot) = doc.get_dictionary(id) {
                        if annot.has(b"T") || annot.has(b"CreationDate") {
                            annotations_with_author += 1;
                        }
                    }
                }
            }
        }
    }

    let images_with_exif = doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|s| {
            s.dict
                .get(b"Subtype")
                .and_then(|o| o.as_name())
                .map(|n| n == b"Image")
                .unwrap_or(false)
                && imaging::strip_jpeg_metadata(&s.content).is_some()
        })
        .count() as u32;

    Ok(PrivacyAudit {
        document_info,
        has_xmp: catalog_has(b"Metadata"),
        has_piece_info: catalog_has(b"PieceInfo"),
        has_attachments: active::has_embedded_files(&doc),
        has_open_action: catalog_has(b"OpenAction") || catalog_has(b"AA"),
        annotations_with_author,
        images_with_exif,
        has_structure_tree: catalog_has(b"StructTreeRoot"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    /// Одностраничный документ без содержимого: для `/Annots` и дерева полей
    /// большего не нужно.
    fn blank() -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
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
        (doc, page_id)
    }

    fn annotation(subtype: &str, rect: [i64; 4]) -> Dictionary {
        dictionary! {
            "Type" => "Annot",
            "Subtype" => Object::Name(subtype.as_bytes().to_vec()),
            "Rect" => rect.iter().map(|v| Object::Integer(*v)).collect::<Vec<_>>(),
        }
    }

    fn zone(x0: f32, y0: f32, x1: f32, y1: f32) -> HashMap<u32, Vec<Rect>> {
        HashMap::from([(1, vec![Rect::new(x0, y0, x1, y1)])])
    }

    fn annots(doc: &Document, page_id: ObjectId) -> Vec<ObjectId> {
        let value = doc.get_dictionary(page_id).unwrap().get(b"Annots").unwrap();
        let items = match value {
            Object::Reference(id) => doc.get_object(*id).unwrap().as_array().unwrap(),
            other => other.as_array().unwrap(),
        };
        items.iter().filter_map(|item| item.as_reference().ok()).collect()
    }

    #[test]
    fn a_shared_field_leaves_only_with_its_last_widget() {
        // Одно поле, два виджета: над плашкой и поодаль. Значение живёт в
        // поле, а не в виджете.
        let (mut doc, page_id) = blank();
        let field = doc.new_object_id();
        let mut near = annotation("Widget", [100, 100, 200, 120]);
        near.set("Parent", field);
        let mut far = annotation("Widget", [100, 600, 200, 620]);
        far.set("Parent", field);
        let (near, far) = (doc.add_object(near), doc.add_object(far));
        doc.objects.insert(
            field,
            Object::Dictionary(dictionary! {
                "FT" => "Tx",
                "T" => Object::string_literal("fio"),
                "V" => pdfdoc::text_string("Петров"),
                "Kids" => vec![near.into(), far.into()],
            }),
        );
        doc.get_dictionary_mut(page_id)
            .unwrap()
            .set("Annots", vec![near.into(), far.into()]);
        // Форма прямо в каталоге, и у неё есть XFA.
        doc.catalog_mut().unwrap().set(
            "AcroForm",
            dictionary! {
                "Fields" => vec![field.into()],
                "XFA" => Object::string_literal("<xdp/>"),
            },
        );

        let first = remove_annotations_in_zones(&mut doc, &zone(90.0, 90.0, 210.0, 130.0));
        assert_eq!((first.removed, first.fields), (1, 0));
        assert_eq!(annots(&doc, page_id), vec![far]);
        let kids = doc.get_dictionary(field).unwrap().get(b"Kids").unwrap().as_array().unwrap();
        assert_eq!(kids.len(), 1, "поле обязано остаться с дальним виджетом");
        assert!(first.xfa, "XFA дублирует значения — снимается вместе с виджетом");

        let second = remove_annotations_in_zones(&mut doc, &zone(90.0, 590.0, 210.0, 630.0));
        assert_eq!((second.removed, second.fields), (1, 1));
        assert_eq!(doc.get_object(field).unwrap(), &Object::Null, "значение поля осталось в файле");
        let form = match doc.catalog().unwrap().get(b"AcroForm").unwrap() {
            Object::Reference(id) => doc.get_dictionary(*id).unwrap(),
            other => panic!("форма не вынесена в объект: {other:?}"),
        };
        assert!(form.get(b"Fields").unwrap().as_array().unwrap().is_empty());
    }

    #[test]
    fn popups_and_replies_follow_their_note() {
        let (mut doc, page_id) = blank();
        let note = doc.new_object_id();
        let mut popup = annotation("Popup", [400, 700, 580, 800]);
        popup.set("Parent", note);
        let popup = doc.add_object(popup);
        let mut body = annotation("FreeText", [100, 100, 200, 120]);
        body.set("Contents", pdfdoc::text_string("Петров"));
        body.set("Popup", popup);
        doc.objects.insert(note, Object::Dictionary(body));
        let mut reply = annotation("Text", [10, 10, 30, 30]);
        reply.set("IRT", note);
        let reply = doc.add_object(reply);
        // Чужое окно над плашкой: хозяин далеко, окно ничего не открывает.
        let other = doc.new_object_id();
        let mut stray = annotation("Popup", [90, 90, 210, 130]);
        stray.set("Parent", other);
        let stray = doc.add_object(stray);
        let mut owner = annotation("Text", [500, 500, 520, 520]);
        owner.set("Popup", stray);
        doc.objects.insert(other, Object::Dictionary(owner));

        // `/Annots` отдельным объектом: править надо его, а не заводить новый.
        let array = doc.add_object(Object::Array(
            [note, popup, reply, other, stray].iter().map(|id| Object::Reference(*id)).collect(),
        ));
        doc.get_dictionary_mut(page_id).unwrap().set("Annots", array);
        // На заметку ссылается ещё и дерево структуры.
        let marked = doc.add_object(dictionary! { "Type" => "OBJR", "Obj" => note });
        doc.catalog_mut()
            .unwrap()
            .set("StructTreeRoot", dictionary! { "K" => marked });

        let stats = remove_annotations_in_zones(&mut doc, &zone(90.0, 90.0, 210.0, 130.0));
        // Окно не считается: заметка и ответ.
        assert_eq!(stats.removed, 2);
        assert_eq!(annots(&doc, page_id), vec![other, stray]);
        assert_eq!(
            doc.get_dictionary(page_id).unwrap().get(b"Annots").unwrap(),
            &Object::Reference(array)
        );

        // Ссылка из дерева структуры держит объект живым — но уже пустым.
        crate::pdfdoc::prune_unreferenced(&mut doc);
        assert_eq!(doc.get_object(note).unwrap(), &Object::Null);
        assert!(doc.get_object(popup).is_err() || doc.get_object(popup).unwrap() == &Object::Null);
    }

    #[test]
    fn links_go_only_when_they_touch_the_zone() {
        let (mut doc, page_id) = blank();
        let near = doc.add_object(annotation("Link", [100, 100, 200, 120]));
        let far = doc.add_object(annotation("Link", [300, 300, 400, 320]));
        doc.get_dictionary_mut(page_id)
            .unwrap()
            .set("Annots", vec![near.into(), far.into()]);

        // Зона на другой странице ничего не трогает.
        let elsewhere = HashMap::from([(2, vec![Rect::new(0.0, 0.0, 595.0, 842.0)])]);
        assert!(remove_annotations_in_zones(&mut doc, &elsewhere).is_empty());

        let stats = remove_annotations_in_zones(&mut doc, &zone(150.0, 110.0, 160.0, 115.0));
        assert_eq!(stats.removed, 1);
        assert_eq!(annots(&doc, page_id), vec![far]);
    }

    // Номера ниже сгенерированы отдельной реализацией алгоритмов на Python
    // (случайная основа, затем контрольные цифры), а не взяты из документов.
    // «Испорченный» — тот же номер с последней цифрой на единицу больше.

    #[test]
    fn inn_checksums_accept_generated_numbers_and_reject_a_changed_digit() {
        for good in ["3890930789", "1073939098", "4765337196", "713708522213", "337234664543", "951576117809"] {
            assert!(inn_is_valid(good), "{good} — верный ИНН");
        }
        for bad in ["3890930780", "1073939099", "4765337197", "713708522214", "337234664544", "951576117800"] {
            assert!(!inn_is_valid(bad), "{bad} — контрольная цифра неверна");
        }
        // Одиннадцатая цифра двенадцатизначного ИНН проверяется отдельно от
        // двенадцатой: обе верны только вместе.
        assert!(!inn_is_valid("713708522203"));
        // Девять и одиннадцать цифр — не ИНН вовсе.
        assert!(!inn_is_valid("389093078"));
        assert!(!inn_is_valid("38909307890"));
    }

    #[test]
    fn snils_checksum_covers_every_branch_of_the_rule() {
        // Сумма меньше 100 — она и есть контрольное число; 100 и 101 дают
        // «00»; больше 101 — остаток от деления на 101.
        for good in ["010-201-930 57", "400-145-147 00", "602-111-422 00", "155-595-708 06", "42004285215", "40146659659"] {
            assert!(snils_is_valid(good), "{good} — верный СНИЛС");
        }
        for bad in ["010-201-930 58", "400-145-147 01", "602-111-422 01", "155-595-708 07", "42004285216", "84935920556"] {
            assert!(!snils_is_valid(bad), "{bad} — контрольное число неверно");
        }
        // Номера до 001-001-998 выдавались без контрольного числа.
        assert!(snils_is_valid("001-001-998 99"));
        assert!(!snils_is_valid("001-001-999 99"));
    }

    #[test]
    fn luhn_accepts_a_card_and_rejects_a_changed_digit() {
        // 4111 1111 1111 1111 — опубликованный тестовый номер платёжных систем.
        for good in ["4111 1111 1111 1111", "2200267149001819", "2200-3963-5464-7949", "2200286331351881"] {
            assert!(luhn_is_valid(good), "{good} — сумма Луна сходится");
        }
        for bad in ["4111 1111 1111 1112", "2200267149001810", "2200-3963-5464-7940", "2200286331351882"] {
            assert!(!luhn_is_valid(bad), "{bad} — сумма Луна не сходится");
        }
        // Перестановка соседних цифр — та ошибка, ради которой Луна и
        // придуман: 2200267149001819 → 2200267149001891.
        assert!(!luhn_is_valid("2200267149001891"));
    }

    #[test]
    fn presets_leave_numbers_with_a_wrong_checksum_alone() {
        let options = RedactOptions {
            presets: vec![PiiPreset::Inn, PiiPreset::Snils, PiiPreset::BankCard],
            ..RedactOptions::default()
        };
        let rules = compile_rules(&options).unwrap();
        let text = "ИНН 3890930789, счёт 3890930780, телефон 89123456780, \
                    СНИЛС 155-595-708 06, ещё один 155-595-708 07, \
                    карта 2200 2671 4900 1819, заказ 2200 2671 4900 1810, \
                    ИНН физлица 713708522213 и номер 713708522214";
        let found: Vec<(String, &str)> = rules
            .iter()
            .flat_map(|rule| rule.find_iter(text).map(move |m| (rule.label.clone(), m.as_str())))
            .collect();
        assert_eq!(
            found,
            vec![
                ("ИНН".to_string(), "3890930789"),
                ("ИНН".to_string(), "713708522213"),
                ("СНИЛС".to_string(), "155-595-708 06"),
                ("Банковская карта".to_string(), "2200 2671 4900 1819"),
            ]
        );
    }

    /// Страница из строк: символы стоят в ряд, между строками — перевод,
    /// который PDFium вставляет сам.
    fn page_text(lines: &[&str]) -> PageText {
        let mut glyphs: Vec<(char, Rect, usize)> = Vec::new();
        let mut index = 0;
        for (row, line) in lines.iter().enumerate() {
            let y = 700.0 - row as f32 * 20.0;
            for (column, ch) in line.chars().enumerate() {
                let x = 50.0 + column as f32 * 6.0;
                glyphs.push((ch, Rect::new(x, y, x + 6.0, y + 10.0), index));
                index += 1;
            }
            glyphs.push(('\r', Rect::new(0.0, y, 0.0, y), index));
            index += 1;
            glyphs.push(('\n', Rect::new(0.0, y, 0.0, y), index));
            index += 1;
        }
        PageText::from_glyphs(glyphs)
    }

    fn names_in(lines: &[&str]) -> Vec<String> {
        let options = RedactOptions {
            presets: vec![PiiPreset::FullNameRu],
            ..RedactOptions::default()
        };
        let rules = compile_rules(&options).unwrap();
        let text = page_text(lines);
        rules
            .iter()
            .flat_map(|rule| find_in_page(&text, rule, 1.0))
            .map(|found| found.preview)
            .collect()
    }

    #[test]
    fn a_name_never_pairs_two_lines() {
        // Раньше шаблон склеивал «Кузнецов» с инициалами Ермаков: фамилия
        // закрывалась, а настоящие «Р.Г.» и «Зайцева» оставались на листе.
        assert_eq!(
            names_in(&["Р.Г. Кузнецов", "М.Е. Ермаков", "М.Н. Данилова", "О.В. Зайцева"]),
            vec!["Р.Г. Кузнецов", "М.Е. Ермаков", "М.Н. Данилова", "О.В. Зайцева"]
        );
    }

    #[test]
    fn names_survive_ocr_noise() {
        // Распознавание теряет пробелы и путает кириллицу с латиницей.
        assert_eq!(
            names_in(&["Р.Г.Кузнецов", "M.E.Ермаков", "O.В.Зайцева", "Кузнецовым Р .Г ."]),
            vec!["Р.Г.Кузнецов", "M.E.Ермаков", "O.В.Зайцева", "Кузнецовым Р .Г ."]
        );
    }

    #[test]
    fn a_generated_space_does_not_break_a_line() {
        // Пробел, вставленный PDFium, отдаётся рамкой нулевой высоты: строка
        // на нём рваться не должна, иначе имя в середине строки не найти.
        let mut glyphs: Vec<(char, Rect, usize)> = Vec::new();
        let mut x = 50.0;
        for (index, ch) in "Кузнецов Р.Г.".chars().enumerate() {
            let rect = if ch == ' ' {
                Rect::new(x, 700.0, x, 700.0)
            } else {
                Rect::new(x, 700.0, x + 6.0, 710.0)
            };
            glyphs.push((ch, rect, index));
            x += 6.0;
        }
        let text = PageText::from_glyphs(glyphs);
        assert_eq!(text.lines.len(), 1, "вставленный пробел строку не рвёт");

        let options = RedactOptions {
            presets: vec![PiiPreset::FullNameRu],
            ..RedactOptions::default()
        };
        let rules = compile_rules(&options).unwrap();
        let found: Vec<String> = rules
            .iter()
            .flat_map(|rule| find_in_page(&text, rule, 1.0))
            .map(|found| found.preview)
            .collect();
        assert_eq!(found, vec!["Кузнецов Р.Г."]);
    }

    #[test]
    fn a_lone_surname_is_left_to_the_user() {
        // Одиночную фамилию шаблон не трогает: «любое слово с заглавной»
        // дало бы сотни ложных срабатываний. Её вписывают в «Точный текст».
        assert!(names_in(&["Соколов"]).is_empty());
    }

    #[test]
    fn a_number_may_still_cross_a_line_break() {
        // Номер переносится, а не обрывается: шаблон ФИО через строку не
        // переходит, а номер — может, и зон у него две.
        let mut glyphs: Vec<(char, Rect, usize)> = Vec::new();
        let mut x = 50.0;
        let mut index = 0;
        for (line, y) in [("155-595", 700.0f32), ("708 06", 690.0)] {
            for ch in line.chars() {
                glyphs.push((ch, Rect::new(x, y, x + 6.0, y + 10.0), index));
                index += 1;
                x += 6.0;
            }
            glyphs.push(('\n', Rect::new(x, y, x, y), index));
            index += 1;
        }
        let text = PageText::from_glyphs(glyphs);

        let options = RedactOptions {
            presets: vec![PiiPreset::Snils],
            ..RedactOptions::default()
        };
        let rules = compile_rules(&options).unwrap();
        let found: Vec<RuleMatch> = rules
            .iter()
            .flat_map(|rule| find_in_page(&text, rule, 1.0))
            .collect();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].preview.replace('\n', " "), "155-595 708 06");
        assert!(
            found[0].rects.len() >= 2,
            "разорванный номер даёт зоны на обеих строках"
        );
    }

    #[test]
    fn folding_keeps_one_char_per_char() {
        for text in ["O.В.Зайцева", "M.E.Ермаков", "Иванов", "Smith"] {
            assert_eq!(fold_lookalikes(text).chars().count(), text.chars().count());
        }
    }

    /// Проба на настоящем скане: путь к файлу — в `MARINPDF_PROBE`.
    ///
    /// Запуск: `cargo test --lib privacy -- --ignored probe --nocapture`.
    /// Обычным прогоном не выполняется: файла под рукой может не быть.
    #[test]
    #[ignore = "проба на реальном файле: путь в MARINPDF_PROBE"]
    fn probe_on_a_real_scan() {
        let Ok(path) = std::env::var("MARINPDF_PROBE") else {
            eprintln!("MARINPDF_PROBE не задан — проба пропущена");
            return;
        };
        let source = SourceRef {
            path,
            pages: None,
            password: None,
        };
        let options = RedactOptions {
            presets: vec![PiiPreset::FullNameRu],
            ..RedactOptions::default()
        };
        let output = std::env::temp_dir().join("marinpdf-redact-probe.pdf");
        let report = redact(&source, &options, &output).expect("анонимизация");
        println!("совпадений: {}", report.hits.len());
        for hit in &report.hits {
            println!("  стр. {} — {:?}", hit.page, hit.preview);
        }
        let leftovers: Vec<String> = report
            .carryover
            .iter()
            .map(|hit| format!("{} (стр. {})", hit.word, hit.page))
            .collect();
        println!("осталось слов: {leftovers:?}");
        println!("файл: {}", output.display());
    }

    /// Имена, найденные первым проходом, и одиночные вхождения той же
    /// фамилии.
    fn names_and_context(text: &PageText, surnames: &[String]) -> (Vec<String>, Vec<String>) {
        let options = RedactOptions {
            presets: vec![PiiPreset::FullNameRu],
            ..RedactOptions::default()
        };
        let rules = compile_rules(&options).unwrap();
        let first: Vec<String> = rules
            .iter()
            .flat_map(|rule| find_in_page(text, rule, 1.0))
            .map(|found| found.preview)
            .collect();
        let covered: Vec<Rect> = rules
            .iter()
            .flat_map(|rule| find_in_page(text, rule, 1.0))
            .flat_map(|found| found.rects)
            .collect();
        let second: Vec<String> = context_surname_hits(text, surnames, &covered, 1.0)
            .into_iter()
            .map(|found| found.preview)
            .collect();
        (first, second)
    }

    #[test]
    fn a_surname_confirmed_by_initials_covers_its_lone_occurrences() {
        // В подписи «Э. Соколов», в шапке одиночное «Соколов» и в
        // родительном падеже «Соколова»: все вхождения закрываются, а
        // посторонние слова с заглавной буквы — нет.
        let text = page_text(&["Э. Соколов", "Соколов", "Соколова", "Порядок"]);
        let surnames = vec!["Соколов".to_string()];
        let (first, second) = names_and_context(&text, &surnames);

        assert_eq!(first, vec!["Э. Соколов"]);
        assert_eq!(second, vec!["Соколов", "Соколова"]);
        assert!(
            !second.iter().any(|word| word == "Порядок"),
            "постороннее слово с заглавной буквы фамилией не считается"
        );
    }

    #[test]
    fn a_common_word_at_the_start_of_a_sentence_is_not_a_surname() {
        // Даже если такое слово совпало с подтверждённой фамилией, в начале
        // предложения оно остаётся на месте: «Порядок» — обычное слово.
        let text = page_text(&["Порядок", "Итог Порядок"]);
        let surnames = vec!["Порядок".to_string()];
        let (_, second) = names_and_context(&text, &surnames);
        assert_eq!(second, vec!["Порядок"]);
        assert_eq!(
            second.len(),
            1,
            "в начале предложения обычное слово фамилией не считается"
        );
    }

    #[test]
    fn carryover_tokens_take_names_from_hits_only() {
        let rect = BoxRect::from_rect(Rect::new(0.0, 0.0, 1.0, 1.0));
        let hits = vec![
            RedactionHit { page: 1, preview: "Зайцева О.В.".into(), source: "ФИО".into(), rect, display: None },
            RedactionHit { page: 1, preview: "Выделенная область".into(), source: "Вручную".into(), rect, display: None },
            RedactionHit { page: 1, preview: "3890930789".into(), source: "ИНН".into(), rect, display: None },
        ];
        assert_eq!(carryover_tokens(&hits), vec!["Зайцева".to_string()]);
        assert_eq!(name_words("O.В.Зайцева"), vec!["Зайцева".to_string()]);
    }
}
