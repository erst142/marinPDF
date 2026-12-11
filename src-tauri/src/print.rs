//! Печать: свой диалог настроек и своя отрисовка на устройство.
//!
//! ## Почему не системный диалог
//!
//! Раньше файл просто отдавался программе, назначенной для PDF: она открывала
//! свой диалог и печатала. Работало это ровно до первой машины, где для PDF
//! назначен браузер, — и пользователь получал вкладку вместо печати. Плюс
//! настройки, которые он выбирал, относились к чужой программе: наши диапазоны
//! страниц, выделение в эскизах и уже нанесённая разметка её не касались.
//!
//! Здесь печать своя: задание собирает и открывает само приложение
//! (`StartDoc` → `StartPage` → … → `EndDoc`), а страницы рисует PDFium — тот
//! же движок, что показывает их на экране. Поэтому напечатанное совпадает с
//! показанным, включая нанесённую разметку.
//!
//! ## Почему не «нарисовать в картинку и напечатать картинку»
//!
//! Так делать нельзя: страница, переведённая в растр, теряет чёткость шрифтов
//! и раздувает задание до десятков мегабайт. Правильный путь давно известен и
//! отработан в SumatraPDF — создать контекст устройства принтера и отдать его
//! прямо движку. У PDFium для этого есть `FPDF_RenderPage`, принимающая `HDC`:
//! движок сам переводит текст и векторы в команды устройства, и на бумаге
//! получается ровно то же качество, что у любой программы, печатающей PDF.
//!
//! Дескрипторы страниц высокоуровневая обёртка наружу не отдаёт, поэтому
//! документ для печати загружается через сырые биндинги — при взятом замке
//! движка, как и всё остальное в этом проекте.
//!
//! ## Копии считаем сами
//!
//! В `DEVMODE` есть поле `dmCopies`, но поддерживают его не все драйверы, а
//! проверить это заранее нельзя. Одновременно выставить его и повторить листы
//! самим — верный способ напечатать вдвое больше, чем просили. Поэтому копии
//! всегда наши: лист отправляется столько раз, сколько нужно.
//!
//! ## Переплёт считается по бумаге, а не по ориентации
//!
//! `DMDUP_VERTICAL` — переплёт по длинному краю, `DMDUP_HORIZONTAL` — по
//! короткому, **при любой ориентации листа**. Формулировка в `wingdi.h`
//! («длинный край вертикален») сбивает с толку: она описывает книжный лист и
//! наводит на мысль, что в альбомной ориентации коды меняются местами. Не
//! меняются. Проверено у драйвера сетевого принтера: он переводит `DEVMODE` в
//! PrintTicket как `TwoSidedLongEdge` для 2 и `TwoSidedShortEdge` для 3 и в
//! книжной, и в альбомной ориентации (`PTConvertDevModeToPrintTicket`).
//! Поворот под ориентацию — забота драйвера, и второй раз его делать нельзя.
//!
//! Что переплёт дошёл, видно не по нашему `DEVMODE`, а по заданию в очереди
//! печати (`GetJobW`, уровень 2): драйвер, который двусторонней печати не
//! умеет, сбрасывает её при согласовании без единой ошибки — так делает
//! «Microsoft Print to PDF».
//!
//! ## Свойства принтера и системный диалог
//!
//! Лотки, профили, скобы и прочее, что знает только драйвер, настраиваются в
//! его собственном окне (`DocumentPropertiesW` с `DM_IN_PROMPT`). Его
//! `DEVMODE` интерфейс носит целиком, не разбирая, и отдаёт обратно основой
//! задания: в хвосте блока лежат приватные данные драйвера, и пересобрать их
//! из полей нельзя.
//!
//! Системный диалог печати (`PrintDlgExW`) выбирает принтер и настройки, но
//! печатает всё равно наш путь. Раньше кнопка звала глагол `print` у файла —
//! и когда программой для PDF назначен сам marinPDF, Windows отдавала печать
//! ему же, а он этот глагол не обрабатывал.
//!
//! Оба окна живут в главном потоке: они модальны к главному окну, а
//! `PrintDlgExW` вдобавок требует COM в однопоточной квартире — такой поток у
//! приложения один. Модальный цикл внутри `run_on_main_thread` безопасен:
//! `tao` копит события, пришедшие, пока обработчик занят, и отдаёт их потом.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{SourceRef, Timer};
use crate::util;

// ---------------------------------------------------------------------------
// Прогрев принтера
// ---------------------------------------------------------------------------

/// Состояние прогрева принтера в этом процессе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Warm {
    /// Соединение с аппаратом поднимается прямо сейчас.
    Warming,
    /// Соединение поднято — принтер готов к печати.
    Ready,
}

/// Прогретые принтеры: имя — состояние.
///
/// Ключ — именно имя принтера: прогрев одного аппарата другому не помогает
/// (проверено замерами). И отдельный процесс не помогает: соединение живёт
/// в том процессе, который его поднял, — прогрев должен быть в этом же.
fn warm_state() -> &'static Mutex<HashMap<String, Warm>> {
    static WARM: OnceLock<Mutex<HashMap<String, Warm>>> = OnceLock::new();
    WARM.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Пометить принтер прогретым: соединение с аппаратом уже поднято.
fn mark_warm(printer: &str) {
    let mut state = warm_state().lock().unwrap_or_else(|e| e.into_inner());
    state.insert(printer.to_string(), Warm::Ready);
}

/// Прогрет ли принтер: поднято ли с ним соединение.
pub fn is_warm(printer: &str) -> bool {
    let state = warm_state().lock().unwrap_or_else(|e| e.into_inner());
    matches!(state.get(printer.trim()), Some(Warm::Ready))
}

/// Прогревается ли принтер прямо сейчас.
#[cfg(test)]
fn is_warming(printer: &str) -> bool {
    let state = warm_state().lock().unwrap_or_else(|e| e.into_inner());
    matches!(state.get(printer.trim()), Some(Warm::Warming))
}

/// Поднять соединение с принтером — один раз, здесь и сейчас.
#[cfg(windows)]
fn warm_once(printer: &str) -> bool {
    windows_impl::warm_up(printer)
}

#[cfg(not(windows))]
fn warm_once(_printer: &str) -> bool {
    false
}

/// Принтер, установленный в системе.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterInfo {
    pub name: String,
    pub is_default: bool,
}

/// Ориентация листа.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PrintOrientation {
    /// По странице: книжную печатаем книжной, альбомную разворачиваем.
    #[default]
    Auto,
    Portrait,
    Landscape,
}

/// Как страница ложится на лист.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PrintScale {
    /// Вписать целиком в область печати.
    #[default]
    Fit,
    /// Фактический размер: 1 пункт — 1/72 дюйма, что не влезло, обрежется.
    Actual,
}

/// Двусторонняя печать и переплёт.
///
/// Переплёт — по краю **бумаги**: длинный край у листа A4 длинный и в
/// альбомной ориентации (см. шапку модуля).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PrintDuplex {
    #[default]
    Simplex,
    /// Листают как книгу: переплёт по длинному краю, `DMDUP_VERTICAL`.
    LongEdge,
    /// Листают как блокнот: переплёт по короткому краю, `DMDUP_HORIZONTAL`.
    ShortEdge,
}

impl PrintDuplex {
    /// Значение поля `dmDuplex`.
    pub fn code(self) -> i16 {
        match self {
            PrintDuplex::Simplex => 1,
            PrintDuplex::LongEdge => 2,
            PrintDuplex::ShortEdge => 3,
        }
    }

    /// Обратно из `dmDuplex`. Незнакомое — односторонняя: так её прочтёт и
    /// драйвер.
    pub fn from_code(code: i16) -> Self {
        match code {
            2 => PrintDuplex::LongEdge,
            3 => PrintDuplex::ShortEdge,
            _ => PrintDuplex::Simplex,
        }
    }
}

/// Поля листа в миллиметрах.
///
/// Отсчитываются от края бумаги внутрь. Поля вычитаются из области печати
/// устройства: та меньше бумаги на ширину, до которой дотягивается принтер, и
/// наши поля лежат внутри неё.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PrintMargins {
    /// Поле сверху, мм.
    pub top: f32,
    /// Поле справа, мм.
    pub right: f32,
    /// Поле снизу, мм.
    pub bottom: f32,
    /// Поле слева, мм.
    pub left: f32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintOptions {
    /// Имя принтера. Пусто — принтер по умолчанию.
    #[serde(default)]
    pub printer: Option<String>,
    /// Диапазон страниц. Пусто — весь документ.
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default = "default_copies")]
    pub copies: u16,
    #[serde(default)]
    pub orientation: PrintOrientation,
    #[serde(default)]
    pub scale: PrintScale,
    #[serde(default)]
    pub grayscale: bool,
    /// Двусторонняя печать и переплёт. Передаётся драйверу; если он не
    /// умеет — скажем.
    #[serde(default)]
    pub duplex: PrintDuplex,
    /// Сколько страниц на листе: 1, 2 или 4.
    #[serde(default = "default_per_sheet")]
    pub pages_per_sheet: u8,
    /// Поля листа в миллиметрах. Пусто — печатать по всей области принтера.
    #[serde(default)]
    pub margins: Option<PrintMargins>,
    /// Масштаб в процентах от фактического размера: 100 — один к одному.
    ///
    /// Заданный процент сильнее `scale`: «вписать» и «фактический» — это
    /// два крайних случая, а процент — промежуток между ними.
    #[serde(default)]
    pub scale_percent: Option<u16>,
    /// Куда писать, если выбран принтер, печатающий в файл.
    #[serde(default)]
    pub output_file: Option<String>,
    /// Код формата листа (`dmPaperSize`). Пусто — как настроено у принтера.
    #[serde(default)]
    pub paper: Option<i32>,
    /// Лоток подачи (`dmDefaultSource`).
    #[serde(default)]
    pub bin: Option<i32>,
    /// Тип носителя (`dmMediaType`): обычная бумага, плёнка, фотобумага.
    #[serde(default)]
    pub media_type: Option<i32>,
    /// Разрешение печати, точек на дюйм.
    #[serde(default)]
    pub dpi: Option<i32>,
    /// Раскладывать копии по экземплярам, а не по страницам.
    ///
    /// Смысл имеет только вместе с копиями, и только когда драйвер это умеет:
    /// сами копии мы печатаем повторной отправкой листов, а разбор пачки —
    /// дело механики аппарата.
    #[serde(default)]
    pub collate: bool,
    /// `DEVMODE` из окна свойств принтера или системного диалога, в base64.
    ///
    /// Основа задания: настройки выше ложатся поверх него, а то, чего у нас
    /// нет (профили, скобы, приватный хвост драйвера), доходит как есть.
    /// Блок от другого принтера отбрасывается с примечанием.
    #[serde(default)]
    pub device_mode: Option<String>,
}

