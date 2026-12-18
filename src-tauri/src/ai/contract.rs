//! Контракт модели: как подать ей вход и как разобрать выход.
//!
//! ## Зачем понадобилась третья ось
//!
//! Пока на каждую способность приходилось по одной модели, связка «способность
//! → движок → формат файла» могла быть зашита в код: поиск границ означал
//! DocCornerNet, перевод — Opus-MT в раскладке Xenova. С альтернативами это
//! перестаёт работать. Две модели поиска границ могут отвечать на **разные
//! вопросы**: одна — «где четыре угла», другая — «где проходят края», и код,
//! который их запускает, у них разный.
//!
//! Поэтому у записи каталога появился контракт. Он называет не архитектуру
//! (нам безразлично, MobileNet внутри или что-то ещё), а **код**, который умеет
//! подать модели вход и разобрать её выход. Контракта, которого нет в этом
//! перечислении, не бывает, — а значит, не бывает и записи в каталоге о модели,
//! которую нечем запустить. На этом правиле каталог держался и раньше; теперь
//! его держит разбор, а не договорённость.
//!
//! ## Параметры контракта — подсказка, а не истина
//!
//! Сторона входа, раскладка осей, нормировка берутся из каталога, но движок
//! обязан сверить их с самим файлом до первого прогона. У DocCornerNet карточка
//! модели называла вход `image`, а в файле он `input`; у распознавателя
//! PP-OCRv5 для восточнославянских языков описание в репозитории обещает
//! высоту входа 32, тогда как линейка PP-OCRv5 обучается на 48. Кому верить,
//! решает файл: объявленная в графе величина главнее и каталога, и описания.
//! Каталог заполняет только то, чего файл не скажет.

use serde::{Deserialize, Serialize};

use crate::ai::catalog::Capability;

/// Раскладка осей картинки на входе.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Layout {
    /// `[1, H, W, 3]` — экспорт из TensorFlow (`tf2onnx`).
    Nhwc,
    /// `[1, 3, H, W]` — обычная раскладка ONNX, экспорт из PyTorch и Paddle.
    Nchw,
}

/// Нормировка ImageNet — с ней обучено большинство зрительных моделей.
pub const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
pub const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

fn imagenet_mean() -> [f32; 3] {
    IMAGENET_MEAN
}
fn imagenet_std() -> [f32; 3] {
    IMAGENET_STD
}
fn yes() -> bool {
    true
}

/// Роль файла в составе модели.
///
/// Движок ищет файлы по роли, а не по имени: у одного источника распознаватель
/// лежит как `languages/eslav/rec.onnx`, у другого — как `rec/eslav/model.onnx`,
/// и зашитое имя привязало бы движок к раскладке одного репозитория.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    /// Единственный граф модели.
    Model,
    /// Словарь символов распознавателя.
    Dict,
    Tokenizer,
    Config,
    Encoder,
    Decoder,
}

impl Role {
    /// Файл весов — большой, и ради его целостности сумма обязательна.
    pub fn is_weights(self) -> bool {
        matches!(self, Role::Model | Role::Encoder | Role::Decoder)
    }
}

// ---------------------------------------------------------------------------
// Контракты
// ---------------------------------------------------------------------------

