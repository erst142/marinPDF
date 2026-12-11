//! Конвертация **в** PDF: изображения, офисные документы, HTML, DjVu, текст.
//!
//! ## Стратегия
//!
//! Растровые форматы и текст собираются здесь же, на `lopdf`, без внешних
//! программ — это быстро, предсказуемо и работает офлайн.
//!
//! Для офисных документов и HTML своего движка вёрстки нет ни у кого, кроме
//! LibreOffice и браузера. Писать собственный разбор `.docx` с поддержкой
//! стилей, таблиц и колонтитулов — работа на человеко-годы, и результат всё
//! равно будет расходиться с оригиналом. Поэтому мы вызываем уже установленные
//! в системе движки:
//!
//! * **LibreOffice** (`soffice --headless --convert-to pdf`) — Word, Excel,
//!   PowerPoint, OpenDocument, RTF.
//! * **Chromium-браузер** (`--headless --print-to-pdf`) — HTML. На Windows
//!   всегда есть Edge, ставить ничего не нужно.
//!
//! Оба вызываются как обычные процессы, без консольного окна, и приложение
//! честно сообщает, чего не хватает, вместо того чтобы молча падать.
//!
//! DjVu раньше шёл третьим пунктом этого списка, через `ddjvu` из DjVuLibre.
//! Теперь он читается внутри процесса (`crate::djvu_reader`), и ставить
//! ничего не нужно.

use std::path::{Path, PathBuf};

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Document, Object, ObjectId};
use serde::{Deserialize, Serialize};

use crate::djvu_reader::{DjvuReader, DjvuSheet, Ink, Layer, Layers, OutlineEntry, SheetKind};
use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::ops::{ocr, office};
use crate::ops::{OpOutcome, Timer};
use crate::pdfstream::PdfStream;
use crate::pdfdoc::{self, Rect};
use crate::textfont::{FontFamily, TextFont, Writing};
use crate::util;

// ---------------------------------------------------------------------------
// Внешние движки
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalTool {
    pub id: &'static str,
    pub name: &'static str,
    /// Что перестанет работать без него.
    pub purpose: &'static str,
    pub found: bool,
    pub path: Option<String>,
    pub download_url: &'static str,
}

fn find_chromium() -> Option<PathBuf> {
    util::find_executable(
        &[
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            "/usr/bin/google-chrome",
            "/usr/bin/chromium",
        ],
        &["msedge.exe", "chrome.exe", "google-chrome", "chromium"],
    )
}

/// Что из внешних движков доступно прямо сейчас — показывается в настройках.
pub fn external_tools() -> Vec<ExternalTool> {
    let libre = office::find_libreoffice();
    let chromium = find_chromium();

    vec![
        ExternalTool {
            id: "libreoffice",
            name: "LibreOffice",
            purpose: "Word, Excel, PowerPoint и OpenDocument → PDF",
            found: libre.is_some(),
            path: libre.map(|p| util::path_str(&p)),
            download_url: "https://ru.libreoffice.org/download/",
        },
        ExternalTool {
            id: "chromium",
            name: "Microsoft Edge / Google Chrome",
            purpose: "HTML и веб-страницы → PDF",
            found: chromium.is_some(),
            path: chromium.map(|p| util::path_str(&p)),
            download_url: "https://www.microsoft.com/edge",
        },
    ]
}