/// Значения по умолчанию задаются вручную: производный `Default` не читает
/// атрибуты `#[serde(default = "…")]` и выдал бы ноль копий при нулевом
/// разрешении — то есть пустое задание.
impl Default for PrintOptions {
    fn default() -> Self {
        PrintOptions {
            printer: None,
            pages: None,
            copies: default_copies(),
            orientation: PrintOrientation::default(),
            scale: PrintScale::default(),
            grayscale: false,
            duplex: PrintDuplex::default(),
            pages_per_sheet: default_per_sheet(),
            margins: None,
            scale_percent: None,
            output_file: None,
            paper: None,
            bin: None,
            media_type: None,
            dpi: None,
            collate: false,
            device_mode: None,
        }
    }
}

fn default_copies() -> u16 {
    1
}
fn default_per_sheet() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintReport {
    pub printer: String,
    /// Сколько страниц документа ушло в задание.
    pub pages: u32,
    /// Сколько листов бумаги при этом получится.
    pub sheets: u32,
    pub ms: u64,
    /// Разбивка по этапам: где именно ушло время.
    pub stages: PrintStages,
    /// Двусторонняя печать, как она записана в задании очереди печати, — то
    /// есть то, что драйвер принял, а не то, что просили.
    pub duplex: PrintDuplex,
    /// Что не удалось передать драйверу — говорим вслух, а не молчим.
    pub notes: Vec<String>,
}

/// Время печати по этапам, в миллисекундах.
///
/// Без разбивки видно только «всё вместе», а тратить время приходится
/// вслепую. Отдельно стоит время открытия принтера: на сетевом принтере
/// `CreateDC` поднимает соединение с аппаратом, и это занимает секунды —
/// намного больше, чем сама отрисовка страниц.
#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrintStages {
    /// Ожидание мьютекса PDFium и открытие документа.
    pub prepare_ms: u64,
    /// Открытие принтера и начало задания: `CreateDC` плюс `StartDoc`.
    pub open_ms: u64,
    /// Отрисовка страниц в контекст принтера.
    pub render_ms: u64,
    /// Передача задания в спулер: `EndDoc`.
    pub spool_ms: u64,
}

/// Настройки, которые принял драйвер: итог окна свойств принтера.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterSetup {
    pub printer: String,
    /// `DEVMODE` целиком, в base64. Интерфейс его не разбирает, а отдаёт
    /// обратно в `PrintOptions::device_mode`.
    pub device_mode: String,
    pub duplex: PrintDuplex,
    pub grayscale: bool,
    /// Лист и его ориентация — для предпросмотра.
    pub paper: PaperInfo,
}

/// Лист, выбранный у принтера сейчас.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaperInfo {
    /// Как лист называет драйвер: «A4», «Letter», «Конверт DL».
    pub name: String,
    pub width_mm: f32,
    pub height_mm: f32,
    /// Лист лежит поперёк.
    pub landscape: bool,
}

impl Default for PaperInfo {
    fn default() -> Self {
        PaperInfo {
            name: "A4".into(),
            width_mm: 210.0,
            height_mm: 297.0,
            landscape: false,
        }
    }
}

/// Размер стандартного листа по коду `dmPaperSize`.
///
/// Коды заданы в `wingdi.h` и не менялись со времён Windows 3.1. Полный список
/// у драйвера можно спросить через `DeviceCapabilities`, но ради предпросмотра
/// это лишний разговор с устройством: нужны пропорции, а не миллиметры.
/// Незнакомый код даёт A4 — на глаз ошибка невелика, а самой печати это не
/// касается вовсе: там размер листа знает драйвер.
pub(crate) fn paper_by_code(code: i16) -> Option<(&'static str, f32, f32)> {
    Some(match code {
        1 | 2 => ("Letter", 215.9, 279.4),
        5 => ("Legal", 215.9, 355.6),
        8 => ("A3", 297.0, 420.0),
        9 => ("A4", 210.0, 297.0),
        11 => ("A5", 148.0, 210.0),
        13 => ("B5", 182.0, 257.0),
        43 => ("A6", 105.0, 148.0),
        70 => ("A2", 420.0, 594.0),
        _ => return None,
    })
}

/// Один вариант из перечня драйвера: лист, лоток или тип носителя.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterOption {
    /// Код, который уйдёт в `DEVMODE`. Именно им драйвер и оперирует.
    pub code: i32,
    /// Как это называет сам драйвер — на языке системы.
    pub name: String,
    /// Размер листа в миллиметрах. Есть только у бумаги.
    pub size_mm: Option<(f32, f32)>,
}

/// Всё, что принтер умеет.
///
/// Спрашивается у драйвера, а не берётся из общих соображений. Набор лотков,
/// форматов и типов носителя у офисного аппарата и у домашнего струйника
/// различается полностью, а предлагать человеку то, чего у него нет, —
/// обещать несбыточное.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrinterCapabilities {
    pub printer: String,
    pub papers: Vec<PrinterOption>,
    pub bins: Vec<PrinterOption>,
    pub media_types: Vec<PrinterOption>,
    /// Разрешения печати: точек на дюйм по горизонтали и вертикали.
    pub resolutions: Vec<(i32, i32)>,
    /// Предел копий, который драйвер берёт на себя.
    pub max_copies: u32,
    pub has_duplex: bool,
    pub has_collate: bool,
    pub is_colour: bool,
    /// Что выбрано в настройках драйвера сейчас.
    pub current_paper: i32,
    pub current_bin: i32,
    /// Чего выяснить не удалось.
    pub notes: Vec<String>,
}

impl Default for PrinterCapabilities {
    fn default() -> Self {
        PrinterCapabilities {
            printer: String::new(),
            papers: Vec::new(),
            bins: Vec::new(),
            media_types: Vec::new(),
            resolutions: Vec::new(),
            max_copies: 1,
            has_duplex: false,
            has_collate: false,
            is_colour: false,
            current_paper: 0,
            current_bin: 0,
            notes: Vec::new(),
        }
    }
}

/// Спрашивает у драйвера полный перечень его возможностей.
pub fn capabilities_of(printer: &str) -> AppResult<PrinterCapabilities> {
    #[cfg(windows)]
    {
        windows_impl::capabilities_of(printer)
    }
    #[cfg(not(windows))]
    {
        Ok(PrinterCapabilities {
            printer: printer.to_string(),
            notes: vec!["Настройки принтера доступны только в Windows.".into()],
            ..Default::default()
        })
    }
}

/// Какой лист выбран у принтера сейчас.
pub fn paper_of(printer: &str) -> AppResult<PaperInfo> {
    #[cfg(windows)]
    {
        windows_impl::paper_of(printer)
    }
    #[cfg(not(windows))]
    {
        let _ = printer;
        Ok(PaperInfo::default())
    }
}

/// Список принтеров, установленных в системе.
pub fn list_printers() -> AppResult<Vec<PrinterInfo>> {
    #[cfg(windows)]
    {
        windows_impl::list_printers()
    }
    #[cfg(not(windows))]
    {
        Ok(Vec::new())
    }
}

/// Печатает документ на выбранном принтере.
pub fn print(source: &SourceRef, options: &PrintOptions) -> AppResult<PrintReport> {
    #[cfg(windows)]
    {
        windows_impl::print(source, options)
    }
    #[cfg(not(windows))]
    {
        let _ = (source, options);
        Err(AppError::ToolMissing(
            "печать поддерживается только в Windows".into(),
        ))
    }
}

/// Прогревает принтер: поднимает соединение с аппаратом заранее.
///
/// Открытие контекста принтера на сетевом принтере стоит десятки секунд:
/// `CreateDC` поднимает соединение с аппаратом — на сетевом принтере через WSD около
/// 48 с, на USB-принтере около 6,5. Дорого не само открытие, а подъём
/// соединения: повторный `CreateDC` в том же процессе занимает десятки
/// миллисекунд, и так остаётся даже через минуту простоя.
///
/// Значит, соединение можно поднять заранее, пока человек смотрит на
/// документ: к моменту печати принтер уже готов. Задание при этом не
/// создаётся — контекст открывается и сразу закрывается, в очереди печати
/// ничего не появляется.
///
/// Прогрев идёт в отдельном потоке и возвращает управление сразу: он
/// ничего не печатает, но занимает десятки секунд, и ждать их в интерфейсе
/// незачем.
///
/// Ошибки не важны и не сообщаются: прогрев — удобство, а не печать.
/// Настоящая печать всё равно скажет, если принтер недоступен.
pub fn warm_up(printer: &str) {
    let name = printer.trim();
    if name.is_empty() {
        return;
    }
    {
        let mut state = warm_state().lock().unwrap_or_else(|e| e.into_inner());
        // Уже прогрет или прогревается — второй раз не нужно.
        if state.contains_key(name) {
            return;
        }
        state.insert(name.to_string(), Warm::Warming);
    }
    let owned = name.to_string();
    // Поток не присоединён: ждать его не нужно, а печати он не мешает.
    std::thread::spawn(move || {
        let done = warm_once(&owned);
        let mut state = warm_state().lock().unwrap_or_else(|e| e.into_inner());
        if done {
            state.insert(owned.clone(), Warm::Ready);
        } else {
            // Не поднялось — состояние снимаем, чтобы следующая попытка
            // могла повторить.
            state.remove(&owned);
        }
    });
}

/// Что примет драйвер из этих настроек — без печати.
///
/// Тот же `DEVMODE`, что уйдёт в задание: основа, наши поля поверх, затем
/// согласование с драйвером.
pub fn prepare(printer: &str, options: &PrintOptions) -> AppResult<PrinterSetup> {
    #[cfg(windows)]
    {
        windows_impl::prepare(printer, options)
    }
    #[cfg(not(windows))]
    {
        let _ = (printer, options);
        Err(AppError::ToolMissing(
            "печать поддерживается только в Windows".into(),
        ))
    }
}

