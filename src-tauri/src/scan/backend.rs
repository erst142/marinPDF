//! Общий словарь для всех протоколов сканирования.
//!
//! Здесь живут типы, которые интерфейс видит независимо от того, кто на том
//! конце — WIA или TWAIN. Ни одного вызова к системе в этом файле нет и быть
//! не должно: он описывает *что* мы просим у сканера, а не *как* это
//! добывается.
//!
//! ## Почему два протокола
//!
//! WIA — родной для Windows: домашние МФУ ставят её драйвер вместе с собой,
//! настройки читаются как обычные свойства, служба переживает падение
//! драйвера. Но корпоративные потоковые сканеры (Kodak, Fujitsu, Canon
//! DR-серии) поставляются с TWAIN, и половина их возможностей — аппаратное
//! выравнивание, разделение по штрихкоду, вычитание фона, двусторонний проход
//! с пропуском пустых листов — доступна **только** через него. Поддерживать
//! один протокол значит отсечь один из двух миров.
//!
//! ## Как различаются устройства
//!
//! У идентификатора есть метка протокола: `wia:{…}` или `twain:{…}`. Так
//! интерфейсу не нужно знать ничего лишнего — он присылает обратно ту же
//! строку, а маршрутизацией занимается фасад. Метка обязательна ещё и потому,
//! что один и тот же аппарат нередко виден **дважды**: и как устройство WIA,
//! и как источник TWAIN, — и это разные пути с разными возможностями.

use serde::{Deserialize, Serialize};

/// Протокол, которым говорим с устройством.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Backend {
    Wia,
    Twain,
}

impl Backend {
    /// Метка для показа рядом с именем устройства.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Wia => "WIA",
            Backend::Twain => "TWAIN",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Backend::Wia => "wia",
            Backend::Twain => "twain",
        }
    }
}

/// Склеивает идентификатор устройства с меткой протокола.
pub fn join_id(backend: Backend, native: &str) -> String {
    format!("{}:{native}", backend.prefix())
}

/// Разбирает идентификатор обратно.
///
/// Делим по **первому** двоеточию: у WIA внутри идентификатора встречается и
/// обратная косая черта, и фигурные скобки, а у TWAIN — пробелы и точки.
/// Строка без метки считается WIA: так продолжают работать задания, собранные
/// до появления второго протокола.
pub fn split_id(id: &str) -> (Backend, &str) {
    match id.split_once(':') {
        Some(("twain", rest)) => (Backend::Twain, rest),
        Some(("wia", rest)) => (Backend::Wia, rest),
        _ => (Backend::Wia, id),
    }
}

/// Сканер, найденный в системе.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerDevice {
    /// Идентификатор с меткой протокола — его и присылают обратно.
    pub id: String,
    pub name: String,
    pub description: String,
    pub vendor: String,
    pub backend: Backend,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerSupport {
    /// Хоть один протокол доступен на этой платформе.
    pub available: bool,
    pub devices: Vec<ScannerDevice>,
    /// Пояснение, когда сканеров нет или подсистема недоступна.
    pub note: Option<String>,
    /// Что ответил каждый протокол по отдельности — для разбора неполадок.
    pub backend_notes: Vec<BackendNote>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendNote {
    pub backend: Backend,
    pub available: bool,
    pub devices: u32,
    pub note: Option<String>,
}

/// Цветность снимка.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColourMode {
    Colour,
    Grayscale,
    /// Один бит на пиксель: текст, который сразу пойдёт в лёгкий PDF.
    BlackAndWhite,
}

impl Default for ColourMode {
    fn default() -> Self {
        ColourMode::Colour
    }
}

impl ColourMode {
    pub fn label(self) -> &'static str {
        match self {
            ColourMode::Colour => "Цветной",
            ColourMode::Grayscale => "Оттенки серого",
            ColourMode::BlackAndWhite => "Чёрно-белый",
        }
    }
}