/// Запускает внешний процесс и превращает его отказ в понятное сообщение.
fn run_tool(program: &Path, args: &[&str], label: &str) -> AppResult<()> {
    let output = util::quiet_command(program)
        .args(args)
        .output()
        .map_err(|e| AppError::msg(format!("Не удалось запустить {label}: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        return Err(AppError::msg(format!(
            "{label} завершился с ошибкой{}",
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {}", detail.chars().take(400).collect::<String>())
            }
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Изображения → PDF
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PagePreset {
    /// Лист повторяет пропорции изображения.
    #[default]
    FitImage,
    A4,
    A3,
    Letter,
}

impl PagePreset {
    fn size(self) -> Option<(f32, f32)> {
        match self {
            PagePreset::FitImage => None,
            PagePreset::A4 => Some((595.276, 841.89)),
            PagePreset::A3 => Some((841.89, 1190.55)),
            PagePreset::Letter => Some((612.0, 792.0)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Orientation {
    #[default]
    Auto,
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImagesToPdfOptions {
    #[serde(default)]
    pub page: PagePreset,
    #[serde(default)]
    pub orientation: Orientation,
    /// Поля в пунктах (для листов фиксированного размера).
    #[serde(default)]
    pub margin: f32,
    /// Разрешение, при котором пиксели пересчитываются в пункты, если лист
    /// подстраивается под изображение.
    #[serde(default = "default_dpi")]
    pub assumed_dpi: u32,
    /// Пересжать в JPEG с указанным качеством. Пусто — без потерь.
    #[serde(default)]
    pub jpeg_quality: Option<u8>,
    /// Уменьшить изображения, если их разрешение выше указанного.
    #[serde(default)]
    pub max_dpi: Option<u32>,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for ImagesToPdfOptions {
    fn default() -> Self {
        ImagesToPdfOptions {
            page: Default::default(),
            orientation: Default::default(),
            margin: Default::default(),
            assumed_dpi: default_dpi(),
            jpeg_quality: Default::default(),
            max_dpi: Default::default(),
        }
    }
}

fn default_dpi() -> u32 {
    96
}

/// Источник картинки: файл на диске или байты в памяти.
enum ImageSource<'a> {
    /// Файл на диске: путь и имя для сообщений.
    File(&'a str),
    /// Картинка в памяти: имя для сообщений и байты.
    ///
    /// Байты — во владении: вставленная страница отпускается сразу, иначе на
    /// тяжёлом комиксе в памяти лежат и все картинки, и растущий документ.
    Bytes(String, Vec<u8>),
}

/// Собирает PDF из картинок на диске.
pub fn images_to_pdf(
    inputs: &[String],
    options: &ImagesToPdfOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    if inputs.is_empty() {
        return Err(AppError::msg("Не выбрано ни одного изображения"));
    }
    images_to_pdf_sources(
        inputs.iter().map(|input| ImageSource::File(input.as_str())),
        options,
        output,
    )
}

/// Собирает PDF из картинок, которые уже в памяти.
///
/// Тот же путь, что [`images_to_pdf`], но без файлов на диске: комикс
/// распаковывается в память, и записывать его ещё и на диск незачем.
///
/// Картинки забираются по владению и освобождаются по одной, как только
/// вставлены в лист: держать их до конца сборки — значит держать в памяти
/// вдвое больше, чем нужно.
pub fn images_to_pdf_bytes(
    images: Vec<(String, Vec<u8>)>,
    options: &ImagesToPdfOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    if images.is_empty() {
        return Err(AppError::msg("Не выбрано ни одного изображения"));
    }
    images_to_pdf_sources(
        images
            .into_iter()
            .map(|(name, bytes)| ImageSource::Bytes(name, bytes)),
        options,
        output,
    )
}

/// Лист на каждую картинку — из файла или из памяти.
fn images_to_pdf_sources<'a>(
    sources: impl Iterator<Item = ImageSource<'a>>,
    options: &ImagesToPdfOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<Object> = Vec::new();
    let mut notes: Vec<String> = Vec::new();

    for source in sources {
        let (name, bytes): (String, Vec<u8>) = match source {
            ImageSource::File(path) => {
                let path = Path::new(path);
                match std::fs::read(path) {
                    Ok(bytes) => (path.display().to_string(), bytes),
                    Err(e) => {
                        notes.push(format!("{}: пропущен ({e})", path.display()));
                        continue;
                    }
                }
            }
            ImageSource::Bytes(name, bytes) => (name, bytes),
        };

        // Пересжатие и уменьшение имеют смысл только когда их попросили: по
        // умолчанию изображение попадает в PDF байт в байт.
        let rework = options.jpeg_quality.is_some() || options.max_dpi.is_some();
        // JPEG, который декодер прочёл бы мусором без ошибки, кладём как есть:
        // целая картинка без пересжатия лучше испорченной (см. `imaging`).
        let untouchable = rework && imaging::jpeg_misread_by_zune(&bytes);
        if untouchable {
            notes.push(format!(
                "{}: вставлен без пересжатия — такую раскладку JPEG декодер читает с искажениями",
                name
            ));
        }
        let embedded = if rework && !untouchable {
            // С поворотом по EXIF: снимок с телефона — это кадр «на боку» плюс
            // метка. Размеры листа ниже берутся у уже повёрнутой картинки,
            // поэтому и книжная ориентация выбирается по ней.
            let decoded = match imaging::decode_upright(&bytes) {
                Ok(d) => d,
                Err(e) => {
                    notes.push(format!("{}: не изображение ({e})", name));
                    continue;
                }
            };
            let decoded = match options.max_dpi {
                Some(limit) if limit > 0 => {
                    let ratio = limit as f32 / options.assumed_dpi.max(1) as f32;
                    if ratio < 1.0 {
                        let w = ((decoded.width() as f32 * ratio).round() as u32).max(1);
                        let h = ((decoded.height() as f32 * ratio).round() as u32).max(1);
                        decoded.resize_exact(w, h, image::imageops::FilterType::Lanczos3)
                    } else {
                        decoded
                    }
                }
                _ => decoded,
            };
            imaging::embed_dynamic(&mut doc, &decoded, options.jpeg_quality)?
        } else {
            match imaging::embed_bytes(&mut doc, &bytes) {
                Ok(e) => e,
                Err(e) => {
                    notes.push(format!("{}: {e}", name));
                    continue;
                }
            }
        };

        // Страница вставлена — её байты больше не нужны. Отпускаем сразу:
        // иначе в памяти лежат и все картинки, и растущий документ, то есть
        // вдвое больше, чем нужно.
        drop(bytes);

        // --- Геометрия листа ---
        let scale = 72.0 / options.assumed_dpi.max(1) as f32;
        let natural = (embedded.width as f32 * scale, embedded.height as f32 * scale);

        let (page_w, page_h) = match options.page.size() {
            None => match options.orientation {
                Orientation::Portrait if natural.0 > natural.1 => (natural.1, natural.0),
                Orientation::Landscape if natural.1 > natural.0 => (natural.1, natural.0),
                _ => natural,
            },
            Some((w, h)) => {
                let landscape = match options.orientation {
                    Orientation::Auto => natural.0 > natural.1,
                    Orientation::Portrait => false,
                    Orientation::Landscape => true,
                };
                if landscape {
                    (h, w)
                } else {
                    (w, h)
                }
            }
        };

        // --- Вписываем изображение в лист без искажения пропорций ---
        let margin = options.margin.max(0.0);
        let area_w = (page_w - margin * 2.0).max(1.0);
        let area_h = (page_h - margin * 2.0).max(1.0);
        let fit = (area_w / natural.0).min(area_h / natural.1);
        let draw_w = natural.0 * fit;
        let draw_h = natural.1 * fit;
        let x = (page_w - draw_w) / 2.0;
        let y = (page_h - draw_h) / 2.0;

        let resource_name = "MPI1";
        let content = Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new(
                    "cm",
                    vec![
                        Object::Real(draw_w),
                        Object::Real(0.0),
                        Object::Real(0.0),
                        Object::Real(draw_h),
                        Object::Real(x),
                        Object::Real(y),
                    ],
                ),
                Operation::new("Do", vec![Object::Name(resource_name.as_bytes().to_vec())]),
                Operation::new("Q", vec![]),
            ],
        };
        let content_id = doc.add_object(lopdf::Stream::new(
            dictionary! {},
            content.encode().map_err(AppError::Pdf)?,
        ));

        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => Rect::new(0.0, 0.0, page_w, page_h).to_object(),
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {
                "XObject" => dictionary! {
                    resource_name => Object::Reference(embedded.id),
                },
            },
        });
        page_ids.push(Object::Reference(page_id));
    }

    if page_ids.is_empty() {
        return Err(AppError::msg(
            "Ни одно изображение не удалось прочитать",
        ));
    }

    let count = page_ids.len() as u32;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(count as i64),
            "Kids" => Object::Array(page_ids),
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    doc.trailer.set("Root", Object::Reference(catalog_id));

    pdfdoc::save(&mut doc, output)?;
    let mut outcome = OpOutcome::single(output, count, timer.ms());
    outcome.notes = notes;
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Текст → PDF
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextToPdfOptions {
    #[serde(default = "default_text_size")]
    pub font_size: f32,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_text_margin")]
    pub margin: f32,
    #[serde(default = "default_line_height")]
    pub line_height: f32,
}

fn default_text_size() -> f32 {
    11.0
}
fn default_text_margin() -> f32 {
    56.7
}
fn default_line_height() -> f32 {
    1.45
}

impl Default for TextToPdfOptions {
    fn default() -> Self {
        TextToPdfOptions {
            font_size: 11.0,
            font_family: None,
            margin: 56.7,
            line_height: 1.45,
        }
    }
}

/// Собирает PDF из простого текста с переносом строк по ширине листа.
///
/// Используется и напрямую, и как запасной путь для HTML, когда браузер
/// недоступен, и для выгрузки результата распознавания.
pub fn text_to_pdf(text: &str, options: &TextToPdfOptions, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let page = Rect::A4;
    let usable = page.width() - options.margin * 2.0;
    let leading = options.font_size * options.line_height;

    // Шрифт — с оглядкой на текст: китайский файл обобщённой гарнитурой вышел
    // бы пустыми прямоугольниками.
    let mut font = TextFont::load_named_for(options.font_family.as_deref().unwrap_or("sans"), text);
    font.prepare(text);

    // Раскладываем текст по строкам: по словам, у иероглифов — между знаками.
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.replace('\r', "").split('\n') {
        if paragraph.trim().is_empty() {
            lines.push(String::new());
            continue;
        }
        lines.extend(font.wrap(paragraph, options.font_size, usable));
    }

    let per_page = (((page.height() - options.margin * 2.0) / leading).floor() as usize).max(1);

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let font_id = font.install(&mut doc)?;
    let mut page_ids: Vec<Object> = Vec::new();

    for chunk in lines.chunks(per_page) {
        let mut operations = vec![
            Operation::new("BT", vec![]),
            Operation::new(
                "Tf",
                vec![
                    Object::Name(b"MPTF".to_vec()),
                    Object::Real(options.font_size),
                ],
            ),
            Operation::new("TL", vec![Object::Real(leading)]),
            Operation::new(
                "Td",
                vec![
                    Object::Real(options.margin),
                    Object::Real(page.height() - options.margin - options.font_size),
                ],
            ),
        ];
        for line in chunk {
            if !line.is_empty() {
                operations.extend(font.show(line, options.font_size));
            }
            // T* переводит на следующую строку с шагом, заданным через TL.
            operations.push(Operation::new("T*", vec![]));
        }
        operations.push(Operation::new("ET", vec![]));

        let content_id = doc.add_object(lopdf::Stream::new(
            dictionary! {},
            Content { operations }.encode().map_err(AppError::Pdf)?,
        ));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => page.to_object(),
            "Contents" => Object::Reference(content_id),
            "Resources" => dictionary! {
                "Font" => dictionary! { "MPTF" => Object::Reference(font_id) },
            },
        });
        page_ids.push(Object::Reference(page_id));
    }

    if page_ids.is_empty() {
        return Err(AppError::msg("Текст пуст — создавать нечего"));
    }

    let count = page_ids.len() as u32;
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(count as i64),
            "Kids" => Object::Array(page_ids),
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    doc.trailer.set("Root", Object::Reference(catalog_id));

    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, count, timer.ms()))
}

// ---------------------------------------------------------------------------
// Офисные форматы → PDF
// ---------------------------------------------------------------------------

/// Расширения офисных форматов. Живут в диспетчере движков — там же, где
/// таблица «какой пакет какой формат открывает».
pub const OFFICE_EXTENSIONS: &[&str] = office::OFFICE_EXTENSIONS;

/// Офисный документ → PDF.
///
/// Вся работа — в [`crate::ops::office`]: он знает про пять офисных пакетов,
/// умеет выбирать подходящий и запускать его без окон.
pub fn office_to_pdf(
    input: &Path,
    output: &Path,
    engine: office::OfficeEngineId,
) -> AppResult<OpOutcome> {
    office::convert(input, output, engine)
}

// ---------------------------------------------------------------------------
// HTML → PDF
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlToPdfOptions {
    /// Печатать фоновые заливки и картинки.
    #[serde(default = "yes")]
    pub print_background: bool,
    /// Добавлять колонтитулы браузера (адрес, дата, номер страницы).
    #[serde(default)]
    pub header_footer: bool,
    /// Ждать после загрузки, мс — для страниц, которые дорисовываются скриптом.
    #[serde(default = "default_delay")]
    pub wait_ms: u32,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for HtmlToPdfOptions {
    fn default() -> Self {
        HtmlToPdfOptions {
            print_background: yes(),
            header_footer: Default::default(),
            wait_ms: default_delay(),
        }
    }
}

fn yes() -> bool {
    true
}
fn default_delay() -> u32 {
    600
}

/// Преобразует локальный HTML-файл или адрес страницы в PDF.
///
/// Используется штатный браузер в безголовом режиме. Это единственный способ
/// получить вёрстку, совпадающую с тем, что человек видит на экране: любой
/// самописный движок разойдётся с браузером на первом же `flex`.
pub fn html_to_pdf(
    source: &str,
    options: &HtmlToPdfOptions,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let browser = find_chromium().ok_or_else(|| {
        AppError::ToolMissing(
            "браузер на движке Chromium. На Windows подойдёт Microsoft Edge \
             (обычно уже установлен) или Google Chrome."
                .into(),
        )
    })?;

    // Локальный путь превращаем в file://, адрес оставляем как есть.
    let target = if source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("file://")
    {
        source.to_string()
    } else {
        let path = std::fs::canonicalize(source)
            .map_err(|e| AppError::msg(format!("Файл {source} недоступен: {e}")))?;
        // canonicalize на Windows добавляет префикс \\?\ — браузер его не понимает.
        let cleaned = util::path_str(&path).replace(r"\\?\", "").replace('\\', "/");
        format!("file:///{}", cleaned.trim_start_matches('/'))
    };

    let profile = util::scratch_dir("chromium")?;
    let print_arg = format!("--print-to-pdf={}", util::path_str(output));
    let profile_arg = format!("--user-data-dir={}", util::path_str(&profile));
    let delay_arg = format!("--virtual-time-budget={}", options.wait_ms.max(100));

    let mut args: Vec<&str> = vec![
        "--headless=new",
        "--disable-gpu",
        "--no-sandbox",
        "--no-first-run",
        "--disable-extensions",
        &profile_arg,
        &delay_arg,
        &print_arg,
    ];
    if !options.header_footer {
        args.push("--no-pdf-header-footer");
    }
    if options.print_background {
        args.push("--print-to-pdf-no-header");
    }
    args.push(&target);

    let result = run_tool(&browser, &args, "браузер");
    let _ = std::fs::remove_dir_all(&profile);
    result?;

    if !output.is_file() {
        return Err(AppError::msg(
            "Браузер завершился без ошибки, но файл не создан. \
             Проверьте адрес страницы.",
        ));
    }

    let pages = pdfdoc::load(output, None)
        .map(|d| pdfdoc::page_count(&d))
        .unwrap_or(0);
    Ok(OpOutcome::single(output, pages, timer.ms()).note("Отрисовано движком Chromium"))
}

// ---------------------------------------------------------------------------
// DjVu → PDF
// ---------------------------------------------------------------------------

/// Параметры сборки PDF из DjVu.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DjvuToPdfOptions {
    /// Качество JPEG для страниц с фоном и цветом, 25…100. Штриховые страницы
    /// идут без потерь, и к ним это не относится.
    #[serde(default = "default_djvu_quality")]
    pub quality: u8,
    /// Предел разрешения для страниц с фоном и цветом. Выше 300 dpi растр
    /// растёт вчетверо на каждое удвоение, а на экране разницы не видно.
    #[serde(default = "default_djvu_picture_dpi")]
    pub picture_dpi: u32,
    /// Переносить скрытый текстовый слой.
    #[serde(default = "yes")]
    pub text_layer: bool,
    /// Переносить оглавление.
    #[serde(default = "yes")]
    pub outline: bool,
    /// Сколько потоков готовят листы. 0 — по числу ядер, 1 — по листу подряд.
    #[serde(default)]
    pub threads: usize,
}

fn default_djvu_quality() -> u8 {
    80
}
fn default_djvu_picture_dpi() -> u32 {
    300
}

// Вручную, а не `#[derive(Default)]`: производный не читает
// `#[serde(default = "…")]` — см. `ImagesToPdfOptions`.
impl Default for DjvuToPdfOptions {
    fn default() -> Self {
        DjvuToPdfOptions {
            quality: default_djvu_quality(),
            picture_dpi: default_djvu_picture_dpi(),
            text_layer: true,
            outline: true,
            threads: 0,
        }
    }
}

/// Сколько потоков готовят листы DjVu.
///
/// По ядру на поток, но одно остаётся писателю и окну, и не больше шести:
/// каждый поток держит в памяти раскодированный лист, а это до десятка
/// мегабайт на странице A4 в 300 dpi. На машине разработки (4 ядра, 8
/// потоков) выходит шесть.
fn djvu_workers(options: &DjvuToPdfOptions, pages: usize) -> usize {
    let wanted = match options.threads {
        0 => std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).clamp(1, 6),
        n => n,
    };
    wanted.min(pages).max(1)
}

/// Собирает PDF из DjVu: страница за страницей, не держа в памяти ни книгу,
/// ни готовый документ.
///
/// ## Как ложится страница
///
/// * **Штриховая** (только маска JB2 — обычная страница книги) — одним битом
///   на пиксель, в родном разрешении, без потерь. Маска уходит в JBIG2:
///   текст — словарём символов, как он и лежал в DjVu, полутон — generic
///   region. Не сложился JBIG2 — CCITT G4 или Flate, что короче (см.
///   [`bilevel_image`]).
/// * **С фоном или цветом** — растром не выше [`DjvuToPdfOptions::picture_dpi`]
///   в JPEG; бесцветный — полутоновым JPEG, втрое меньше.
/// * **Пустая** — лист без картинки: белым его нарисует любой просмотрщик.
///
/// Поверх ложится скрытый текстовый слой DjVu, если он есть, — теми же
/// операторами, что у распознавания ([`crate::ops::ocr`]), так что
/// выделяется и ищется он одинаково. Распознавания здесь нет: лист без слоя
/// остаётся картинкой, а распознать его можно отдельной командой.
///
/// ## Память
///
/// Чтение — через [`DjvuReader`]: файл отображается в память, а всё, что
/// раскодировано для листа, принадлежит [`DjvuSheet`] и освобождается, как
/// только лист записан. Запись — через [`PdfStream`]: готовые объекты сразу
/// уходят на диск. В памяти на всю книгу остаются номера объектов страниц,
/// оглавление и набор глифов шрифта — килобайты, а не мегабайты.
///
/// Испорченный лист книгу не роняет: он становится пустым, а в примечаниях
/// остаётся, какой и почему.
///
/// ## Параллельно, но в том же порядке
///
/// Дорого на листе одно: раскодировать слои `djvu-rs` и сжать их заново —
/// маску словарём JBIG2 (около 0,4 с на лист), фон в JPEG. Листы друг от
/// друга не зависят, и их готовят несколько потоков ([`prepare_djvu_sheet`]),
/// а пишет один и строго по порядку ([`write_djvu_sheet`]). Номера объектов
/// раздаёт писатель, поэтому файл выходит байт в байт тем же, что и при
/// подготовке по листу подряд (тест
/// `parallel_djvu_conversion_writes_the_same_objects`).
///
/// Память ограничена окном: готовых и готовящихся листов не больше, чем
/// потоков плюс два. Без окна быстрые потоки убегали бы вперёд медленного
/// листа, и вся книга копилась бы в очереди к писателю.
pub fn djvu_to_pdf(input: &Path, output: &Path, options: &DjvuToPdfOptions) -> AppResult<OpOutcome> {
    djvu_to_pdf_watched(input, output, options, &|_, _| {})
}

/// [`djvu_to_pdf`] с ходом работы: сколько листов записано из скольких.
pub fn djvu_to_pdf_watched(
    input: &Path,
    output: &Path,
    options: &DjvuToPdfOptions,
    progress: &(dyn Fn(u32, u32) + Sync),
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let reader = DjvuReader::open(input)?;
    let count = reader.page_count();

    let mut pdf = PdfStream::create(output)?;
    let pages_id = pdf.reserve();
    let mut layer = TextLayerWriter::new(options.text_layer);
    let mut kids: Vec<ObjectId> = Vec::with_capacity(count);
    let mut notes: Vec<String> = Vec::new();
    let mut layered = 0usize;

    progress(0, count as u32);
    each_prepared_sheet(&reader, options, |sheet| {
        let page = write_djvu_sheet(&mut pdf, sheet, pages_id, &mut layer, &mut notes, &mut layered)?;
        kids.push(page);
        progress(kids.len() as u32, count as u32);
        Ok(())
    })?;

    let text_pages = layer.pages;
    layer.finish(&mut pdf, &mut notes)?;
    pdf.write(
        pages_id,
        &Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(kids.len() as i64),
            "Kids" => kids.iter().map(|id| Object::Reference(*id)).collect::<Vec<_>>(),
        }),
    )?;

    let mut catalog = dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    };
    if options.outline {
        if let Some(outline) = write_djvu_outline(&mut pdf, &reader.outline(), &kids)? {
            catalog.set("Outlines", Object::Reference(outline));
        }
    }
    let catalog = pdf.add(&Object::Dictionary(catalog))?;
    let info = pdf.add(&Object::Dictionary(djvu_info(&reader)))?;
    // Отображение файла отпускаем до переименования результата: исходник
    // мог лежать в той же папке, а занятым его держать незачем.
    drop(reader);
    pdf.finish(catalog, Some(info))?;

    let mut outcome = OpOutcome::single(output, count as u32, timer.ms()).note("Преобразовано из DjVu");
    if text_pages > 0 {
        outcome = outcome.note(format!("Текстовый слой перенесён со страниц: {text_pages}"));
    }
    if layered > 0 {
        outcome = outcome.note(format!("Слоями — фон, маска и цвет краски — записано страниц: {layered}"));
    }
    outcome.notes.extend(notes);
    Ok(outcome)
}