/// Как модель читается и запускается.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "profile", rename_all = "kebab-case")]
pub enum Contract {
    /// Регрессия четырёх углов: `coords[1,8]` в долях кадра плюс уверенность.
    CornerRegression(CornerContract),
    /// Маска документа: лист белым, остальное чёрным. Контур маски даёт рамку.
    DocumentMask(MaskContract),
    /// Детектор строк PP-OCR (DB, Differentiable Binarization).
    PpocrDet(DetContract),
    /// Распознаватель строк PP-OCR (CRNN с головой CTC).
    PpocrRec(RecContract),
    /// Marian в раскладке Xenova: одна пара языков на модель.
    Marian,
    /// M2M100 в раскладке Xenova: один граф на много языков, язык задаётся
    /// токеном, а декодер объединённый — с кэшем ключей и значений.
    M2m100,
    /// NLLB-200: та же архитектура seq2seq, но язык — это код BCP-47 с
    /// названием письма (`rus_Cyrl`), а не `__ru__`. Коды живут в самой
    /// модели, и наш двухбуквенный код переводится в них по таблице записи
    /// каталога.
    Nllb(NllbContract),
    /// Firefox Translations (Bergamot): модель int8 в своём формате — веса
    /// `.bin` и словарь `.spm`, — и родной движок на Rust.
    #[serde(rename = "firefox-translations")]
    Firefox,
    /// Разметка страницы: области абзацев, заголовков, подписей и
    /// колонтитулов. Параметров у контракта нет: сторону входа модель
    /// объявляет сама, а пороги и нормировка живут в коде, который её
    /// запускает, — [`crate::ops::layout_ai`].
    DocLayout,
    /// Сетка выпрямления: для каждой точки плоской страницы — координаты
    /// исходника.
    ///
    /// Модель отдаёт не картинку, а **сетку координат**: где в исходнике брать
    /// пиксель для каждой точки выпрямленной страницы. По сетке страница
    /// переносится, и изогнутый лист становится плоским.
    Dewarp(DewarpContract),
    /// Ориентация листа: классификатор угла поворота на 0, 90, 180 или 270.
    PageOrientation(OrientationContract),
    /// Ориентация строки текста: перевёрнута строка или нет (0 или 180).
    TextlineOrientation(OrientationContract),
}

impl Contract {
    /// К какой способности относится модель с таким контрактом.
    pub fn capability(&self) -> Capability {
        match self {
            Contract::CornerRegression(_) | Contract::DocumentMask(_) => Capability::PageDetection,
            Contract::PpocrDet(_) | Contract::PpocrRec(_) => Capability::Ocr,
            Contract::Marian | Contract::M2m100 | Contract::Nllb(_) => Capability::Translate,
            Contract::Firefox => Capability::Translate,
            Contract::DocLayout => Capability::Layout,
            Contract::Dewarp(_) => Capability::Dewarp,
            Contract::PageOrientation(_) | Contract::TextlineOrientation(_) => {
                Capability::Orientation
            }
        }
    }

    /// Файлы, без которых движок не поднимет модель.
    pub fn roles(&self) -> &'static [Role] {
        match self {
            Contract::CornerRegression(_)
            | Contract::DocumentMask(_)
            | Contract::PpocrDet(_)
            | Contract::DocLayout
            | Contract::Dewarp(_)
            | Contract::PageOrientation(_)
            | Contract::TextlineOrientation(_) => &[Role::Model],
            Contract::PpocrRec(_) => &[Role::Model, Role::Dict],
            Contract::Marian | Contract::M2m100 | Contract::Nllb(_) => {
                &[Role::Config, Role::Tokenizer, Role::Encoder, Role::Decoder]
            }
            // Веса, словарь и лексикон: без словаря движок не разберёт текст,
            // без весов — не переведёт.
            Contract::Firefox => &[Role::Model, Role::Tokenizer, Role::Dict],
        }
    }

    /// Имя контракта для сообщений.
    pub fn name(&self) -> &'static str {
        match self {
            Contract::CornerRegression(_) => "corner-regression",
            Contract::DocumentMask(_) => "document-mask",
            Contract::PpocrDet(_) => "ppocr-det",
            Contract::PpocrRec(_) => "ppocr-rec",
            Contract::Marian => "marian",
            Contract::M2m100 => "m2m100",
            Contract::Nllb(_) => "nllb",
            Contract::Firefox => "firefox-translations",
            Contract::DocLayout => "doc-layout",
            Contract::Dewarp(_) => "dewarp",
            Contract::PageOrientation(_) => "page-orientation",
            Contract::TextlineOrientation(_) => "textline-orientation",
        }
    }

    /// Модель многоязычная — одна на много пар.
    pub fn is_multilingual(&self) -> bool {
        matches!(self, Contract::M2m100 | Contract::Nllb(_))
    }
}

/// NLLB: язык — это код модели.
///
/// У M2M100 код языка зашит в имя токена (`__ru__`), и двухбуквенного кода
/// достаточно. У NLLB токен называется по-разному для одного языка:
/// `rus_Cyrl` и `rus_Latn` — это русский в разных письменностях, а выбор
/// письма не выводится из двухбуквенного кода. Поэтому таблица соответствия
/// живёт в записи каталога: модель одна, а коды у неё свои.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NllbContract {
    /// Наш код языка → код модели: `ru` → `rus_Cyrl`.
    #[serde(default)]
    pub codes: std::collections::BTreeMap<String, String>,
}