/// Откуда берётся бумага.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaperSource {
    /// Стекло планшета.
    Flatbed,
    /// Автоподатчик, одна сторона.
    Feeder,
    /// Автоподатчик, обе стороны за один проход.
    Duplex,
}

impl Default for PaperSource {
    fn default() -> Self {
        PaperSource::Flatbed
    }
}

/// Диапазон разрешений, когда устройство не даёт готового списка.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolutionRange {
    pub min: u32,
    pub max: u32,
    pub step: u32,
}

/// Что умеет конкретный аппарат.
///
/// Читается у самого устройства, а не берётся из общих соображений: список
/// разрешений у планшета и у протяжного сканера различается втрое, и
/// предлагать человеку 1200 dpi там, где предел 600, — значит обещать то,
/// чего не будет.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScannerCapabilities {
    pub device_id: String,
    pub name: String,
    pub backend: Backend,
    /// Разрешения, названные устройством. Пусто — устройство молчит.
    pub resolutions: Vec<u32>,
    /// Диапазон вместо списка: некоторые драйверы отвечают именно так.
    pub resolution_range: Option<ResolutionRange>,
    pub colour_modes: Vec<ColourMode>,
    pub has_flatbed: bool,
    pub has_feeder: bool,
    pub has_duplex: bool,
    /// Размер стекла в миллиметрах — для подсказки про формат листа.
    pub bed_size_mm: Option<(f32, f32)>,
    /// Умеет ли протокол показать окно настроек самого драйвера.
    pub has_native_ui: bool,
    /// Чего выяснить не удалось. Показывается как есть, без прикрас.
    pub notes: Vec<String>,
}

impl ScannerCapabilities {
    /// Подходит ли устройству это разрешение.
    pub fn supports_dpi(&self, dpi: u32) -> bool {
        if !self.resolutions.is_empty() {
            return self.resolutions.contains(&dpi);
        }
        match self.resolution_range {
            Some(range) => dpi >= range.min && dpi <= range.max,
            // Устройство промолчало — не мешаем пробовать.
            None => true,
        }
    }
}

fn default_dpi() -> u32 {
    300
}

fn default_name_template() -> String {
    "Скан_{дата}".to_string()
}

/// Задание на сканирование.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    /// Идентификатор с меткой протокола. Пусто — единственное устройство.
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    #[serde(default)]
    pub colour: ColourMode,
    #[serde(default)]
    pub source: PaperSource,
    /// Сколько листов брать из податчика. 0 — пока не кончатся.
    #[serde(default)]
    pub pages: u32,
    /// Куда складывать. Пусто — во временную папку сеанса.
    #[serde(default)]
    pub folder: Option<String>,
    /// Шаблон имени файла: `{дата}`, `{время}`, `{n}`.
    #[serde(default = "default_name_template")]
    pub name_template: String,
    // Яркости и контраста здесь нет намеренно. Драйвер применяет их до нас и
    // необратимо, вслепую: подобрать значение, не видя листа, нельзя, а
    // пересканировать ради полутона — целая история. Те же поправки лежат в
    // `scan::enhance` и делаются по готовому снимку, с предпросмотром и
    // отменой. Две регулировки одного и того же в разных местах — способ
    // получить лист, испорченный дважды.
    /// Показать окно настроек самого драйвера вместо наших параметров.
    ///
    /// Нужно для потоковых сканеров: аппаратное выравнивание, пропуск пустых
    /// листов, разделение по штрихкоду и прочее в общий набор свойств не
    /// укладывается, и единственный способ до этого добраться — родное окно.
    #[serde(default)]
    pub native_ui: bool,
}

/// Значения по умолчанию задаются вручную: производный `Default` не читает
/// атрибуты `#[serde(default = "…")]` и обнулил бы разрешение. Ноль здесь —
/// это лист нулевого размера в собранном PDF.
impl Default for ScanRequest {
    fn default() -> Self {
        ScanRequest {
            device_id: None,
            dpi: default_dpi(),
            colour: ColourMode::default(),
            source: PaperSource::default(),
            pages: 0,
            folder: None,
            name_template: default_name_template(),
            native_ui: false,
        }
    }
}