/// Лист, у которого всё дорогое уже сделано: слои раскодированы и сжаты,
/// текст прочитан. Остаётся раздать номера объектов и записать.
struct PreparedSheet {
    /// Размер листа, пункты — уже таким, каким его прочтут из файла.
    size: (f32, f32),
    /// Размер в пикселях — масштаб для рамок слов.
    pixels: (u32, u32),
    rotation: u16,
    drawing: Option<SheetDrawing>,
    /// Почему лист остался без картинки.
    failure: Option<String>,
    /// Слова скрытого текста, выровненные по строкам; пусто — слоя нет.
    words: Vec<crate::winocr::RawWord>,
    /// Почему не прочёлся текст.
    text_failure: Option<String>,
}

/// Готовит лист к записи: всё, что можно делать в стороне от писателя.
fn prepare_djvu_sheet(sheet: &DjvuSheet, options: &DjvuToPdfOptions) -> PreparedSheet {
    // Размер — сразу таким, каким его прочтут из файла: он уходит и в
    // `MediaBox`, и в масштаб картинки `cm`, а пишут их разные сериализаторы с
    // разной точностью. Картинка на волосок шире листа растягивалась PDFium на
    // лишний пиксель (см. `pdfstream::as_written`).
    let (page_w, page_h) = sheet.size_points();
    let size = (crate::pdfstream::as_written(page_w), crate::pdfstream::as_written(page_h));
    let (drawing, failure) = match djvu_sheet_image(sheet, options) {
        Ok(drawing) => (drawing, None),
        Err(error) => (None, Some(format!("{error}. Лист оставлен пустым"))),
    };
    let (words, text_failure) = if options.text_layer {
        match sheet.text_words() {
            Ok(words) => (level_lines(words), None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        }
    } else {
        (Vec::new(), None)
    };
    PreparedSheet {
        size,
        pixels: (sheet.width(), sheet.height()),
        rotation: sheet.rotation(),
        drawing,
        failure,
        words,
        text_failure,
    }
}

/// Подаёт писателю подготовленные листы по порядку.
///
/// Готовят их [`djvu_workers`] потоков; лист берётся в работу, только когда
/// в окне есть место, а окно освобождается, когда писатель лист записал.
/// Тот лист, которого писатель ждёт, взят раньше всех лежащих в окне, —
/// значит, место у него есть, и окно не запирает само себя.
///
/// Ошибка чтения листа останавливает сборку, как и прежде: первой
/// по порядку отдаётся та, что случилась раньше по книге.
fn each_prepared_sheet(
    reader: &DjvuReader,
    options: &DjvuToPdfOptions,
    mut write: impl FnMut(PreparedSheet) -> AppResult<()>,
) -> AppResult<()> {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{mpsc, Condvar, Mutex};

    let count = reader.page_count();
    let workers = djvu_workers(options, count);
    if workers <= 1 {
        for index in 0..count {
            let sheet = reader.page(index)?;
            let prepared = prepare_djvu_sheet(&sheet, options);
            // `sheet` уходит здесь — вместе со всем, что для него раскодировано.
            drop(sheet);
            write(prepared)?;
        }
        return Ok(());
    }

    let window = workers + 2;
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let busy = Mutex::new(0usize);
    let freed = Condvar::new();
    let release = || {
        if let Ok(mut taken) = busy.lock() {
            *taken = taken.saturating_sub(1);
        }
        freed.notify_one();
    };

    std::thread::scope(|scope| {
        let (sender, results) = mpsc::channel::<(usize, AppResult<PreparedSheet>)>();
        for _ in 0..workers {
            let sender = sender.clone();
            let (next, stop, busy, freed) = (&next, &stop, &busy, &freed);
            scope.spawn(move || loop {
                {
                    let Ok(mut taken) = busy.lock() else { return };
                    while *taken >= window && !stop.load(Ordering::Relaxed) {
                        taken = match freed.wait(taken) {
                            Ok(guard) => guard,
                            Err(_) => return,
                        };
                    }
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    *taken += 1;
                }
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= count {
                    if let Ok(mut taken) = busy.lock() {
                        *taken = taken.saturating_sub(1);
                    }
                    freed.notify_all();
                    return;
                }
                let prepared = reader.page(index).map(|sheet| prepare_djvu_sheet(&sheet, options));
                if sender.send((index, prepared)).is_err() {
                    return;
                }
            });
        }
        drop(sender);

        let outcome = (|| -> AppResult<()> {
            let mut waiting: BTreeMap<usize, AppResult<PreparedSheet>> = BTreeMap::new();
            let mut expected = 0usize;
            while expected < count {
                let Ok((index, prepared)) = results.recv() else {
                    return Err(AppError::msg("Подготовка листов DjVu оборвалась"));
                };
                waiting.insert(index, prepared);
                while let Some(prepared) = waiting.remove(&expected) {
                    write(prepared?)?;
                    expected += 1;
                    release();
                }
            }
            Ok(())
        })();
        // Сбой — потоки, ждущие места в окне, будятся и выходят.
        stop.store(true, Ordering::Relaxed);
        freed.notify_all();
        outcome
    })
}

/// Записывает подготовленный лист и возвращает номер объекта страницы.
fn write_djvu_sheet(
    pdf: &mut PdfStream,
    sheet: PreparedSheet,
    parent: ObjectId,
    layer: &mut TextLayerWriter,
    notes: &mut Vec<String>,
    layered: &mut usize,
) -> AppResult<ObjectId> {
    let (page_w, page_h) = sheet.size;
    let mut resources = lopdf::Dictionary::new();
    let mut ops: Vec<Operation> = Vec::new();

    notes.extend(sheet.failure);
    if let Some(drawing) = sheet.drawing {
        notes.extend(drawing.recovered);
        if drawing.placements.len() > 1 || drawing.placements.iter().any(|p| p.stencil.is_some() || p.fill.is_some()) {
            *layered += 1;
        }
        let mut xobjects = lopdf::Dictionary::new();
        for (index, placement) in drawing.placements.into_iter().enumerate() {
            let mut image = placement.image;
            if let Some(stencil) = placement.stencil {
                let stencil_id = stencil.write(pdf)?;
                image.stream.dict.set("Mask", Object::Reference(stencil_id));
            }
            let image_id = image.write(pdf)?;
            let name = format!("Im{index}");
            xobjects.set(name.as_bytes().to_vec(), Object::Reference(image_id));

            // Слой привязан к левому верхнему углу листа, а у PDF начало
            // координат внизу: нижний край картинки — на высоте листа минус
            // её собственная высота. Выступ за край срежет `MediaBox`.
            let (width, height) = (page_w * placement.cover.0, page_h * placement.cover.1);
            ops.push(Operation::new("q", vec![]));
            if let Some([r, g, b]) = placement.fill {
                ops.push(Operation::new(
                    "rg",
                    [r, g, b].iter().map(|&c| Object::Real(c as f32 / 255.0)).collect(),
                ));
            }
            ops.extend([
                Operation::new(
                    "cm",
                    vec![
                        Object::Real(width),
                        Object::Real(0.0),
                        Object::Real(0.0),
                        Object::Real(height),
                        Object::Real(0.0),
                        Object::Real(page_h - height),
                    ],
                ),
                Operation::new("Do", vec![Object::Name(name.into_bytes())]),
                Operation::new("Q", vec![]),
            ]);
        }
        resources.set("XObject", xobjects);
    }

    notes.extend(sheet.text_failure);
    if let Some((font_name, font_id, text)) = layer.page(pdf, &sheet.words, sheet.pixels, page_w, page_h, notes) {
        resources.set("Font", dictionary! { font_name => Object::Reference(font_id) });
        ops.extend(text);
    }

    let encoded = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
    let mut content = lopdf::Stream::new(dictionary! {}, encoded);
    content.compress()?;
    let content_id = pdf.add(&Object::Stream(content))?;

    let mut page = dictionary! {
        "Type" => "Page",
        "Parent" => Object::Reference(parent),
        "MediaBox" => Rect::new(0.0, 0.0, page_w, page_h).to_object(),
        "Contents" => Object::Reference(content_id),
        "Resources" => resources,
    };
    // Лист лежит в файле как есть, а поворачивает его просмотрщик: так
    // невидимый текст остаётся на своей картинке без пересчёта рамок.
    if sheet.rotation != 0 {
        page.set("Rotate", Object::Integer(sheet.rotation as i64));
    }
    pdf.add(&Object::Dictionary(page))
}

/// Что ложится на лист, снизу вверх, и что движок при этом пропустил.
struct SheetDrawing {
    placements: Vec<Placement>,
    recovered: Vec<String>,
}

/// Одна картинка на листе.
struct Placement {
    image: PdfImage,
    /// Трафарет (`/Mask`): картинка проступает только там, где в нём краска.
    stencil: Option<PdfImage>,
    /// Цвет заливки, когда `image` сама маска (`/ImageMask`).
    fill: Option<[u8; 3]>,
    /// Какую долю листа накрывает, от левого верхнего угла.
    cover: (f32, f32),
}

impl Placement {
    fn whole(image: PdfImage) -> Placement {
        Placement {
            image,
            stencil: None,
            fill: None,
            cover: (1.0, 1.0),
        }
    }
}

/// Картинка для PDF и, если она сжата JBIG2 со словарём символов, сам
/// словарь — отдельный поток, на который картинка ссылается из
/// `/DecodeParms /JBIG2Globals` (PDF 32000-1, 7.4.7).
struct PdfImage {
    stream: lopdf::Stream,
    globals: Option<Vec<u8>>,
}

impl PdfImage {
    fn plain(stream: lopdf::Stream) -> PdfImage {
        PdfImage { stream, globals: None }
    }

    /// Пишет картинку, а перед ней — её словарь символов.
    ///
    /// Словарь у каждой картинки свой: общий на несколько листов пришлось бы
    /// собирать, держа их маски в памяти разом, а книга пишется по листу.
    fn write(self, pdf: &mut PdfStream) -> AppResult<ObjectId> {
        let mut stream = self.stream;
        if let Some(globals) = self.globals {
            // Арифметический код не ужимается — поток идёт без фильтра.
            let globals_id = pdf.add(&Object::Stream(lopdf::Stream::new(dictionary! {}, globals)))?;
            stream
                .dict
                .set("DecodeParms", dictionary! { "JBIG2Globals" => Object::Reference(globals_id) });
        }
        pdf.add(&Object::Stream(stream))
    }
}

/// Картинки листа для PDF и перечень того, что движок пропустил.
fn djvu_sheet_image(sheet: &DjvuSheet, options: &DjvuToPdfOptions) -> AppResult<Option<SheetDrawing>> {
    let picture = |sheet: &DjvuSheet| -> AppResult<Option<SheetDrawing>> {
        let rendered = sheet.render(options.picture_dpi)?;
        Ok(Some(SheetDrawing {
            placements: vec![Placement::whole(PdfImage::plain(jpeg_image(&rendered.image, options.quality)?))],
            recovered: rendered.recovered,
        }))
    };
    match sheet.kind() {
        SheetKind::Blank => Ok(None),
        // Слоями, если лист так раскладывается; не вышло — целиком, щадящей
        // отрисовкой: она возьмёт то, что уцелело, и скажет, что пропустила.
        SheetKind::Picture => match sheet.layers() {
            Ok(Some(layers)) => Ok(Some(layered_drawing(sheet, layers, options)?)),
            Ok(None) => picture(sheet),
            // Причину теряем только из пути, а не из примечаний: лист с
            // нечитаемой маской иначе молча вышел бы без текста.
            Err(error) => {
                let mut drawing = picture(sheet)?;
                if let Some(drawing) = drawing.as_mut() {
                    drawing.recovered.push(format!("{error}. Лист нарисован целиком"));
                }
                Ok(drawing)
            }
        },
        // Не декодировалась маска — отказ сразу: щадящая отрисовка при сбое
        // JB2 рисует лист без маски, а у штрихового листа кроме неё ничего
        // нет. Вышла бы та же пустая страница, только долгим путём.
        SheetKind::Bilevel => match sheet.mask()? {
            Some(mask) => {
                let mut recovered = Vec::new();
                let image = bilevel_image(sheet, &mask, MaskUse::Picture, &mut recovered);
                Ok(Some(SheetDrawing {
                    placements: vec![Placement::whole(image)],
                    recovered,
                }))
            }
            None => picture(sheet),
        },
    }
}

/// Лист слоями, как он лежит в DjVu (MRC): фон в своём разрешении, поверх —
/// краска по однобитной маске в полном.
///
/// Краска одного цвета — это сама маска как `/ImageMask` с заливкой. Цвет по
/// месту (`FG44`) — мелкая картинка переднего плана с маской в `/Mask`:
/// разрешения у них разные, и PDF это допускает (32000-1, 8.9.6.3). Текст при
/// этом остаётся однобитным и резким, а цвет живёт в картинке, которая в
/// двенадцать раз мельче листа.
fn layered_drawing(sheet: &DjvuSheet, layers: Layers, options: &DjvuToPdfOptions) -> AppResult<SheetDrawing> {
    let (width, height) = (sheet.width() as f32, sheet.height() as f32);
    let cover = |layer: &Layer| {
        (
            (layer.image.width() * layer.reduction) as f32 / width,
            (layer.image.height() * layer.reduction) as f32 / height,
        )
    };
    let mut placements = Vec::with_capacity(2);

    if let Some(background) = layers.background {
        let cover = cover(&background);
        // Предел разрешения для картинок действует и на фон. Обычно он и так
        // втрое ниже листа, но бывают сканы с фоном в полном разрешении.
        let layer_dpi = sheet.dpi() as f32 / background.reduction as f32;
        let scale = options.picture_dpi as f32 / layer_dpi;
        let image = if scale < 1.0 {
            let w = ((background.image.width() as f32 * scale).round() as u32).max(1);
            let h = ((background.image.height() as f32 * scale).round() as u32).max(1);
            background.image.resize_exact(w, h, image::imageops::FilterType::Triangle)
        } else {
            background.image
        };
        placements.push(Placement {
            image: PdfImage::plain(jpeg_image(&image, options.quality)?),
            stencil: None,
            fill: None,
            cover,
        });
    }

    let mut recovered = Vec::new();
    match layers.ink {
        Ink::Solid(colour) => placements.push(Placement {
            image: bilevel_image(sheet, &layers.mask, MaskUse::Stencil, &mut recovered),
            stencil: None,
            fill: Some(colour),
            cover: (1.0, 1.0),
        }),
        // Картинка краски рисуется ровно по листу, а не по своей кратности.
        // Причина в том, как PDF накладывает трафарет: он натягивается на
        // прямоугольник **своей картинки**, а не на страницу. Передний план
        // мельче листа в двенадцать раз, и его прямоугольник из-за округления
        // вверх на доли процента больше листа — вместе с ним растягивалась бы
        // и маска, а это уже заметно: внизу страницы строки уезжали на десяток
        // пикселей. Растяжение самой краски на те же доли процента не видно
        // вовсе: её пиксель и так накрывает дюжину пикселей листа.
        Ink::Image(foreground) => placements.push(Placement {
            image: PdfImage::plain(jpeg_image(&foreground.image, options.quality)?),
            stencil: Some(bilevel_image(sheet, &layers.mask, MaskUse::Stencil, &mut recovered)),
            fill: None,
            cover: (1.0, 1.0),
        }),
    }
    Ok(SheetDrawing { placements, recovered })
}

/// Чем служит однобитная маска в PDF.
#[derive(Clone, Copy)]
enum MaskUse {
    /// Самостоятельная картинка `DeviceGray`: краска чёрная, бумага белая.
    Picture,
    /// Трафарет `/ImageMask`: краска — там, где рисуется, бумага — дыра.
    Stencil,
}

/// Однобитная картинка из маски DjVu: JBIG2, а если он не сложился — CCITT G4
/// или Flate, что короче. Всё без потерь.
///
/// Маска и однобитная картинка PDF упакованы одинаково — строки по границе
/// байта, старший бит первый, — поэтому данные идут как есть. Отличается
/// смысл бита, и здесь фильтры расходятся:
///
/// * **JBIG2** — у маски и у JBIG2 единица одна и та же: краска. Фильтр
///   `JBIG2Decode` сам переворачивает её в смысл `DeviceGray`, где 0 —
///   чёрное (32000-1, 7.4.7), поэтому `/Decode` здесь не нужен. Для трафарета
///   это тоже верно: `/ImageMask` по умолчанию рисует по нулям.
/// * **G4 и Flate** — отдают биты как есть, и 1 для `DeviceGray` — белое.
///   Переворачивает его `/Decode [1 0]`, а у G4 ещё и `BlackIs1`: декодер
///   выдаёт единицы на чёрном, и они проходят через тот же `Decode`, что и у
///   Flate. У трафарета тот же `Decode` означает «рисовать по единицам»: без
///   него краской залило бы бумагу.
///
/// Flate считается всегда: по нему видно, текст это или растрированный
/// полутон. Текст — если маска сжалась хотя бы вчетверо; только тогда
/// пробуются словарь символов JBIG2 и G4. Словарь на полутоне — сотни тысяч
/// «символов» из точек растра, а кодер G4 в `djvu-rs` копит биты в
/// `Vec<bool>`, байт на бит: в 600 dpi это десятки мегабайт разом ради
/// результата, который всё равно длиннее.
///
/// Отказ JBIG2 книгу не останавливает: маска уходит прежним путём, а причина —
/// в примечания. Кодек сам сверяет результат с исходной маской попиксельно,
/// так что отказом кончается и любое расхождение.
fn bilevel_image(sheet: &DjvuSheet, mask: &djvu_rs::Bitmap, usage: MaskUse, notes: &mut Vec<String>) -> PdfImage {
    let mut dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => Object::Integer(mask.width as i64),
        "Height" => Object::Integer(mask.height as i64),
        "BitsPerComponent" => Object::Integer(1),
    };
    match usage {
        MaskUse::Picture => dict.set("ColorSpace", "DeviceGray"),
        MaskUse::Stencil => dict.set("ImageMask", true),
    }

    let flate = {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&mask.data)
            .and_then(|_| encoder.finish())
            .unwrap_or_default()
    };
    let text_like = flate.is_empty() || flate.len() * 4 < mask.data.len();

    match jbig2_mask(mask, text_like) {
        Ok(jbig2) if flate.is_empty() || jbig2.len() <= flate.len() => {
            dict.set("Filter", "JBIG2Decode");
            return PdfImage {
                stream: lopdf::Stream::new(dict, jbig2.data),
                globals: jbig2.globals,
            };
        }
        // Flate короче — так бывает разве что на крошечной маске, где
        // заголовки сегментов JBIG2 дороже самих данных.
        Ok(_) => {}
        Err(error) => notes.push(format!(
            "Страница {}: маска не упаковалась в JBIG2 ({error}) и записана запасным путём",
            sheet.index() + 1
        )),
    }

    dict.set("Decode", vec![Object::Integer(1), Object::Integer(0)]);
    let g4 = text_like
        .then(|| djvu_rs::smmr::encode_g4(mask))
        .filter(|g4| flate.is_empty() || g4.len() <= flate.len());
    if let Some(g4) = g4 {
        dict.set("Filter", "CCITTFaxDecode");
        dict.set(
            "DecodeParms",
            dictionary! {
                "K" => Object::Integer(-1),
                "Columns" => Object::Integer(mask.width as i64),
                "Rows" => Object::Integer(mask.height as i64),
                "BlackIs1" => Object::Boolean(true),
            },
        );
        PdfImage::plain(lopdf::Stream::new(dict, g4))
    } else {
        dict.set("Filter", "FlateDecode");
        PdfImage::plain(lopdf::Stream::new(dict, flate))
    }
}