/// Окно свойств принтера — собственное окно драйвера.
///
/// Открывается с текущими настройками (`options`), владелец — `owner`.
/// `None` — человек нажал «Отмена». Звать из главного потока.
pub fn printer_properties(
    printer: &str,
    owner: isize,
    options: &PrintOptions,
) -> AppResult<Option<PrinterSetup>> {
    #[cfg(windows)]
    {
        windows_impl::printer_properties(printer, owner, options)
    }
    #[cfg(not(windows))]
    {
        let _ = (printer, owner, options);
        Err(AppError::ToolMissing(
            "печать поддерживается только в Windows".into(),
        ))
    }
}

/// Стандартный диалог печати Windows (`PrintDlgExW`).
///
/// Возвращает настройки для нашей же печати: принтер, страницы, копии и
/// `DEVMODE` диалога. `None` — печатать не стали. Звать из главного потока.
pub fn system_dialog(owner: isize, page_count: u32) -> AppResult<Option<PrintOptions>> {
    #[cfg(windows)]
    {
        windows_impl::system_dialog(owner, page_count)
    }
    #[cfg(not(windows))]
    {
        let _ = (owner, page_count);
        Err(AppError::ToolMissing(
            "печать поддерживается только в Windows".into(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Печать из проводника
// ---------------------------------------------------------------------------

/// Глаголы `print` и `printto`, когда marinPDF — программа для PDF.
///
/// Проводник запускает `marinpdf.exe --print "файл"` по «Печать» в меню и
/// `marinpdf.exe --print-to "файл" "принтер" "драйвер" "порт"`, когда файл
/// бросили на значок принтера. Регистрирует их установщик
/// (`windows/hooks.nsh`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellPrint {
    pub file: String,
    /// Пусто — принтер по умолчанию.
    pub printer: Option<String>,
}

/// Разбирает аргументы запуска (без имени программы).
///
/// Драйвер и порт у `printto` не нужны: принтер находится по имени.
pub fn shell_request<I: IntoIterator<Item = String>>(args: I) -> Option<ShellPrint> {
    let args: Vec<String> = args.into_iter().collect();
    let at = args
        .iter()
        .position(|arg| arg == "--print" || arg == "--print-to")?;
    let file = args.get(at + 1)?.clone();
    let printer = if args[at] == "--print-to" {
        Some(args.get(at + 2)?.clone()).filter(|name| !name.trim().is_empty())
    } else {
        None
    };
    Some(ShellPrint { file, printer })
}

/// Печатает без окна и возвращает код выхода процесса.
///
/// Путь тот же, что у кнопки «Печать»: настройки — умолчания принтера,
/// документ целиком. Окна приложения здесь нет вовсе, поэтому об ошибке
/// говорит окно сообщения (в отладочной сборке — консоль).
///
/// `MARINPDF_PRINT_OUTPUT` — куда писать, если принтер печатает в файл: без
/// неё «Microsoft Print to PDF» спросит имя файла своим окном, и проверить
/// этот путь сквозным тестом было бы нельзя.
pub fn print_from_shell(request: &ShellPrint) -> i32 {
    let options = PrintOptions {
        printer: request.printer.clone(),
        output_file: std::env::var("MARINPDF_PRINT_OUTPUT")
            .ok()
            .filter(|path| !path.trim().is_empty()),
        ..PrintOptions::default()
    };
    let source = SourceRef {
        path: request.file.clone(),
        pages: None,
        password: None,
    };
    let outcome = if std::path::Path::new(&request.file).is_file() {
        print(&source, &options)
    } else {
        Err(AppError::msg(format!("Файл не найден: {}", request.file)))
    };
    match outcome {
        Ok(report) => {
            for note in &report.notes {
                eprintln!("[marinPDF] {note}");
            }
            0
        }
        Err(error) => {
            let text = format!("Не удалось напечатать «{}»: {error}", request.file);
            eprintln!("[marinPDF] {text}");
            #[cfg(all(windows, not(debug_assertions)))]
            windows_impl::show_error(&text);
            1
        }
    }
}

/// Раскладка листа: сколько ячеек по горизонтали и вертикали.
///
/// Две страницы кладём вдоль длинной стороны листа, четыре — квадратом. Это
/// то, что делают все просмотрщики, и то, чего ждёт человек, выбравший «2 на
/// листе». Дальше — тот же набор, что и у Word: шесть, восемь и шестнадцать
/// страниц на листе.
pub(crate) fn grid_for(pages_per_sheet: u8, landscape_sheet: bool) -> (u32, u32) {
    match pages_per_sheet {
        2 if landscape_sheet => (2, 1),
        2 => (1, 2),
        4 => (2, 2),
        6 if landscape_sheet => (3, 2),
        6 => (2, 3),
        8 if landscape_sheet => (4, 2),
        8 => (2, 4),
        16 => (4, 4),
        _ => (1, 1),
    }
}

/// Прямоугольник назначения для страницы внутри ячейки листа.
///
/// Возвращает `(x, y, w, h)` в пикселях устройства: страница вписывается в
/// ячейку целиком, сохраняя пропорции, и центрируется. Растянуть по месту
/// нельзя — лист станет непохож на оригинал.
pub(crate) fn fit_into(cell: (i32, i32, i32, i32), width: f32, height: f32) -> (i32, i32, i32, i32) {
    let (cx, cy, cw, ch) = cell;
    if width <= 0.0 || height <= 0.0 || cw <= 0 || ch <= 0 {
        return (cx, cy, cw.max(1), ch.max(1));
    }
    let scale = (cw as f32 / width).min(ch as f32 / height);
    let w = ((width * scale).round() as i32).max(1);
    let h = ((height * scale).round() as i32).max(1);
    (cx + (cw - w) / 2, cy + (ch - h) / 2, w, h)
}

/// Поле в пикселях устройства: миллиметры при разрешении принтера.
pub(crate) fn margin_pixels(mm: f32, dpi: i32) -> i32 {
    if !mm.is_finite() || mm <= 0.0 || dpi <= 0 {
        return 0;
    }
    ((mm / 25.4) * dpi as f32).round() as i32
}

/// Область печати после вычета полей: `(x, y, w, h)` в пикселях устройства.
///
/// Поля ложатся внутрь области, до которой дотягивается принтер: та уже
/// меньше бумаги на ширину, до которой не дотягивается механика.
pub(crate) fn area_with_margins(
    printable: (i32, i32),
    margins: Option<PrintMargins>,
    dpi: (i32, i32),
) -> (i32, i32, i32, i32) {
    let (printable_w, printable_h) = printable;
    let (dpi_x, dpi_y) = dpi;
    let margins = margins.unwrap_or_default();
    let left = margin_pixels(margins.left, dpi_x);
    let right = margin_pixels(margins.right, dpi_x);
    let top = margin_pixels(margins.top, dpi_y);
    let bottom = margin_pixels(margins.bottom, dpi_y);
    (
        left,
        top,
        (printable_w - left - right).max(1),
        (printable_h - top - bottom).max(1),
    )
}

/// Размер страницы в пикселях устройства при масштабе в процентах.
///
/// Сто процентов — фактический размер: пункт — 1/72 дюйма.
pub(crate) fn scaled_size(points_w: f32, points_h: f32, dpi: (i32, i32), percent: u16) -> (i32, i32) {
    let factor = percent.clamp(10, 400) as f32 / 100.0;
    let w = ((points_w / 72.0 * dpi.0 as f32) * factor).round() as i32;
    let h = ((points_h / 72.0 * dpi.1 as f32) * factor).round() as i32;
    (w.max(1), h.max(1))
}

#[cfg(windows)]
mod windows_impl {
    use super::*;

    use std::mem::size_of;

    use pdfium_render::prelude::{
        FPDF_DOCUMENT, FPDF_PAGE, PdfiumLibraryBindings, PdfiumLibraryBindingsAccessor,
    };

    // Флаги отрисовки из `fpdfview.h`. Числа — часть публичного API PDFium и не
    // менялись за всю его историю; сам крейт наружу их не отдаёт, а тянуть
    // ради трёх констант приватный модуль незачем.
    /// Рисовать аннотации.
    const FPDF_ANNOT: i32 = 0x01;
    /// Выводить в оттенках серого.
    const FPDF_GRAYSCALE: i32 = 0x08;
    /// Печатное качество: движок выбирает точность вместо скорости.
    const FPDF_PRINTING: i32 = 0x800;
    use base64::Engine as _;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL, HWND};
    use windows::Win32::Graphics::Gdi::{
        DMCOLLATE_TRUE, DM_COLLATE, DM_COPIES, DM_DEFAULTSOURCE, DM_IN_PROMPT, DM_MEDIATYPE,
        DM_NUP, DM_PAPERSIZE, DM_PRINTQUALITY, DM_YRESOLUTION, DEVMODE_DUPLEX,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateDCW, DeleteDC, GetDeviceCaps, DEVMODEW, DEVMODE_FIELD_FLAGS, DMCOLOR_COLOR,
        DMCOLOR_MONOCHROME, DMORIENT_LANDSCAPE, DMORIENT_PORTRAIT, DM_COLOR, DM_DUPLEX,
        DM_IN_BUFFER, DM_ORIENTATION, DM_OUT_BUFFER, HDC, HORZRES, LOGPIXELSX, LOGPIXELSY,
        VERTRES,
    };
    use windows::Win32::Graphics::Printing::{
        ClosePrinter, DocumentPropertiesW, EnumPrintersW, GetDefaultPrinterW, GetJobW,
        OpenPrinterW, JOB_INFO_2W, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_HANDLE,
        PRINTER_INFO_4W,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::UI::Controls::Dialogs::{
        PrintDlgExW, DEVNAMES, PD_COLLATE, PD_DISABLEPRINTTOFILE, PD_NOCURRENTPAGE,
        PD_NOSELECTION, PD_PAGENUMS, PD_RESULT_PRINT, PRINTDLGEXW, PRINTPAGERANGE,
        START_PAGE_GENERAL,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    // Перечень возможностей драйвера живёт не в «Printing», а здесь: функция
    // `DeviceCapabilities` исторически относится к подсистеме печати XPS.
    use windows::Win32::Storage::Xps::{
        DeviceCapabilitiesW, EndDoc, EndPage, StartDocW, StartPage, DC_BINNAMES, DC_BINS,
        DC_COLLATE, DC_COLORDEVICE, DC_COPIES, DC_DUPLEX, DC_ENUMRESOLUTIONS, DC_MEDIATYPENAMES,
        DC_MEDIATYPES, DC_PAPERNAMES, DC_PAPERS, DC_PAPERSIZE, DOCINFOW,
        PRINTER_DEVICE_CAPABILITIES,
    };

    use crate::pdfium_engine;

    /// Доступ к сырым биндингам PDFium.
    ///
    /// Высокоуровневая обёртка не отдаёт наружу дескрипторы страниц
    /// (`page_handle` закрыт), а `FPDF_RenderPage` принимает именно их.
    /// Поэтому документ для печати загружается напрямую. Трейт-аксессор для
    /// этого и существует: биндинги лежат в статике самой библиотеки.
    struct Engine;
    impl<'a> PdfiumLibraryBindingsAccessor<'a> for Engine {}

    /// Строка Windows: UTF-16 с завершающим нулём.
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn default_printer() -> Option<String> {
        unsafe {
            let mut length = 0u32;
            // Первый вызов сообщает нужный размер буфера и возвращает ложь —
            // это не ошибка, а часть договорённости.
            let _ = GetDefaultPrinterW(None, &mut length);
            if length == 0 {
                return None;
            }
            let mut buffer = vec![0u16; length as usize];
            let ok =
                GetDefaultPrinterW(Some(windows::core::PWSTR(buffer.as_mut_ptr())), &mut length);
            if !ok.as_bool() {
                return None;
            }
            Some(String::from_utf16_lossy(
                &buffer[..length.saturating_sub(1) as usize],
            ))
        }
    }

    pub(super) fn list_printers() -> AppResult<Vec<PrinterInfo>> {
        let default = default_printer();
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;

        unsafe {
            let mut needed = 0u32;
            let mut count = 0u32;
            // Первый вызов всегда «не удаётся»: он лишь сообщает нужный объём.
            let _ = EnumPrintersW(flags, None, 4, None, &mut needed, &mut count);
            if needed == 0 {
                return Ok(Vec::new());
            }

            let mut buffer = vec![0u8; needed as usize];
            EnumPrintersW(
                flags,
                None,
                4,
                Some(buffer.as_mut_slice()),
                &mut needed,
                &mut count,
            )
            .map_err(|e| AppError::msg(format!("Не удалось получить список принтеров: {e}")))?;

            let items =
                std::slice::from_raw_parts(buffer.as_ptr() as *const PRINTER_INFO_4W, count as usize);
            let mut printers = Vec::with_capacity(items.len());
            for item in items {
                if item.pPrinterName.is_null() {
                    continue;
                }
                let name = item.pPrinterName.to_string().unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                let is_default = default.as_deref() == Some(name.as_str());
                printers.push(PrinterInfo { name, is_default });
            }
            printers.sort_by(|a, b| b.is_default.cmp(&a.is_default).then(a.name.cmp(&b.name)));
            Ok(printers)
        }
    }

    // -----------------------------------------------------------------------
    // Возможности принтера
    // -----------------------------------------------------------------------

    /// Сколько элементов драйвер готов отдать по этому запросу.
    ///
    /// `DeviceCapabilities` устроена в два прохода: с пустым буфером она
    /// возвращает количество, с буфером — заполняет его. Спрашивать размер
    /// обязательно: у одного драйвера форматов девять, у другого под сотню.
    unsafe fn caps_count(name: &[u16], what: PRINTER_DEVICE_CAPABILITIES) -> i32 {
        unsafe { DeviceCapabilitiesW(PCWSTR(name.as_ptr()), PCWSTR::null(), what, None, None) }
    }

    /// Забирает перечень как сырые машинные слова.
    ///
    /// Буфер объявлен как строка, но на деле драйвер кладёт туда что попросили
    /// — коды, точки, пары чисел. Отсюда работа в `u16`: это общий знаменатель
    /// для всех раскладок, а разбирает их уже вызывающая сторона.
    unsafe fn caps_words(
        name: &[u16],
        what: PRINTER_DEVICE_CAPABILITIES,
        words_per_item: usize,
    ) -> Vec<u16> {
        unsafe {
            let count = caps_count(name, what);
            if count <= 0 || words_per_item == 0 {
                return Vec::new();
            }
            let mut buffer = vec![0u16; count as usize * words_per_item];
            let got = DeviceCapabilitiesW(
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                what,
                Some(PWSTR(buffer.as_mut_ptr())),
                None,
            );
            if got <= 0 {
                return Vec::new();
            }
            buffer.truncate(got as usize * words_per_item);
            buffer
        }
    }

    /// Забирает перечень названий.
    ///
    /// Названия лежат встык, каждое в поле постоянной ширины, добитое нулями.
    /// Ширина у каждого перечня своя и задана документацией: у форматов 64
    /// символа, у лотков 24, у носителей 64.
    unsafe fn caps_names(
        name: &[u16],
        what: PRINTER_DEVICE_CAPABILITIES,
        width: usize,
    ) -> Vec<String> {
        unsafe {
            let raw = caps_words(name, what, width);
            raw.chunks_exact(width)
                .map(|chunk| {
                    let end = chunk.iter().position(|c| *c == 0).unwrap_or(chunk.len());
                    String::from_utf16_lossy(&chunk[..end]).trim().to_string()
                })
                .collect()
        }
    }

    pub(super) fn capabilities_of(printer: &str) -> AppResult<PrinterCapabilities> {
        let name = wide(printer);
        let mut notes = Vec::new();

        unsafe {
            // Форматы: коды, названия и размеры лежат тремя параллельными
            // перечнями одной длины. Драйверы, впрочем, ошибаются и в этом,
            // поэтому склеиваем по наименьшей длине, а не по первой.
            let codes = caps_words(&name, DC_PAPERS, 1);
            let names = caps_names(&name, DC_PAPERNAMES, 64);
            // Размер приходит парой длинных целых в десятых долях миллиметра.
            let sizes = caps_words(&name, DC_PAPERSIZE, 4);

            let mut papers = Vec::new();
            for (index, code) in codes.iter().enumerate() {
                let size_mm = sizes.get(index * 4..index * 4 + 4).map(|pair| {
                    let x = i32::from(pair[0]) | (i32::from(pair[1]) << 16);
                    let y = i32::from(pair[2]) | (i32::from(pair[3]) << 16);
                    (x as f32 / 10.0, y as f32 / 10.0)
                });
                papers.push(PrinterOption {
                    code: *code as i32,
                    name: names
                        .get(index)
                        .filter(|value| !value.is_empty())
                        .cloned()
                        // Драйвер промолчал — подставляем известное имя по коду.
                        .or_else(|| paper_by_code(*code as i16).map(|(n, _, _)| n.to_string()))
                        .unwrap_or_else(|| format!("Формат {code}")),
                    size_mm,
                });
            }
            if papers.is_empty() {
                notes.push("Драйвер не назвал ни одного формата бумаги.".into());
            }

            // Лотки подачи.
            let bin_codes = caps_words(&name, DC_BINS, 1);
            let bin_names = caps_names(&name, DC_BINNAMES, 24);
            let bins: Vec<PrinterOption> = bin_codes
                .iter()
                .enumerate()
                .map(|(index, code)| PrinterOption {
                    code: *code as i32,
                    name: bin_names
                        .get(index)
                        .filter(|value| !value.is_empty())
                        .cloned()
                        .unwrap_or_else(|| format!("Лоток {code}")),
                    size_mm: None,
                })
                .collect();

            // Типы носителя: обычная бумага, плёнка, фотобумага.
            let media_codes = caps_words(&name, DC_MEDIATYPES, 2);
            let media_names = caps_names(&name, DC_MEDIATYPENAMES, 64);
            let media_types: Vec<PrinterOption> = media_codes
                .chunks_exact(2)
                .enumerate()
                .map(|(index, pair)| PrinterOption {
                    code: i32::from(pair[0]) | (i32::from(pair[1]) << 16),
                    name: media_names
                        .get(index)
                        .filter(|value| !value.is_empty())
                        .cloned()
                        .unwrap_or_else(|| format!("Носитель {index}")),
                    size_mm: None,
                })
                .collect();

            // Разрешения: пары длинных целых.
            let resolutions: Vec<(i32, i32)> = caps_words(&name, DC_ENUMRESOLUTIONS, 4)
                .chunks_exact(4)
                .map(|pair| {
                    (
                        i32::from(pair[0]) | (i32::from(pair[1]) << 16),
                        i32::from(pair[2]) | (i32::from(pair[3]) << 16),
                    )
                })
                .filter(|(x, y)| *x > 0 && *y > 0)
                .collect();

            // Одиночные признаки: у них ответ и есть возвращаемое значение.
            let max_copies = caps_count(&name, DC_COPIES).max(1) as u32;
            let has_duplex = caps_count(&name, DC_DUPLEX) > 0;
            let has_collate = caps_count(&name, DC_COLLATE) > 0;
            let is_colour = caps_count(&name, DC_COLORDEVICE) > 0;

            // Что выбрано в драйвере сейчас — берём из его же настроек.
            let current = paper_of(printer).unwrap_or_default();
            let current_paper = papers
                .iter()
                .find(|paper| paper.name == current.name)
                .map(|paper| paper.code)
                .unwrap_or(0);

            Ok(PrinterCapabilities {
                printer: printer.to_string(),
                papers,
                bins,
                media_types,
                resolutions,
                max_copies,
                has_duplex,
                has_collate,
                is_colour,
                current_paper,
                current_bin: 0,
                notes,
            })
        }
    }

    pub(super) fn paper_of(printer: &str) -> AppResult<PaperInfo> {
        let Some(handle) = Printer::open(printer) else {
            return Ok(PaperInfo::default());
        };
        Ok(handle
            .defaults()
            .map(|mode| paper_from(mode.mode()))
            .unwrap_or_default())
    }

    /// Лист, записанный в `DEVMODE`.
    fn paper_from(mode: &DEVMODEW) -> PaperInfo {
        unsafe {
            let code = mode.Anonymous1.Anonymous1.dmPaperSize;
            let landscape = mode.Anonymous1.Anonymous1.dmOrientation == DMORIENT_LANDSCAPE as i16;

            // Имя листа драйвер хранит строкой фиксированной длины с нулём в
            // конце — обрезаем по нему, иначе в интерфейс уедет мусор.
            let form = fixed_string(&mode.dmFormName);

            let (fallback_name, width, height) =
                paper_by_code(code).unwrap_or(("A4", 210.0, 297.0));
            PaperInfo {
                name: if form.is_empty() {
                    fallback_name.to_string()
                } else {
                    form
                },
                width_mm: width,
                height_mm: height,
                landscape,
            }
        }
    }

    /// Строка из поля постоянной ширины, добитого нулями.
    fn fixed_string(raw: &[u16]) -> String {
        let end = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
        String::from_utf16_lossy(&raw[..end]).trim().to_string()
    }

    /// Открытый принтер, закрывающий себя сам.
    struct Printer {
        handle: PRINTER_HANDLE,
        name: Vec<u16>,
    }

    impl Drop for Printer {
        fn drop(&mut self) {
            unsafe {
                let _ = ClosePrinter(self.handle);
            }
        }
    }

    impl Printer {
        fn open(printer: &str) -> Option<Self> {
            let name = wide(printer);
            let mut handle = PRINTER_HANDLE::default();
            unsafe { OpenPrinterW(PCWSTR(name.as_ptr()), &mut handle, None) }.ok()?;
            Some(Printer { handle, name })
        }

        /// Размер `DEVMODE` этого драйвера — вместе с приватным хвостом.
        fn devmode_size(&self) -> Option<usize> {
            let size = unsafe {
                DocumentPropertiesW(None, self.handle, PCWSTR(self.name.as_ptr()), None, None, 0)
            };
            (size > 0).then_some(size as usize)
        }

        /// Настройки принтера по умолчанию.
        fn defaults(&self) -> Option<DeviceMode> {
            let mut mode = DeviceMode {
                buffer: vec![0u8; self.devmode_size()?],
            };
            let got = unsafe {
                DocumentPropertiesW(
                    None,
                    self.handle,
                    PCWSTR(self.name.as_ptr()),
                    Some(mode.as_mut_ptr()),
                    None,
                    DM_OUT_BUFFER.0,
                )
            };
            (got >= 0).then_some(mode)
        }

        /// Согласует блок с драйвером: тот может отказать в том, чего не
        /// умеет, и вернуть исправленное. Вход копируется — драйвер пишет в
        /// выходной буфер, пока ещё читает входной.
        fn merge(&self, mode: &mut DeviceMode, input: &[u8]) -> bool {
            let input = input.to_vec();
            let got = unsafe {
                DocumentPropertiesW(
                    None,
                    self.handle,
                    PCWSTR(self.name.as_ptr()),
                    Some(mode.as_mut_ptr()),
                    Some(input.as_ptr() as *const DEVMODEW),
                    DM_IN_BUFFER.0 | DM_OUT_BUFFER.0,
                )
            };
            got >= 0
        }
    }

    /// Настройки устройства: ориентация, цвет, двусторонняя печать.
    ///
    /// `DEVMODE` — блок переменной длины: у каждого драйвера свой «хвост»
    /// приватных данных, поэтому размер спрашивают у самого драйвера, а не
    /// берут `size_of`. Пропустить этот шаг — значит затереть чужую память.
    struct DeviceMode {
        buffer: Vec<u8>,
    }

    impl DeviceMode {
        /// Настройки задания: основа (умолчания принтера или `DEVMODE` из
        /// окна свойств), поверх — выбор в нашем окне, затем согласование.
        fn build(printer: &Printer, options: &PrintOptions, notes: &mut Vec<String>) -> Option<Self> {
            let mut mode = printer.defaults()?;

            if let Some(base) = options.device_mode.as_deref().filter(|s| !s.is_empty()) {
                match DeviceMode::decode(base) {
                    Some(base) if base.belongs_to(&printer.name) => {
                        if !printer.merge(&mut mode, &base.buffer) {
                            notes.push(
                                "Драйвер не принял настройки из свойств принтера — печатаем с \
                                 его умолчаниями"
                                    .into(),
                            );
                        }
                    }
                    Some(_) => notes.push(
                        "Свойства настраивались для другого принтера — они не применены".into(),
                    ),
                    None => notes.push("Настройки из свойств принтера повреждены".into()),
                }
            }

            mode.apply(options);
            let input = mode.buffer.clone();
            printer.merge(&mut mode, &input);
            Some(mode)
        }

        /// Наши поля поверх основы.
        fn apply(&mut self, options: &PrintOptions) {
            let mode = unsafe { &mut *self.as_mut_ptr() };
            let mut fields = mode.dmFields;
            // Поля объединения здесь только пишутся — это `unsafe` не требует.
            {
                match options.orientation {
                    PrintOrientation::Portrait => {
                        mode.Anonymous1.Anonymous1.dmOrientation = DMORIENT_PORTRAIT as i16;
                        fields |= DM_ORIENTATION;
                    }
                    PrintOrientation::Landscape => {
                        mode.Anonymous1.Anonymous1.dmOrientation = DMORIENT_LANDSCAPE as i16;
                        fields |= DM_ORIENTATION;
                    }
                    // «Авто» ориентацию листа не трогает: страницу разворачивает
                    // сам движок при отрисовке, по её собственным пропорциям.
                    PrintOrientation::Auto => {}
                }

                mode.dmColor = if options.grayscale {
                    DMCOLOR_MONOCHROME
                } else {
                    DMCOLOR_COLOR
                };
                fields |= DM_COLOR;

                // Переплёт — по краю бумаги, коды от ориентации не зависят
                // (см. шапку модуля).
                mode.dmDuplex = DEVMODE_DUPLEX(options.duplex.code());
                fields |= DM_DUPLEX;

                // Формат листа. Пишем только по явному выбору: молчание
                // означает «как настроено у принтера», и перебивать это
                // своим A4 было бы наглостью — у человека может стоять
                // рулон или конверт.
                if let Some(paper) = options.paper.filter(|code| *code > 0) {
                    mode.Anonymous1.Anonymous1.dmPaperSize = paper as i16;
                    fields |= DM_PAPERSIZE;
                }

                // Лоток подачи.
                if let Some(bin) = options.bin.filter(|code| *code != 0) {
                    mode.Anonymous1.Anonymous1.dmDefaultSource = bin as i16;
                    fields |= DM_DEFAULTSOURCE;
                }

                // Тип носителя.
                if let Some(media) = options.media_type.filter(|code| *code > 0) {
                    mode.dmMediaType = media as u32;
                    fields |= DM_MEDIATYPE;
                }

                // Разрешение. У `DEVMODE` под него два поля: качество печати
                // по горизонтали и разрешение по вертикали. Задавать нужно
                // оба — драйверы, читающие только одно, встречаются с обеих
                // сторон.
                if let Some(dpi) = options.dpi.filter(|value| *value > 0) {
                    // Поля лежат в разных местах структуры: качество печати —
                    // в объединении вместе с форматом листа, а разрешение по
                    // вертикали — прямо в `DEVMODE`.
                    mode.Anonymous1.Anonymous1.dmPrintQuality = dpi as i16;
                    mode.dmYResolution = dpi as i16;
                    fields |= DM_PRINTQUALITY | DM_YRESOLUTION;
                }
                // Копии и «сколько страниц на листе» считаем сами — см.
                // оговорку в шапке модуля. В `DEVMODE` они должны стоять
                // единицами: оставленная там двойка означала бы, что драйвер
                // напечатает вдвое больше, чем просили, а страницы на лист мы
                // тоже складываем сами.
                mode.Anonymous1.Anonymous1.dmCopies = 1;
                fields |= DM_COPIES;
                mode.Anonymous2.dmNup = 1;
                fields |= DM_NUP;
            }

            // Разбор пачки по экземплярам.
            if options.collate {
                mode.dmCollate = DMCOLLATE_TRUE;
                fields |= DM_COLLATE;
            }

            mode.dmFields = DEVMODE_FIELD_FLAGS(fields.0);
        }

        /// Блок из base64. Длине верим, только если в ней помещаются и
        /// структура, и объявленный хвост драйвера.
        fn decode(text: &str) -> Option<Self> {
            let buffer = base64::engine::general_purpose::STANDARD.decode(text).ok()?;
            let mode = DeviceMode { buffer };
            (mode.buffer.len() >= size_of::<DEVMODEW>() && mode.buffer.len() >= mode.length())
                .then_some(mode)
        }

        /// Длина блока по его же заголовку: `dmSize` плюс `dmDriverExtra`.
        fn length(&self) -> usize {
            let mode = self.mode();
            mode.dmSize as usize + mode.dmDriverExtra as usize
        }

        fn encode(&self) -> String {
            let length = self.length().min(self.buffer.len());
            base64::engine::general_purpose::STANDARD.encode(&self.buffer[..length])
        }

        /// Блок записан для этого принтера. Имя в `dmDeviceName` обрезано до
        /// 31 знака, поэтому сравнивается начало.
        fn belongs_to(&self, printer: &[u16]) -> bool {
            let own = &self.mode().dmDeviceName;
            let end = own.iter().position(|c| *c == 0).unwrap_or(own.len());
            let name = &printer[..printer.len().saturating_sub(1)];
            end > 0 && own[..end] == name[..name.len().min(own.len() - 1)]
        }

        /// Двусторонняя печать в блоке. Драйвер, который её не умеет, снимает
        /// флаг `DM_DUPLEX`, и значение поля тогда ничего не значит.
        fn duplex(&self) -> PrintDuplex {
            duplex_of(self.mode())
        }

        fn setup(&self, printer: &str) -> PrinterSetup {
            let mode = self.mode();
            PrinterSetup {
                printer: printer.to_string(),
                device_mode: self.encode(),
                duplex: self.duplex(),
                grayscale: mode.dmFields.contains(DM_COLOR) && mode.dmColor == DMCOLOR_MONOCHROME,
                paper: paper_from(mode),
            }
        }

        fn mode(&self) -> &DEVMODEW {
            unsafe { &*(self.buffer.as_ptr() as *const DEVMODEW) }
        }

        fn as_ptr(&self) -> *const DEVMODEW {
            self.buffer.as_ptr() as *const DEVMODEW
        }

        fn as_mut_ptr(&mut self) -> *mut DEVMODEW {
            self.buffer.as_mut_ptr() as *mut DEVMODEW
        }
    }

    fn duplex_of(mode: &DEVMODEW) -> PrintDuplex {
        if mode.dmFields.contains(DM_DUPLEX) {
            PrintDuplex::from_code(mode.dmDuplex.0)
        } else {
            PrintDuplex::Simplex
        }
    }

    pub(super) fn prepare(printer: &str, options: &PrintOptions) -> AppResult<PrinterSetup> {
        let handle = Printer::open(printer)
            .ok_or_else(|| AppError::msg(format!("Принтер «{printer}» не открывается")))?;
        let mut notes = Vec::new();
        let mode = DeviceMode::build(&handle, options, &mut notes).ok_or_else(|| {
            AppError::msg(format!("Драйвер принтера «{printer}» не отдал настройки"))
        })?;
        Ok(mode.setup(printer))
    }

    /// Прогревает принтер: поднимает соединение с аппаратом заранее.
    ///
    /// Открытие контекста принтера (`CreateDC`) на сетевом принтере стоит
    /// секунды: на сетевом принтере через WSD — около 48, на USB-принтере — около
    /// 6.5. Проверено на этой машине: первый вызов в процессе дорогой, а
    /// следующие занимают десятки миллисекунд, и так остаётся даже через
    /// минуту простоя. То есть дорого не само открытие, а подъём соединения
    /// с аппаратом — а он нужен один раз.
    ///
    /// Значит, соединение можно поднять заранее, пока человек читает
    /// документ, и тогда к моменту нажатия «Печать» принтер уже готов.
    /// Задание при этом не создаётся: контекст открывается и сразу
    /// закрывается, в очереди печати ничего не появляется.
    ///
    /// Ошибки здесь не важны: прогрев — удобство, а не печать. Принтер
    /// может быть выключен, и тогда настоящая печать всё равно скажет об
    /// этом сама.
    /// Поднимает соединение с принтером. Возвращает, удалось ли.
    pub(super) fn warm_up(printer: &str) -> bool {
        let name = wide(printer);
        unsafe {
            // Без `DEVMODE`: прогреву нужна только связь с аппаратом, а
            // настройки всё равно задаст сама печать.
            let context = CreateDCW(
                PCWSTR::null(),
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                None,
            );
            if context.is_invalid() {
                return false;
            }
            let _ = DeleteDC(context);
            true
        }
    }

    pub(super) fn printer_properties(
        printer: &str,
        owner: isize,
        options: &PrintOptions,
    ) -> AppResult<Option<PrinterSetup>> {
        let handle = Printer::open(printer)
            .ok_or_else(|| AppError::msg(format!("Принтер «{printer}» не открывается")))?;
        let mut notes = Vec::new();
        let start = DeviceMode::build(&handle, options, &mut notes).ok_or_else(|| {
            AppError::msg(format!("Драйвер принтера «{printer}» не отдал настройки"))
        })?;

        // Выходной буфер — отдельный и по размеру драйвера: окно пишет в него,
        // пока ещё читает вход.
        let mut result = DeviceMode {
            buffer: vec![0u8; handle.devmode_size().unwrap_or(start.buffer.len())],
        };
        let answer = unsafe {
            DocumentPropertiesW(
                Some(HWND(owner as *mut _)),
                handle.handle,
                PCWSTR(handle.name.as_ptr()),
                Some(result.as_mut_ptr()),
                Some(start.as_ptr()),
                DM_IN_PROMPT.0 | DM_IN_BUFFER.0 | DM_OUT_BUFFER.0,
            )
        };
        // `IDOK` — 1, `IDCANCEL` — 2, отрицательное — ошибка драйвера.
        match answer {
            1 => Ok(Some(result.setup(printer))),
            2 => Ok(None),
            _ => Err(AppError::msg(format!(
                "Драйвер принтера «{printer}» не открыл окно свойств"
            ))),
        }
    }

    /// Блок глобальной памяти от диалога: освобождать его обязаны мы.
    struct Global(HGLOBAL);

    impl Drop for Global {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = GlobalFree(Some(self.0));
                }
            }
        }
    }

    impl Global {
        /// Содержимое блока — копией, под парой `GlobalLock`/`GlobalUnlock`.
        fn bytes(&self) -> Option<Vec<u8>> {
            if self.0.is_invalid() {
                return None;
            }
            unsafe {
                let size = GlobalSize(self.0);
                let data = GlobalLock(self.0);
                if data.is_null() || size == 0 {
                    return None;
                }
                let copy = std::slice::from_raw_parts(data as *const u8, size).to_vec();
                let _ = GlobalUnlock(self.0);
                Some(copy)
            }
        }
    }

    pub(super) fn system_dialog(owner: isize, page_count: u32) -> AppResult<Option<PrintOptions>> {
        // Диапазонов человек наберёт немного; больше — диалог сам откажет.
        let mut ranges = vec![PRINTPAGERANGE::default(); 32];
        let mut dialog = PRINTDLGEXW {
            lStructSize: size_of::<PRINTDLGEXW>() as u32,
            hwndOwner: HWND(owner as *mut _),
            // Печать в файл выключена: имя файла спрашивала бы уже наша
            // сторона, а у «Microsoft Print to PDF» оно и так своё.
            Flags: PD_NOSELECTION | PD_NOCURRENTPAGE | PD_DISABLEPRINTTOFILE,
            nMaxPageRanges: ranges.len() as u32,
            lpPageRanges: ranges.as_mut_ptr(),
            nMinPage: 1,
            nMaxPage: page_count.max(1),
            nCopies: 1,
            nStartPage: START_PAGE_GENERAL,
            ..Default::default()
        };

        let outcome = unsafe { PrintDlgExW(&mut dialog) };
        // Блоки достаются нам при любом исходе, в том числе при отмене.
        let device_mode = Global(dialog.hDevMode);
        let device_names = Global(dialog.hDevNames);
        outcome.map_err(|e| AppError::msg(format!("Системный диалог печати не открылся: {e}")))?;
        if dialog.dwResultAction != PD_RESULT_PRINT {
            return Ok(None);
        }

        let names = device_names
            .bytes()
            .ok_or_else(|| AppError::msg("Диалог печати не назвал принтер"))?;
        let printer = devnames_device(&names)
            .ok_or_else(|| AppError::msg("Диалог печати не назвал принтер"))?;
        let mode = device_mode
            .bytes()
            .map(|buffer| DeviceMode { buffer })
            .filter(|mode| {
                mode.buffer.len() >= size_of::<DEVMODEW>() && mode.buffer.len() >= mode.length()
            });

        let pages = if dialog.Flags.contains(PD_PAGENUMS) {
            let spec = ranges[..(dialog.nPageRanges as usize).min(ranges.len())]
                .iter()
                .map(|range| {
                    if range.nFromPage == range.nToPage {
                        range.nFromPage.to_string()
                    } else {
                        format!("{}-{}", range.nFromPage, range.nToPage)
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            Some(spec).filter(|spec| !spec.is_empty())
        } else {
            None
        };

        Ok(Some(PrintOptions {
            printer: Some(printer),
            pages,
            // Без `PD_USEDEVMODECOPIESANDCOLLATE` копии приходят сюда, а в
            // `DEVMODE` остаётся одна — то, что нужно: копии считаем сами.
            copies: dialog.nCopies.clamp(1, 99) as u16,
            collate: dialog.Flags.contains(PD_COLLATE),
            // Цвет и двусторонняя печать уже в `DEVMODE` диалога; здесь они
            // повторены, чтобы поля поверх основы ничего в ней не сменили.
            grayscale: mode.as_ref().is_some_and(|mode| {
                let mode = mode.mode();
                mode.dmFields.contains(DM_COLOR) && mode.dmColor == DMCOLOR_MONOCHROME
            }),
            duplex: mode.as_ref().map(DeviceMode::duplex).unwrap_or_default(),
            device_mode: mode.as_ref().map(DeviceMode::encode),
            ..PrintOptions::default()
        }))
    }

    /// Имя принтера из `DEVNAMES`: смещения там — в знаках, не в байтах.
    fn devnames_device(bytes: &[u8]) -> Option<String> {
        if bytes.len() < size_of::<DEVNAMES>() {
            return None;
        }
        let names = unsafe { &*(bytes.as_ptr() as *const DEVNAMES) };
        let words: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let tail = words.get(names.wDeviceOffset as usize..)?;
        let name = fixed_string(tail);
        (!name.is_empty()).then_some(name)
    }

    /// Двусторонняя печать в задании очереди — то, что драйвер принял на деле.
    ///
    /// Номер задания отдаёт `StartDocW`; пока задание не закрыто `EndDoc`, оно
    /// в очереди наверняка.
    fn job_duplex(printer: &str, job: u32) -> Option<PrintDuplex> {
        let handle = Printer::open(printer)?;
        unsafe {
            let mut needed = 0u32;
            let _ = GetJobW(handle.handle, job, 2, None, &mut needed);
            if needed == 0 {
                return None;
            }
            // Выравнивание под структуру: буфер из `u64`, а не из байтов.
            let mut storage = vec![0u64; (needed as usize).div_ceil(8)];
            let bytes = std::slice::from_raw_parts_mut(
                storage.as_mut_ptr() as *mut u8,
                storage.len() * 8,
            );
            if !GetJobW(handle.handle, job, 2, Some(bytes), &mut needed).as_bool() {
                return None;
            }
            let info = &*(storage.as_ptr() as *const JOB_INFO_2W);
            if info.pDevMode.is_null() {
                return None;
            }
            Some(duplex_of(&*info.pDevMode))
        }
    }

    /// Окно сообщения без владельца: у печати из проводника окна нет.
    #[cfg_attr(debug_assertions, allow(dead_code))]
    pub(super) fn show_error(text: &str) {
        let text = wide(text);
        let caption = wide("marinPDF — печать");
        unsafe {
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_OK | MB_ICONERROR,
            );
        }
    }

    /// Контекст устройства, закрывающий себя сам.
    struct DeviceContext(HDC);

    impl Drop for DeviceContext {
        fn drop(&mut self) {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }

    /// Документ PDFium, загруженный напрямую.
    struct RawDocument<'a> {
        handle: FPDF_DOCUMENT,
        bindings: &'a dyn PdfiumLibraryBindings,
    }

    impl Drop for RawDocument<'_> {
        fn drop(&mut self) {
            if self.handle.is_null() {
                return;
            }
            // Закрывать документ надо под мьютексом движка:
            // `FPDF_CloseDocument` — обращение к PDFium, и без пропуска
            // просмотрщик в это время работал бы с движком одновременно
            // с нами. Пропуск повторно входимый — свой пропуск мы держим
            // или не держим, результат один.
            let _guard = pdfium_engine::lock_engine().ok();
            unsafe { self.bindings.FPDF_CloseDocument(self.handle) }
        }
    }

    /// Страница PDFium. Закрывается раньше документа — порядок важен.
    struct RawPage<'a> {
        handle: FPDF_PAGE,
        bindings: &'a dyn PdfiumLibraryBindings,
    }

    impl Drop for RawPage<'_> {
        fn drop(&mut self) {
            unsafe { self.bindings.FPDF_ClosePage(self.handle) }
        }
    }

    pub(super) fn print(source: &SourceRef, options: &PrintOptions) -> AppResult<PrintReport> {
        let timer = Timer::start();
        let mut notes: Vec<String> = Vec::new();

        let printer = match options.printer.clone().filter(|p| !p.trim().is_empty()) {
            Some(name) => name,
            None => {
                default_printer().ok_or_else(|| AppError::msg("В системе нет ни одного принтера"))?
            }
        };

        let copies = options.copies.clamp(1, 99);
        let per_sheet = match options.pages_per_sheet {
            2 => 2usize,
            4 => 4,
            6 => 6,
            8 => 8,
            16 => 16,
            _ => 1,
        };

        // Пропуск к движку. PDFium однопоточен, и пока открыт документ,
        // просмотрщик не может рисовать страницы на экране.
        //
        // Держим его НЕ всё время печати, а только на время работы с
        // PDFium: открытие принтера и передача задания в спулер — это
        // десятки секунд на сетевом принтере, и держать из-за них движок
        // запертым незачем. Документ PDFium при этом открыт всё время
        // печати, так что между страницами мьютекс отпускать нельзя.
        let prepare_timer = Timer::start();
        let mut engine = Some(pdfium_engine::lock_engine()?);
        let bindings = Engine.bindings();

        let path = util::path_str(&source.as_path());
        let document = unsafe { bindings.FPDF_LoadDocument(&path, source.password()) };
        if document.is_null() {
            return Err(AppError::msg(
                "PDFium не смог открыть документ для печати",
            ));
        }
        let document = RawDocument {
            handle: document,
            bindings,
        };

        let total = unsafe { bindings.FPDF_GetPageCount(document.handle) }.max(0) as u32;
        let spec = options.pages.clone().unwrap_or_default();
        let targets = util::parse_page_ranges(&spec, total)?;
        if targets.is_empty() {
            return Err(AppError::msg("Не выбрано ни одной страницы"));
        }
        let prepare_ms = prepare_timer.ms();

        // Дальше PDFium не трогаем — движок отпускаем. Поднимает соединение
        // с аппаратом драйвер, а не движок, и на сетевом принтере это самая
        // долгая часть печати: десятки секунд. Держать из-за них движок
        // запертым — значит заблокировать просмотрщик на всё это время.
        //
        // Документ при этом остаётся открытым: он закрывается под мьютексом
        // в конце печати, а между страницами движок нужен снова.
        drop(engine.take());

        // Открытие принтера и начало задания. Здесь PDFium уже не нужен:
        // мьютекс движка отпущен выше, чтобы просмотрщик продолжал рисовать
        // страницы, пока драйвер поднимает соединение с аппаратом. На
        // сетевом принтере это самая дорогая часть печати.
        //
        // Если принтер не был прогрет, соединение поднимается здесь — и
        // об этом стоит сказать: в следующий раз печать начнётся сразу.
        let was_warm = is_warm(&printer);
        let open_timer = Timer::start();
        let device_mode = match Printer::open(&printer) {
            Some(handle) => DeviceMode::build(&handle, options, &mut notes),
            None => {
                notes.push(
                    "Не удалось открыть принтер для настройки — печатаем с его умолчаниями".into(),
                );
                None
            }
        };
        let name = wide(&printer);
        let context = unsafe {
            CreateDCW(
                PCWSTR::null(),
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                device_mode.as_ref().map(|mode| mode.as_ptr()),
            )
        };
        if context.is_invalid() {
            return Err(AppError::msg(format!(
                "Принтер «{printer}» не отвечает: не удалось создать контекст печати"
            )));
        }
        let context = DeviceContext(context);
        // Соединение с аппаратом поднято — принтер теперь готов: следующая
        // печать в этом процессе начнётся сразу.
        mark_warm(&printer);

        // Размеры области печати. `HORZRES`/`VERTRES` — то, что устройство
        // реально может закрасить; физический лист больше на поля, которых
        // механика принтера не достаёт.
        let (printable_w, printable_h, dpi_x, dpi_y) = unsafe {
            (
                GetDeviceCaps(Some(context.0), HORZRES),
                GetDeviceCaps(Some(context.0), VERTRES),
                GetDeviceCaps(Some(context.0), LOGPIXELSX).max(1),
                GetDeviceCaps(Some(context.0), LOGPIXELSY).max(1),
            )
        };
        if printable_w <= 0 || printable_h <= 0 {
            return Err(AppError::msg(
                "Драйвер не сообщил размер области печати — печать невозможна",
            ));
        }

        let title = wide(&format!(
            "marinPDF — {}",
            source
                .as_path()
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "документ".into())
        ));
        let output = options
            .output_file
            .as_ref()
            .filter(|path| !path.trim().is_empty())
            .map(|path| wide(path));

        let mut doc_info = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR(title.as_ptr()),
            lpszOutput: output
                .as_ref()
                .map(|value| PCWSTR(value.as_ptr()))
                .unwrap_or(PCWSTR::null()),
            lpszDatatype: PCWSTR::null(),
            fwType: 0,
        };

        let job = unsafe { StartDocW(context.0, &mut doc_info) };
        if job <= 0 {
            return Err(AppError::msg(
                "Принтер отклонил задание. Проверьте, что он включён и доступен.",
            ));
        }
        let open_ms = open_timer.ms();
        if !was_warm {
            notes.push(
                "Соединение с принтером поднято при этой печати — в следующий раз начнём сразу"
                    .into(),
            );
        }

        // Что драйвер принял, видно по заданию в очереди: без двусторонней
        // печати он сбрасывает её при согласовании, не сообщая ни слова.
        let duplex = job_duplex(&printer, job as u32)
            .or_else(|| device_mode.as_ref().map(DeviceMode::duplex))
            .unwrap_or_default();
        if options.duplex != PrintDuplex::Simplex && duplex != options.duplex {
            notes.push(if duplex == PrintDuplex::Simplex {
                "Принтер не поддерживает двустороннюю печать — листы выйдут односторонними".into()
            } else {
                "Драйвер сменил край переплёта на другой".into()
            });
        }

        // Флаги отрисовки: печатное качество и аннотации. Обесцвечивание
        // просим у самого движка — драйверу оно тоже передано, но не всякий
        // драйвер его исполняет.
        let mut flags = FPDF_PRINTING | FPDF_ANNOT;
        if options.grayscale {
            flags |= FPDF_GRAYSCALE;
        }

        // Область печати после наших полей. Дальше раскладка идёт только по
        // ней: поля должны убрать место у страницы, а не сдвинуть её.
        let (area_x, area_y, area_w, area_h) =
            area_with_margins((printable_w, printable_h), options.margins, (dpi_x, dpi_y));

        let (cols, rows) = grid_for(per_sheet as u8, area_w > area_h);
        let mut sheets = 0u32;

        // Отрисовка страниц. Считаем отдельно от передачи в спулер: это
        // разные по nature вещи — здесь работает движок, там драйвер.
        //
        // Движок снова занимаем: страницы рисует он.
        engine = Some(pdfium_engine::lock_engine()?);
        let render_timer = Timer::start();

        // Копии считаем сами: см. оговорку в шапке модуля.
        for _ in 0..copies {
            for chunk in targets.chunks(per_sheet) {
                unsafe {
                    StartPage(context.0);
                }
                sheets += 1;

                for (index, number) in chunk.iter().enumerate() {
                    let handle =
                        unsafe { bindings.FPDF_LoadPage(document.handle, (*number - 1) as i32) };
                    if handle.is_null() {
                        continue;
                    }
                    let page = RawPage { handle, bindings };
                    let page_w = unsafe { bindings.FPDF_GetPageWidthF(page.handle) };
                    let page_h = unsafe { bindings.FPDF_GetPageHeightF(page.handle) };
                    if page_w <= 0.0 || page_h <= 0.0 {
                        continue;
                    }

                    // Ячейка листа под эту страницу.
                    let column = index as u32 % cols;
                    let row = index as u32 / cols;
                    let cell_w = area_w / cols as i32;
                    let cell_h = area_h / rows as i32;
                    // Просвет между страницами на общем листе — иначе они
                    // сливаются и лист выглядит как ошибка вёрстки.
                    let gutter = if per_sheet > 1 { dpi_x / 12 } else { 0 };
                    let cell = (
                        area_x + column as i32 * cell_w + gutter,
                        area_y + row as i32 * cell_h + gutter,
                        cell_w - gutter * 2,
                        cell_h - gutter * 2,
                    );

                    // «Авто» разворачивает страницу под лист: альбомную —
                    // поперёк книжного листа. Разворот делает сам движок,
                    // параметром `rotate`, поэтому качество не страдает.
                    let rotate = if matches!(options.orientation, PrintOrientation::Auto)
                        && (page_w > page_h) != (cell.2 > cell.3)
                    {
                        1
                    } else {
                        0
                    };
                    let (fit_w, fit_h) = if rotate == 1 {
                        (page_h, page_w)
                    } else {
                        (page_w, page_h)
                    };

                    // Размер страницы на листе. Процент сильнее прочих
                    // режимов: «вписать» и «фактический» — два крайних
                    // случая, процент — промежуток между ними.
                    let (page_px_w, page_px_h) = match options.scale_percent {
                        Some(percent) => scaled_size(fit_w, fit_h, (dpi_x, dpi_y), percent),
                        None => match options.scale {
                            PrintScale::Fit => {
                                let (_, _, w, h) = fit_into(cell, fit_w, fit_h);
                                (w, h)
                            }
                            PrintScale::Actual => (
                                ((fit_w / 72.0 * dpi_x as f32).round() as i32).max(1),
                                ((fit_h / 72.0 * dpi_y as f32).round() as i32).max(1),
                            ),
                        },
                    };

                    // Страница центрируется в ячейке; то, что не влезло,
                    // обрежет контекст устройства — как и в Word.
                    let target = (
                        (cell.0 + (cell.2 - page_px_w) / 2).max(area_x),
                        (cell.1 + (cell.3 - page_px_h) / 2).max(area_y),
                        page_px_w,
                        page_px_h,
                    );

                    // Вот ради этой строки всё и затевалось: страница уходит в
                    // контекст принтера напрямую. Движок сам превращает текст и
                    // векторы в команды устройства — без промежуточной
                    // картинки, а значит без потери чёткости и без мегабайтов
                    // растра в очереди печати.
                    unsafe {
                        bindings.FPDF_RenderPage(
                            context.0,
                            page.handle,
                            target.0,
                            target.1,
                            target.2,
                            target.3,
                            rotate,
                            flags,
                        );
                    }
                }

                unsafe {
                    EndPage(context.0);
                }
            }
        }
        let render_ms = render_timer.ms();

        // Передача задания в спулер. Драйвер отдаёт страницы принтеру, и
        // на сетевом принтере это занимает секунды — отсюда и отдельный
        // счётчик: смотреть надо, где именно время ушло.
        //
        // Движок на это время отпускаем: `EndDoc` — работа драйвера, а
        // ждать её под мьютексом PDFium незачем.
        drop(engine.take());
        let spool_timer = Timer::start();
        unsafe {
            EndDoc(context.0);
        }
        let spool_ms = spool_timer.ms();

        // Документ закрывается сам, под мьютексом движка: `FPDF_CloseDocument`
        // — тоже обращение к PDFium. Отдельного пропуска тут не нужно.
        Ok(PrintReport {
            printer,
            pages: targets.len() as u32 * copies as u32,
            sheets,
            ms: timer.ms(),
            stages: PrintStages {
                prepare_ms,
                open_ms,
                render_ms,
                spool_ms,
            },
            duplex,
            notes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_warmed_printer_is_remembered() {
        // Прогрев — это состояние процесса: поднятое соединение помнится,
        // и следующая печать на этом принтере начинается сразу.
        let name = "marinpdf: тестовый принтер";
        assert!(!is_warm(name));
        mark_warm(name);
        assert!(is_warm(name));
        // Другой принтер холодный: прогрев одного не греет другой.
        assert!(!is_warm("marinpdf: другой принтер"));
    }

    #[test]
    fn warming_an_absent_printer_leaves_it_cold() {
        // Неудачный прогрев не должен оставлять принтер «тёплым»: иначе
        // печать пойдёт без соединения, а человек этого не увидит.
        let name = "marinpdf: принтера нет";
        warm_up(name);
        for _ in 0..100 {
            if !is_warming(name) {
                assert!(!is_warm(name), "несуществующий принтер не может быть прогрет");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("прогрев завис на несуществующем принтере");
    }

    #[test]
    fn two_pages_go_along_the_long_side() {
        // На книжном листе две страницы ложатся одна над другой, на альбомном —
        // рядом. Иначе половина листа остаётся пустой.
        assert_eq!(grid_for(2, false), (1, 2));
        assert_eq!(grid_for(2, true), (2, 1));
        assert_eq!(grid_for(4, false), (2, 2));
        assert_eq!(grid_for(1, false), (1, 1));
        // Незнакомое значение не должно ронять печать.
        assert_eq!(grid_for(7, false), (1, 1));
    }

    #[test]
    fn sheets_take_the_whole_word_list() {
        // Набор страниц на листе — как у Word: 1, 2, 4, 6, 8, 16. Ячейки
        // всегда квадратные по числу: на книжном листе ячейки лежат в два
        // столбца, на альбомном — в два ряда.
        assert_eq!(grid_for(6, false), (2, 3));
        assert_eq!(grid_for(6, true), (3, 2));
        assert_eq!(grid_for(8, false), (2, 4));
        assert_eq!(grid_for(8, true), (4, 2));
        assert_eq!(grid_for(16, false), (4, 4));
        assert_eq!(grid_for(16, true), (4, 4));
        // Число ячеек всегда равно числу страниц: лишних и недостающих быть
        // не может — иначе половина листа печатается пустой.
        for pages in [1u8, 2, 4, 6, 8, 16] {
            for landscape in [false, true] {
                let (cols, rows) = grid_for(pages, landscape);
                assert_eq!(cols * rows, pages as u32, "{pages} страниц, книжный={landscape}");
            }
        }
    }

    #[test]
    fn page_keeps_proportions_inside_the_cell() {
        // Широкая страница в квадратной ячейке: ширина под завязку, высота с
        // полями сверху и снизу, пропорции целы.
        let (x, y, w, h) = fit_into((0, 0, 100, 100), 200.0, 100.0);
        assert_eq!((w, h), (100, 50));
        assert_eq!(x, 0);
        assert_eq!(y, 25);

        // Вырожденные значения не должны давать нулевой прямоугольник:
        // печатать в него движок откажется молча.
        let (_, _, w, h) = fit_into((0, 0, 50, 50), 0.0, 0.0);
        assert!(w > 0 && h > 0);
    }

    #[test]
    fn margins_shrink_the_print_area() {
        // A4 при 300 dpi: область печати 2480×3508 пикселей. Поля в
        // миллиметрах уменьшают её с четырёх сторон.
        let margins = PrintMargins {
            top: 10.0,
            right: 20.0,
            bottom: 10.0,
            left: 20.0,
        };
        let (x, y, w, h) = area_with_margins((2480, 3508), Some(margins), (300, 300));
        // 10 мм — это 118 пикселей, 20 мм — 236.
        assert_eq!(x, 236);
        assert_eq!(y, 118);
        assert_eq!(w, 2480 - 236 * 2);
        assert_eq!(h, 3508 - 118 * 2);
    }

    #[test]
    fn without_margins_the_print_area_stays_whole() {
        assert_eq!(
            area_with_margins((2480, 3508), None, (300, 300)),
            (0, 0, 2480, 3508)
        );
        // Нулевые поля — то же самое, что их нет.
        let zero = PrintMargins::default();
        assert_eq!(
            area_with_margins((2480, 3508), Some(zero), (300, 300)),
            (0, 0, 2480, 3508)
        );
        // Поля шире листа не должны оставлять область нулевой.
        let huge = PrintMargins {
            top: 500.0,
            right: 500.0,
            bottom: 500.0,
            left: 500.0,
        };
        let (_, _, w, h) = area_with_margins((2480, 3508), Some(huge), (300, 300));
        assert!(w > 0 && h > 0);
    }

    #[test]
    fn percent_scale_counts_from_actual_size() {
        // A4 — 595×842 пункта; при 300 dpi это около 2480×3508 пикселей.
        let (w, h) = scaled_size(595.0, 842.0, (300, 300), 100);
        assert!((w - 2480).abs() <= 2, "ширина {w}");
        assert!((h - 3508).abs() <= 2, "высота {h}");
        // Половина — вдвое меньше, четверть — вчетверо.
        let (half, _) = scaled_size(595.0, 842.0, (300, 300), 50);
        assert!((half - 1240).abs() <= 2, "половина {half}");
        // Процент за пределами разумного не тянет.
        let (wide, _) = scaled_size(595.0, 842.0, (300, 300), 4000);
        assert_eq!(wide, ((595.0_f32 / 72.0 * 300.0) * 4.0).round() as i32);
    }

    #[test]
    fn defaults_are_usable() {
        // Производный `Default` дал бы ноль копий и нулевое разрешение — то
        // есть пустое задание на печать.
        let options = PrintOptions::default();
        assert_eq!(options.copies, 1);
        assert_eq!(options.pages_per_sheet, 1);
        assert_eq!(options.duplex, PrintDuplex::Simplex);
        // Без полей и без процента — печать по всей области принтера.
        assert_eq!(options.margins, None);
        assert_eq!(options.scale_percent, None);
    }

    #[test]
    fn duplex_codes_follow_wingdi() {
        // `DMDUP_SIMPLEX`, `DMDUP_VERTICAL` (длинный край), `DMDUP_HORIZONTAL`
        // (короткий). Перепутать два последних — переплёт не с той стороны,
        // и никакой ошибки.
        for duplex in [PrintDuplex::Simplex, PrintDuplex::LongEdge, PrintDuplex::ShortEdge] {
            assert_eq!(PrintDuplex::from_code(duplex.code()), duplex);
        }
        assert_eq!(PrintDuplex::LongEdge.code(), 2);
        assert_eq!(PrintDuplex::ShortEdge.code(), 3);
        assert_eq!(PrintDuplex::from_code(0), PrintDuplex::Simplex);
    }

    #[test]
    fn shell_verbs_are_parsed() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        assert_eq!(
            shell_request(args(&["--print", r"C:\Мои файлы\отчёт.pdf"])),
            Some(ShellPrint {
                file: r"C:\Мои файлы\отчёт.pdf".into(),
                printer: None
            })
        );
        // `printto` приносит ещё драйвер и порт — они не нужны.
        assert_eq!(
            shell_request(args(&[
                "--print-to",
                "a.pdf",
                "Microsoft Print to PDF",
                "winspool",
                "PORTPROMPT:"
            ])),
            Some(ShellPrint {
                file: "a.pdf".into(),
                printer: Some("Microsoft Print to PDF".into())
            })
        );
        // Обычное открытие файла — не печать.
        assert_eq!(shell_request(args(&["a.pdf"])), None);
        // Без файла печатать нечего, без принтера `printto` не бывает.
        assert_eq!(shell_request(args(&["--print"])), None);
        assert_eq!(shell_request(args(&["--print-to", "a.pdf"])), None);
    }
}