// Вручную: производный `Default` не смотрел бы в `#[serde(default = "…")]`,
// а правило проекта требует писать его теми же функциями (см. CLAUDE.md).
impl Default for NllbContract {
    fn default() -> Self {
        NllbContract {
            codes: std::collections::BTreeMap::new(),
        }
    }
}

/// Регрессия углов.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CornerContract {
    #[serde(default = "corner_side")]
    pub side: u32,
    #[serde(default = "nhwc")]
    pub layout: Layout,
    #[serde(default = "imagenet_mean")]
    pub mean: [f32; 3],
    #[serde(default = "imagenet_std")]
    pub std: [f32; 3],
    /// Имя выхода с восемью координатами.
    #[serde(default = "coords")]
    pub coords: String,
    /// Имя выхода с уверенностью. Пусто — модель уверенности не сообщает.
    #[serde(default)]
    pub score: Option<String>,
    /// Уверенность — логит, и ей нужна сигмоида.
    #[serde(default = "yes")]
    pub score_is_logit: bool,
}

fn corner_side() -> u32 {
    224
}
fn nhwc() -> Layout {
    Layout::Nhwc
}
fn nchw() -> Layout {
    Layout::Nchw
}
fn coords() -> String {
    "coords".into()
}

// `#[derive(Default)]` здесь нельзя: он заполнит поля нулями и `false`, не
// заглянув в `#[serde(default = "…")]`. Правило проекта — см. CLAUDE.md.
impl Default for CornerContract {
    fn default() -> Self {
        CornerContract {
            side: corner_side(),
            layout: nhwc(),
            mean: imagenet_mean(),
            std: imagenet_std(),
            coords: coords(),
            score: None,
            score_is_logit: true,
        }
    }
}

/// Маска документа.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaskContract {
    /// Сторона квадратного входа. У U-2-Net — 320.
    #[serde(default = "mask_side")]
    pub side: u32,
    #[serde(default = "nchw")]
    pub layout: Layout,
    #[serde(default = "imagenet_mean")]
    pub mean: [f32; 3],
    #[serde(default = "imagenet_std")]
    pub std: [f32; 3],
    /// Какой выход брать. Пусто — первый: у U-2-Net первым идёт слитый `d0`,
    /// а шесть боковых выходов за ним — промежуточные и грубее.
    #[serde(default)]
    pub output: Option<String>,
    /// Порог маски после растяжения на полный диапазон.
    #[serde(default = "mask_threshold")]
    pub threshold: f32,
}

fn mask_side() -> u32 {
    320
}
fn mask_threshold() -> f32 {
    0.5
}

impl Default for MaskContract {
    fn default() -> Self {
        MaskContract {
            side: mask_side(),
            layout: nchw(),
            mean: imagenet_mean(),
            std: imagenet_std(),
            output: None,
            threshold: mask_threshold(),
        }
    }
}

/// Детектор строк PP-OCR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetContract {
    /// Наибольшая сторона входа.
    ///
    /// Не 960, как в примерах PaddleOCR, — те рассчитаны на снимки, где текст
    /// крупный относительно кадра. Страница A4 при 300 dpi — это 2480×3508, и
    /// на 960 строка десятого кегля (41,7 точки) сжимается до 11,4. Ядро строки,
    /// которое предсказывает DB, при коэффициенте сжатия 0,4 занимает около
    /// 0,16 её высоты — 1,8 точки, меньше порога отсева в три. Основной текст
    /// страницы пропал бы целиком. На 1600 та же строка — 19 точек, ядро около
    /// трёх. Это расчёт, а не замер: на настоящих страницах ядро обычно толще
    /// теоретического, но запас здесь дешевле потерянных строк.
    #[serde(default = "det_limit_side")]
    pub limit_side: u32,
    /// Порог бинаризации карты вероятностей.
    #[serde(default = "det_threshold")]
    pub threshold: f32,
    /// Порог средней вероятности внутри бокса.
    #[serde(default = "det_box_threshold")]
    pub box_threshold: f32,
    /// Во сколько раз расширять найденное ядро строки.
    #[serde(default = "det_unclip_ratio")]
    pub unclip_ratio: f32,
}