/// Маска, упакованная JBIG2: поток страницы и, у словаря символов, сам
/// словарь для `/JBIG2Globals`.
struct Jbig2Mask {
    data: Vec<u8>,
    globals: Option<Vec<u8>>,
}

impl Jbig2Mask {
    /// Сколько он займёт в файле вместе со словарём.
    fn len(&self) -> usize {
        self.data.len() + self.globals.as_ref().map_or(0, Vec::len)
    }
}

/// Упаковывает маску JBIG2 без потерь.
///
/// Текст — словарём символов: одинаковые буквы хранятся один раз, похожие —
/// уточнением от образца, и страница раскодируется обратно и сверяется с
/// маской пиксель в пиксель; не сошлось — словаря не будет. Иначе — generic
/// region, контекстным арифметическим кодом по всему листу, с той же сверкой.
///
/// Generic на тексте не считается вовсе, хотя изредка и выходит короче:
/// на корпусе `djvu-rs` выбор «что меньше» выигрывал у одного словаря меньше
/// процента, а стоил ещё одного прохода по каждому листу.
fn jbig2_mask(mask: &djvu_rs::Bitmap, text_like: bool) -> Result<Jbig2Mask, jbig2_codec::Jbig2Error> {
    let rows = jbig2_rows(mask);
    let image = jbig2_codec::Bilevel {
        width: mask.width,
        height: mask.height,
        rows: &rows,
    };
    // Отказ словаря — не ошибка: пустой лист, лимит компонентов или
    // несошедшаяся сверка. Такой лист честно уходит generic region.
    let symbol = text_like
        .then(|| jbig2_codec::encode_pdf_symbol_pages_verified(&[image], Default::default()).ok())
        .flatten()
        .and_then(|document| {
            let page = document.pages.into_iter().next().flatten()?;
            Some(Jbig2Mask {
                data: page.data,
                globals: Some(document.globals),
            })
        });
    match symbol {
        Some(symbol) => Ok(symbol),
        None => jbig2_codec::encode_pdf_generic_verified(image).map(|data| Jbig2Mask { data, globals: None }),
    }
}