/// Ход работы — уходит в интерфейс событием.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    /// Какой лист идёт сейчас, считая с единицы.
    pub page: u32,
    /// Сколько уже готово.
    pub pages_done: u32,
    /// Готовность текущего листа, 0…100.
    pub percent: u32,
    pub message: String,
}

/// Итог сканирования.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub files: Vec<String>,
    /// Разрешение, которое в итоге приняло устройство.
    pub dpi: u32,
    /// Расхождения между запрошенным и возможным, отказы драйвера и прочее.
    pub notes: Vec<String>,
    pub cancelled: bool,
}

/// Отчёт, куда можно только добавлять примечания.
pub type Progress = std::sync::Arc<dyn Fn(ScanProgress) + Send + Sync>;

// ---------------------------------------------------------------------------
// Имя файла
// ---------------------------------------------------------------------------

/// Раскрывает шаблон имени: `{дата}`, `{время}`, `{n}`.
///
/// Метка `{n}` вырезается: номер листа приписывает сама выдача файлов, иначе
/// одностраничный скан получил бы бессмысленный хвост.
pub fn resolve_stem(template: &str) -> String {
    let now = chrono::Local::now();
    let date = now.format("%Y-%m-%d").to_string();
    let time = now.format("%H-%M-%S").to_string();
    let text = template
        .replace("{дата}", &date)
        .replace("{date}", &date)
        .replace("{время}", &time)
        .replace("{time}", &time)
        .replace("{n}", "")
        .replace("{№}", "");
    // Проверка на пустоту идёт **до** очистки: `sanitize_file_stem` подставляет
    // вместо пустой строки «document», и шаблон из одной метки `{n}` дал бы
    // файлы с английским именем вместо осмысленного.
    let text = text.trim();
    if text.is_empty() {
        return "Скан".to_string();
    }
    crate::util::sanitize_file_stem(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_survive_a_round_trip() {
        let wia = join_id(Backend::Wia, r"{6BDD1FC6-810F-11D0}\0000");
        assert_eq!(
            split_id(&wia),
            (Backend::Wia, r"{6BDD1FC6-810F-11D0}\0000")
        );

        let twain = join_id(Backend::Twain, "EPSON Perfection V600");
        assert_eq!(split_id(&twain), (Backend::Twain, "EPSON Perfection V600"));
    }

    #[test]
    fn identifier_without_a_label_is_treated_as_wia() {
        // Задания, собранные до появления второго протокола, обязаны работать.
        assert_eq!(split_id(r"\\.\Usb#Vid_04a9"), (Backend::Wia, r"\\.\Usb#Vid_04a9"));
    }

    #[test]
    fn name_template_expands_and_stays_a_valid_file_name() {
        let stem = resolve_stem("Скан_{дата}_{n}");
        assert!(stem.starts_with("Скан_"), "получили {stem}");
        assert!(!stem.contains('{'), "шаблон должен раскрыться: {stem}");
        assert!(!stem.contains('/') && !stem.contains('\\'), "получили {stem}");
    }

    #[test]
    fn empty_template_falls_back_to_a_name() {
        assert_eq!(resolve_stem("   "), "Скан");
        assert_eq!(resolve_stem("{n}"), "Скан");
    }

    #[test]
    fn capabilities_check_respects_a_declared_list() {
        let caps = ScannerCapabilities {
            device_id: "wia:id".into(),
            name: "Сканер".into(),
            backend: Backend::Wia,
            resolutions: vec![75, 150, 300, 600],
            resolution_range: None,
            colour_modes: vec![ColourMode::Colour],
            has_flatbed: true,
            has_feeder: false,
            has_duplex: false,
            bed_size_mm: None,
            has_native_ui: true,
            notes: Vec::new(),
        };
        assert!(caps.supports_dpi(300));
        assert!(!caps.supports_dpi(1200), "1200 dpi устройство не называло");
    }
}