fn det_limit_side() -> u32 {
    1600
}
fn det_threshold() -> f32 {
    0.3
}
fn det_box_threshold() -> f32 {
    0.6
}
fn det_unclip_ratio() -> f32 {
    1.5
}

impl Default for DetContract {
    fn default() -> Self {
        DetContract {
            limit_side: det_limit_side(),
            threshold: det_threshold(),
            box_threshold: det_box_threshold(),
            unclip_ratio: det_unclip_ratio(),
        }
    }
}

/// Распознаватель строк PP-OCR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecContract {
    /// Высота строки на входе. Берётся из файла, если модель её объявила;
    /// отсюда — только когда высота в графе свободная.
    #[serde(default = "rec_height")]
    pub height: u32,
    /// Предел ширины строки на входе.
    #[serde(default = "rec_max_width")]
    pub max_width: u32,
}

fn rec_height() -> u32 {
    48
}
fn rec_max_width() -> u32 {
    1600
}

impl Default for RecContract {
    fn default() -> Self {
        RecContract {
            height: rec_height(),
            max_width: rec_max_width(),
        }
    }
}

/// Порядок каналов на входе модели.
///
/// Разные модели ждут разное: обычно картинку в RGB, но модели из Paddle
/// выгружают в BGR, и перестановка каналов даёт не «чуть хуже», а совсем
/// другой результат.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelOrder {
    /// R, G, B — как в обычных картинках.
    Rgb,
    /// B, G, R — так выгружают модели из Paddle.
    Bgr,
}

/// Диапазон значений на входе модели.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ValueRange {
    /// От нуля до единицы.
    ZeroOne,
    /// От минус единицы до единицы.
    MinusOneOne,
}

/// Сетка выпрямления.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DewarpContract {
    /// Высота входа: столько пикселей модель ждёт по вертикали.
    #[serde(default = "dewarp_height")]
    pub height: u32,
    /// Ширина входа.
    #[serde(default = "dewarp_width")]
    pub width: u32,
    /// Порядок каналов на входе.
    #[serde(default = "bgr")]
    pub order: ChannelOrder,
    /// Диапазон значений на входе.
    #[serde(default = "zero_one")]
    pub value_range: ValueRange,
}

fn dewarp_height() -> u32 {
    712
}
fn dewarp_width() -> u32 {
    488
}
fn bgr() -> ChannelOrder {
    ChannelOrder::Bgr
}
fn zero_one() -> ValueRange {
    ValueRange::ZeroOne
}

// Вручную: производный `Default` не смотрел бы в `#[serde(default = "…")]`,
// а правило проекта требует писать его теми же функциями (см. CLAUDE.md).
impl Default for DewarpContract {
    fn default() -> Self {
        DewarpContract {
            height: dewarp_height(),
            width: dewarp_width(),
            order: bgr(),
            value_range: zero_one(),
        }
    }
}

/// Классификатор ориентации: на сколько четвертей оборота повёрнут лист.
///
/// ## Что значит угол
///
/// Модель отвечает не «на сколько повернуть», а «на сколько уже повёрнут»:
/// официальный пример PaddleOCR — страница, перевёрнутая на 180 градусов, —
/// получает метку «180». Поэтому, чтобы поставить лист ровно, поворот
/// применяется противоположный: `четверти = (4 − угол) mod 4`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OrientationContract {
    /// Высота входа: у классификатора листа 224, у классификатора строки 80.
    #[serde(default = "orientation_height")]
    pub height: u32,
    /// Ширина входа: 224 у листа, 160 у строки.
    #[serde(default = "orientation_width")]
    pub width: u32,
    /// Как картинка вписывается во вход.
    #[serde(default = "orientation_fit")]
    pub fit: OrientationFit,
    /// Короткая сторона, до которой уменьшается картинка перед вырезом
    /// середины. Ноль — не уменьшать, а растянуть.
    #[serde(default)]
    pub short_side: u32,
    /// Углы по часовой стрелке — по одному на класс, в том же порядке, в каком
    /// модель их выдаёт.
    #[serde(default = "orientation_angles")]
    pub angles: Vec<u32>,
}