/// Строки маски с обнулёнными битами за шириной строки.
///
/// Кодек JBIG2 требует там нулей и иначе отказывает. PDF эти биты не читает,
/// и прежним фильтрам было всё равно, что в них лежит, а `djvu-rs` за нули не
/// ручается. Копия делается, только если мусор действительно есть.
fn jbig2_rows(mask: &djvu_rs::Bitmap) -> std::borrow::Cow<'_, [u8]> {
    use std::borrow::Cow;
    let used = mask.width % 8;
    let stride = mask.row_stride();
    if used == 0 || stride == 0 {
        return Cow::Borrowed(&mask.data);
    }
    let tail = 0xffu8 >> used;
    if mask.data.chunks_exact(stride).all(|row| row[stride - 1] & tail == 0) {
        return Cow::Borrowed(&mask.data);
    }
    let mut rows = mask.data.clone();
    for row in rows.chunks_exact_mut(stride) {
        row[stride - 1] &= !tail;
    }
    Cow::Owned(rows)
}

/// Растр листа в JPEG: полутоновой, если цвета на листе нет.
fn jpeg_image(image: &image::DynamicImage, quality: u8) -> AppResult<lopdf::Stream> {
    let (width, height) = (image.width(), image.height());
    let (bytes, colour, space) = match image {
        image::DynamicImage::ImageLuma8(grey) => (grey.as_raw().as_slice(), image::ExtendedColorType::L8, "DeviceGray"),
        image::DynamicImage::ImageRgb8(rgb) => (rgb.as_raw().as_slice(), image::ExtendedColorType::Rgb8, "DeviceRGB"),
        other => return Err(AppError::msg(format!("Неожиданный формат растра: {:?}", other.color()))),
    };
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality.clamp(25, 100))
        .encode(bytes, width, height, colour)?;
    Ok(lopdf::Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => Object::Integer(width as i64),
            "Height" => Object::Integer(height as i64),
            "ColorSpace" => space,
            "BitsPerComponent" => Object::Integer(8),
            "Filter" => "DCTDecode",
        },
        jpeg,
    ))
}

/// Скрытый текст книги: шрифт один на все страницы, а глифы копятся по мере
/// чтения. Сам шрифт записывается в конце, когда известен весь их набор, —
/// номер для него резервируется на первой же странице с текстом.
struct TextLayerWriter {
    enabled: bool,
    font: Option<TextFont>,
    font_id: Option<ObjectId>,
    /// Сколько страниц получили текст.
    pages: usize,
}

impl TextLayerWriter {
    fn new(enabled: bool) -> TextLayerWriter {
        TextLayerWriter {
            enabled,
            font: None,
            font_id: None,
            pages: 0,
        }
    }

    /// Операторы невидимого текста для листа, имя и номер шрифта. `None` —
    /// слоя нет или шрифт недоступен.
    ///
    /// Слова приходят уже прочитанными и выровненными по строкам
    /// ([`prepare_djvu_sheet`]): здесь только то, что требует общего на всю
    /// книгу шрифта.
    fn page(
        &mut self,
        pdf: &mut PdfStream,
        words: &[crate::winocr::RawWord],
        pixels: (u32, u32),
        page_w: f32,
        page_h: f32,
        notes: &mut Vec<String>,
    ) -> Option<(&'static str, ObjectId, Vec<Operation>)> {
        if !self.enabled || words.is_empty() {
            return None;
        }

        if self.font.is_none() {
            // Письменность — по первой странице с текстом: весь текст книги
            // заранее не виден, а язык у неё обычно один. У Arial иероглифов
            // нет, и китайская книга получила бы слой из одних `.notdef`.
            let sample: String = words.iter().map(|word| word.text.as_str()).collect();
            let mut font = TextFont::load_for(FontFamily::Sans, Writing::of_text(&sample));
            // Какой текст встретится дальше, неизвестно, а страницы уже
            // уходят на диск: кодировку выбираем сразу, с Unicode.
            if !font.require_unicode() {
                notes.push("Текстовый слой не перенесён: в системе не нашлось шрифта с кириллицей".into());
                self.enabled = false;
                return None;
            }
            self.font = Some(font);
            self.font_id = Some(pdf.reserve());
        }
        let font = self.font.as_mut().expect("шрифт поднят выше");

        let words: Vec<ocr::OcrWord> = words.iter().cloned().map(ocr::OcrWord::from).collect();
        for word in &words {
            font.prepare(&word.text);
        }
        let ops = ocr::invisible_text(
            &words,
            font,
            "F0",
            Rect::new(0.0, 0.0, page_w, page_h),
            page_w / pixels.0.max(1) as f32,
            page_h / pixels.1.max(1) as f32,
        );
        self.pages += 1;
        Some(("F0", self.font_id.expect("номер выдан вместе со шрифтом"), ops))
    }