/// Как вписать картинку во вход модели.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrientationFit {
    /// Уменьшить по короткой стороне и вырезать середину. Так ждёт
    /// классификатор листа: короткая сторона 256, вырез 224×224.
    Crop,
    /// Растянуть на весь вход. Так ждёт классификатор строки: 80×160.
    Stretch,
}

fn orientation_height() -> u32 {
    224
}

fn orientation_width() -> u32 {
    224
}

fn orientation_fit() -> OrientationFit {
    OrientationFit::Crop
}

fn orientation_angles() -> Vec<u32> {
    vec![0, 90, 180, 270]
}

// Вручную: производный `Default` не смотрел бы в `#[serde(default = "…")]`,
// а правило проекта требует писать его теми же функциями (см. CLAUDE.md).
impl Default for OrientationContract {
    fn default() -> OrientationContract {
        OrientationContract {
            height: orientation_height(),
            width: orientation_width(),
            fit: orientation_fit(),
            short_side: 0,
            angles: orientation_angles(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contract_reads_with_defaults_filled_from_the_same_functions() {
        let contract: Contract = serde_json::from_str(r#"{ "profile": "ppocr-rec" }"#).unwrap();
        assert_eq!(contract, Contract::PpocrRec(RecContract::default()));

        let contract: Contract =
            serde_json::from_str(r#"{ "profile": "corner-regression", "scoreIsLogit": false }"#)
                .unwrap();
        let Contract::CornerRegression(corner) = contract else {
            panic!("не тот контракт");
        };
        assert_eq!(corner.side, 224);
        assert!(!corner.score_is_logit);
        assert_eq!(corner.layout, Layout::Nhwc);
    }

    #[test]
    fn a_typo_in_a_parameter_is_refused_not_ignored() {
        // «heigth» вместо «height» молча превратилось бы в значение по
        // умолчанию, и модель, обученная на 32, получала бы строки по 48.
        let error = serde_json::from_str::<Contract>(r#"{ "profile": "ppocr-rec", "heigth": 32 }"#)
            .unwrap_err()
            .to_string();
        assert!(error.contains("heigth"), "{error}");
    }

    #[test]
    fn an_unknown_profile_is_refused() {
        assert!(serde_json::from_str::<Contract>(r#"{ "profile": "yolo-pose" }"#).is_err());
    }

    #[test]
    fn unit_profiles_read_without_parameters() {
        let contract: Contract = serde_json::from_str(r#"{ "profile": "m2m100" }"#).unwrap();
        assert_eq!(contract, Contract::M2m100);
        assert!(contract.is_multilingual());
        assert_eq!(contract.capability(), Capability::Translate);
    }

    #[test]
    fn an_nllb_contract_keeps_the_language_codes() {
        // У NLLB язык — это код с названием письма: `ru` и `rus_Cyrl` — один
        // и тот же язык, а модель знает только второй.
        let contract: Contract = serde_json::from_str(
            r#"{ "profile": "nllb", "codes": { "ru": "rus_Cyrl", "en": "eng_Latn" } }"#,
        )
        .unwrap();
        let Contract::Nllb(ref nllb) = contract else {
            panic!("не тот контракт");
        };
        assert_eq!(nllb.codes.get("ru").map(String::as_str), Some("rus_Cyrl"));
        assert_eq!(nllb.codes.get("en").map(String::as_str), Some("eng_Latn"));
        assert!(contract.is_multilingual());
        assert_eq!(contract.capability(), Capability::Translate);
    }

    #[test]
    fn every_contract_names_the_files_it_needs() {
        for contract in [
            Contract::CornerRegression(CornerContract::default()),
            Contract::DocumentMask(MaskContract::default()),
            Contract::PpocrDet(DetContract::default()),
            Contract::PpocrRec(RecContract::default()),
            Contract::Marian,
            Contract::M2m100,
            Contract::Nllb(NllbContract::default()),
            Contract::Firefox,
            Contract::DocLayout,
        ] {
            assert!(!contract.roles().is_empty(), "{}", contract.name());
        }
    }
}