    /// Записывает шрифт — после всех страниц, когда набор глифов полон.
    fn finish(self, pdf: &mut PdfStream, notes: &mut Vec<String>) -> AppResult<()> {
        let (Some(font), Some(id)) = (self.font, self.font_id) else {
            return Ok(());
        };
        let mut scratch = Document::with_version("1.7");
        match font.install(&mut scratch) {
            Ok(root) => pdf.absorb(&scratch, root, id),
            // Номер уже упомянут страницами; `PdfStream::finish` закроет его
            // пустым объектом, и документ останется целым — без слоя.
            Err(error) => {
                notes.push(format!("Текстовый слой не перенесён: {error}"));
                Ok(())
            }
        }
    }
}

/// Выравнивает слова одной строки по её высоте.
///
/// В DjVu рамка слова облегает его буквы: у «мир» она ниже, чем у «Привет»,
/// а у «руку» уходит вниз на хвосты. Невидимый текст ставится на низ рамки и
/// получает кегль по её высоте — и строка рассыпалась бы на слова с разной
/// базовой линией. PDFium при копировании склеивает символы в строки как раз
/// по базовой линии, и такая строка копировалась бы с разрывами. Общая высота
/// строки даёт общую линию и общий кегль.
fn level_lines(mut words: Vec<crate::winocr::RawWord>) -> Vec<crate::winocr::RawWord> {
    let mut extent: std::collections::HashMap<u32, (f32, f32)> = std::collections::HashMap::new();
    for word in &words {
        let entry = extent.entry(word.line).or_insert((f32::MAX, f32::MIN));
        entry.0 = entry.0.min(word.top);
        entry.1 = entry.1.max(word.top + word.height);
    }
    for word in &mut words {
        let (top, bottom) = extent[&word.line];
        word.top = top;
        word.height = bottom - top;
    }
    words
}

/// Оглавление PDF из закладок DjVu. Вложенные разделы свёрнуты.
fn write_djvu_outline(
    pdf: &mut PdfStream,
    entries: &[OutlineEntry],
    kids: &[ObjectId],
) -> AppResult<Option<ObjectId>> {
    if entries.is_empty() {
        return Ok(None);
    }
    let root = pdf.reserve();
    let (first, last) = write_outline_items(pdf, entries, root, kids)?;
    pdf.write(
        root,
        &Object::Dictionary(dictionary! {
            "Type" => "Outlines",
            "First" => Object::Reference(first),
            "Last" => Object::Reference(last),
            "Count" => Object::Integer(entries.len() as i64),
        }),
    )?;
    Ok(Some(root))
}

/// Пишет один уровень оглавления и возвращает крайние пункты.
fn write_outline_items(
    pdf: &mut PdfStream,
    entries: &[OutlineEntry],
    parent: ObjectId,
    kids: &[ObjectId],
) -> AppResult<(ObjectId, ObjectId)> {
    let ids: Vec<ObjectId> = entries.iter().map(|_| pdf.reserve()).collect();
    for (index, entry) in entries.iter().enumerate() {
        let title = if entry.title.is_empty() { "Без названия" } else { entry.title.as_str() };
        let mut item = dictionary! {
            "Title" => pdfdoc::text_string(title),
            "Parent" => Object::Reference(parent),
        };
        if index > 0 {
            item.set("Prev", Object::Reference(ids[index - 1]));
        }
        if index + 1 < ids.len() {
            item.set("Next", Object::Reference(ids[index + 1]));
        }
        if let Some(page) = entry.page.and_then(|page| kids.get(page)) {
            item.set("Dest", vec![Object::Reference(*page), Object::Name(b"Fit".to_vec())]);
        }
        if !entry.children.is_empty() {
            let (first, last) = write_outline_items(pdf, &entry.children, ids[index], kids)?;
            item.set("First", Object::Reference(first));
            item.set("Last", Object::Reference(last));
            // Отрицательный счёт — раздел свёрнут: оглавление книги на сотни
            // пунктов иначе открылось бы простынёй.
            item.set("Count", Object::Integer(-(entry.children.len() as i64)));
        }
        pdf.write(ids[index], &Object::Dictionary(item))?;
    }
    Ok((ids[0], *ids.last().expect("уровень не пустой")))
}

/// Сведения о документе: производитель и то, что нашлось в `METa`.
fn djvu_info(reader: &DjvuReader) -> lopdf::Dictionary {
    let meta = reader.metadata();
    let mut info = dictionary! { "Producer" => pdfdoc::text_string("marinPDF") };
    for (key, value) in [
        ("Title", meta.title),
        ("Author", meta.author),
        ("Subject", meta.subject),
        ("Keywords", meta.keywords),
    ] {
        if let Some(value) = value {
            info.set(key, pdfdoc::text_string(&value));
        }
    }
    info
}

// ---------------------------------------------------------------------------
// Универсальная точка входа
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceKind {
    Pdf,
    Image,
    Office,
    Html,
    Djvu,
    Text,
    /// Книга: FB2, EPUB, MOBI/AZW3, комикс.
    Book,
    Unknown,
}

pub fn classify(path: &Path) -> SourceKind {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" => SourceKind::Pdf,
        "djvu" | "djv" => SourceKind::Djvu,
        "html" | "htm" | "xhtml" | "mhtml" => SourceKind::Html,
        "jpg" | "jpeg" | "png" | "bmp" | "gif" | "tif" | "tiff" | "webp" => SourceKind::Image,
        "txt" | "md" | "log" => SourceKind::Text,
        e if OFFICE_EXTENSIONS.contains(&e) => SourceKind::Office,
        e if crate::book::EXTENSIONS.contains(&e) => SourceKind::Book,
        // Расширение ничего не сказало — смотрим на содержимое: книгу
        // переименовали, и она всё равно книга.
        _ => match crate::book::detect_format(path) {
            Ok(_) => SourceKind::Book,
            Err(_) => SourceKind::Unknown,
        },
    }
}

/// Приводит любой поддерживаемый файл к PDF.
///
/// Возвращает путь к готовому PDF: для исходного PDF — его же, без лишнего
/// копирования. Именно через эту функцию открываются DjVu и офисные файлы:
/// пользователь просто выбирает файл, а конвертация происходит незаметно.
pub fn ensure_pdf(
    input: &Path,
    output_dir: Option<&Path>,
    engine: office::OfficeEngineId,
) -> AppResult<PathBuf> {
    ensure_pdf_watched(input, output_dir, engine, &|_, _| {}).map(|result| result.path)
}

/// Результат приведения файла к PDF.
pub struct Converted {
    /// Путь к готовому PDF.
    pub path: PathBuf,
    /// На что исходный файл ссылался вовне.
    ///
    /// Пусто у всего, кроме книг: в книге встречаются картинки по чужим
    /// адресам, и без согласия человека сеть мы не трогаем.
    pub external: Vec<crate::book::external::External>,
    /// Замечания к разбору: что пришлось починить или потерять.
    ///
    /// Пусто у всего, кроме книг: разбор книги идёт с оговорками, и человек
    /// должен знать о них.
    pub notes: Vec<String>,
}

/// [`ensure_pdf`] с ходом работы — для DjVu, где листов бывают сотни, и
/// открытие книги иначе выглядело бы зависшим значком.
pub fn ensure_pdf_watched(
    input: &Path,
    output_dir: Option<&Path>,
    engine: office::OfficeEngineId,
    progress: &(dyn Fn(u32, u32) + Sync),
) -> AppResult<Converted> {
    if classify(input) == SourceKind::Pdf {
        return Ok(Converted {
            path: input.to_path_buf(),
            external: Vec::new(),
            notes: Vec::new(),
        });
    }

    let dir = match output_dir {
        Some(d) => d.to_path_buf(),
        None => util::scratch_dir("converted")?,
    };
    std::fs::create_dir_all(&dir)?;
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".into());
    let output = util::unique_path(&dir, &stem, "pdf");

    let mut external = Vec::new();
    let mut notes = Vec::new();
    match classify(input) {
        SourceKind::Djvu => {
            djvu_to_pdf_watched(input, &output, &DjvuToPdfOptions::default(), progress)?;
        }
        SourceKind::Office => {
            office_to_pdf(input, &output, engine)?;
        }
        SourceKind::Html => {
            html_to_pdf(&util::path_str(input), &HtmlToPdfOptions::default(), &output)?;
        }
        SourceKind::Image => {
            images_to_pdf(
                &[util::path_str(input)],
                &ImagesToPdfOptions::default(),
                &output,
            )?;
        }
        SourceKind::Text => {
            let text = std::fs::read_to_string(input)
                .or_else(|_| std::fs::read(input).map(|b| String::from_utf8_lossy(&b).to_string()))?;
            text_to_pdf(&text, &TextToPdfOptions::default(), &output)?;
        }
        SourceKind::Book => {
            let book = crate::book::to_pdf_watched(input, &output, progress)?;
            external = book.external;
            notes = book.notes;
        }
        SourceKind::Pdf => unreachable!("обработано выше"),
        SourceKind::Unknown => {
            return Err(AppError::msg(format!(
                "Формат «{}» не поддерживается",
                input
                    .extension()
                    .map(|e| e.to_string_lossy().to_string())
                    .unwrap_or_else(|| "без расширения".into())
            )));
        }
    }

    Ok(Converted {
        path: output,
        external,
        notes,
    })
}
