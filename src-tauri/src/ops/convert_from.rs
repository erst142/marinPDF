//! Конвертация **из** PDF: изображения, Word, Excel, PowerPoint, Markdown,
//! обычный текст и подготовка PDF/A.
//!
//! ## Почему офисные форматы собираются вручную
//!
//! `.docx`, `.xlsx` и `.pptx` — это zip-архивы с XML внутри (стандарт OOXML).
//! Собрать их можно напрямую, и это лучше, чем гнать документ через
//! LibreOffice: конвертер LibreOffice восстанавливает вёрстку PDF текстовыми
//! рамками с абсолютными координатами, и полученный файл невозможно
//! редактировать — каждая строка живёт в отдельном блоке.
//!
//! Здесь текст собирается в нормальные абзацы, таблицы — в настоящие ячейки
//! Excel, а страницы для презентации — в слайды. Такой файл открывается и
//! правится как обычный документ.
//!
//! Каждый формат получает подход по своей природе:
//!
//! * **Word** — поток абзацев с разрывами страниц. Заголовки распознаются по
//!   кеглю относительно основного текста.
//! * **Excel** — данные берутся не из «плоского» текста, а из распознавателя
//!   таблиц: каждая найденная таблица становится отдельным листом с ячейками.
//! * **PowerPoint** — каждая страница превращается в изображение слайда, размер
//!   слайда подгоняется под пропорции страницы.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{AppError, AppResult};
use crate::icc;
use crate::ops::info::{self, TextLine};
use crate::ops::links;
use crate::ops::markdown;
use crate::ops::tables::{self, TableOptions};
use crate::ops::{progress, OpOutcome, SourceRef, Timer};
use crate::pdfdoc;
use crate::pdfium_engine;
use crate::util;

// ---------------------------------------------------------------------------
// Общие помощники OOXML
// ---------------------------------------------------------------------------

/// Экранирует символы, недопустимые в XML-тексте.
fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 запрещает управляющие символы; PDF их иногда приносит.
            c if (c as u32) < 0x20 && c != '\t' && c != '\n' && c != '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

struct OoxmlPackage {
    zip: ZipWriter<std::fs::File>,
    options: SimpleFileOptions,
}

impl OoxmlPackage {
    fn create(path: &Path) -> AppResult<OoxmlPackage> {
        let file = std::fs::File::create(path)?;
        Ok(OoxmlPackage {
            zip: ZipWriter::new(file),
            options: SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        })
    }

    fn add(&mut self, name: &str, content: &str) -> AppResult<()> {
        self.zip.start_file(name, self.options)?;
        self.zip.write_all(content.as_bytes())?;
        Ok(())
    }

    fn add_binary(&mut self, name: &str, content: &[u8]) -> AppResult<()> {
        // Картинки уже сжаты — второй проход дефлейта только тратит время.
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        self.zip.start_file(name, stored)?;
        self.zip.write_all(content)?;
        Ok(())
    }

    fn finish(self) -> AppResult<()> {
        self.zip.finish()?;
        Ok(())
    }
}

/// Единица длины OOXML: 914 400 на дюйм, то есть 12 700 на типографский пункт.
fn emu(points: f32) -> i64 {
    (points as f64 * 12_700.0).round() as i64
}

// ---------------------------------------------------------------------------
// PDF → изображения
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
    Tiff,
}

impl ImageFormat {
    fn extension(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
            ImageFormat::Tiff => "tif",
        }
    }
    fn to_image(self) -> image::ImageFormat {
        match self {
            ImageFormat::Png => image::ImageFormat::Png,
            ImageFormat::Jpeg => image::ImageFormat::Jpeg,
            ImageFormat::Webp => image::ImageFormat::WebP,
            ImageFormat::Tiff => image::ImageFormat::Tiff,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToImagesOptions {
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default)]
    pub format: ImageFormat,
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    /// Качество JPEG/WebP, 1…100.
    #[serde(default = "default_quality")]
    pub quality: u8,
    /// Перевести в оттенки серого.
    #[serde(default)]
    pub grayscale: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for ToImagesOptions {
    fn default() -> Self {
        ToImagesOptions {
            pages: Default::default(),
            format: Default::default(),
            dpi: default_dpi(),
            quality: default_quality(),
            grayscale: Default::default(),
        }
    }
}

fn default_dpi() -> u32 {
    150
}
fn default_quality() -> u8 {
    88
}

pub fn to_images(
    source: &SourceRef,
    options: &ToImagesOptions,
    output_dir: Option<&Path>,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let input = source.as_path();
    let doc = pdfium_engine::open(&input, source.password())?;
    let total = doc.pages().len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let dir = match output_dir {
        Some(d) => d.to_path_buf(),
        None => input.parent().unwrap_or_else(|| Path::new(".")).to_path_buf(),
    };
    std::fs::create_dir_all(&dir)?;
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "page".into());

    // Ширина номера подбирается под общее число страниц, чтобы файлы
    // сортировались в проводнике в правильном порядке.
    let width = total.to_string().len();

    let mut outputs = Vec::with_capacity(targets.len());
    for number in &targets {
        // Документ уже открыт выше — переиспользуем его дескриптор.
        let page = doc.pages().get((*number - 1) as i32)?;
        let mut image = info::render_page_image(&page, options.dpi)?;
        if options.grayscale {
            image = image::DynamicImage::ImageLuma8(image.to_luma8());
        }

        let path = util::unique_path(
            &dir,
            &format!("{stem}_{:0width$}", number, width = width),
            options.format.extension(),
        );

        match options.format {
            ImageFormat::Jpeg => {
                let rgb = image.to_rgb8();
                util::write_via_temp(&path, |temp| {
                    let file = std::fs::File::create(temp)?;
                    let mut writer = std::io::BufWriter::new(file);
                    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                        &mut writer,
                        options.quality.clamp(1, 100),
                    );
                    encoder.encode(
                        rgb.as_raw(),
                        rgb.width(),
                        rgb.height(),
                        image::ExtendedColorType::Rgb8,
                    )?;
                    writer.flush()?;
                    Ok(())
                })?;
            }
            other => {
                util::write_via_temp(&path, |temp| {
                    image.save_with_format(temp, other.to_image())?;
                    Ok(())
                })?;
            }
        }
        outputs.push(path);
    }

    Ok(OpOutcome::many(&outputs, targets.len() as u32, timer.ms())
        .note(format!("Сохранено изображений: {}", outputs.len())))
}

// ---------------------------------------------------------------------------
// PDF → текст и Markdown
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToTextOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Ставить между страницами разделитель.
    #[serde(default = "yes")]
    pub page_separators: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for ToTextOptions {
    fn default() -> Self {
        ToTextOptions {
            pages: Default::default(),
            page_separators: yes(),
        }
    }
}

fn yes() -> bool {
    true
}

pub fn to_text(source: &SourceRef, options: &ToTextOptions, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let input = source.as_path();
    let doc = pdfium_engine::open(&input, source.password())?;
    let total = doc.pages().len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let mut out = String::new();
    for number in &targets {
        let page = doc.pages().get((*number - 1) as i32)?;
        if options.page_separators && !out.is_empty() {
            out.push_str(&format!("\n\n--- Страница {number} ---\n\n"));
        }
        for line in info::page_text_lines(&page)? {
            out.push_str(&line.text());
            out.push('\n');
        }
    }

    std::fs::write(output, out.as_bytes())?;
    Ok(OpOutcome::single(output, targets.len() as u32, timer.ms()))
}

/// Оценивает основной кегль документа: медиана по всем строкам.
///
/// Медиана, а не среднее, потому что одна страница с крупным титулом сдвинула
/// бы среднее и «съела» распознавание заголовков во всём остальном тексте.
/// Формула общая с Markdown-экспортом: иначе один и тот же документ получал бы
/// разные заголовки в разных форматах.
fn body_font_size(pages: &[Vec<TextLine>]) -> f32 {
    let sizes: Vec<f32> = pages
        .iter()
        .flat_map(|lines| lines.iter().flat_map(|l| l.words.iter().map(|w| w.font_size)))
        .collect();
    markdown::body_font_size_of(&sizes)
}

/// Недописанный файл: убирается, если операцию остановили до конца.
struct PartialFile<'a> {
    path: &'a Path,
    armed: bool,
}

impl Drop for PartialFile<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

/// Разбор страниц с отменой и ходом работы: флаг проверяется на границе
/// страницы.
fn collect_pages_watched(
    source: &SourceRef,
    pages: &Option<String>,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<Vec<Vec<TextLine>>> {
    watch.check()?;
    let doc = pdfium_engine::open(&source.as_path(), source.password())?;
    let total = doc.pages().len() as u32;
    let spec = pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    let mut out = Vec::with_capacity(targets.len());
    let mut done = 0u32;
    let total_targets = targets.len() as u32;
    for number in targets {
        watch.check()?;
        let page = doc.pages().get((number - 1) as i32)?;
        out.push(info::page_text_lines(&page)?);
        done += 1;
        progress::page(done, total_targets, number);
    }
    Ok(out)
}

/// Экспорт в Markdown: заголовки, абзацы, списки, ссылки и таблицы.
///
/// Разбор страницы — тот же, что у инструмента «Извлечь таблицы», поэтому
/// таблица попадает в Markdown такой же, какой человек увидел бы на листе.
/// Ссылка на страницу этого же документа становится якорем, на внешний адрес —
/// обычной ссылкой.
pub fn to_markdown(
    source: &SourceRef,
    pages: &Option<String>,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let doc = pdfium_engine::open(&source.as_path(), source.password())?;
    let total = doc.pages().len() as u32;
    let spec = pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;

    // Настройки разбора таблиц — те же, что у инструмента «Извлечь таблицы»:
    // минимумы в «Авто» подбираются по странице сами.
    let table_options = TableOptions::default();

    let mut content: Vec<markdown::PageContent> = Vec::with_capacity(targets.len());
    for number in targets {
        let page = doc.pages().get((number - 1) as i32)?;
        // Начертание нужно только тут: ради него движок опрашивает шрифт
        // каждого знака, а остальным инструментам это ни к чему.
        let lines = info::page_text_lines_with_style(&page)?;
        let link_boxes = links::page_link_targets(&doc, &page, &lines)
            .into_iter()
            .map(|(rect, target)| markdown::PageLink { rect, target })
            .collect();
        let found = tables::extract_page(number, &page, &lines, &table_options);
        content.push(markdown::PageContent {
            number,
            lines,
            links: link_boxes,
            tables: found,
        });
    }

    let text = markdown::render_document(&content);
    std::fs::write(output, text.as_bytes())?;
    Ok(OpOutcome::single(output, content.len() as u32, timer.ms()))
}

// ---------------------------------------------------------------------------
// PDF → Word
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToDocxOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Распознавать заголовки по кеглю и размечать их стилями Word.
    #[serde(default = "yes")]
    pub detect_headings: bool,
    /// Склеивать перенесённые строки в абзацы. Выключите, если важно сохранить
    /// разбиение исходника построчно.
    #[serde(default = "yes")]
    pub merge_lines: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for ToDocxOptions {
    fn default() -> Self {
        ToDocxOptions {
            pages: Default::default(),
            detect_headings: yes(),
            merge_lines: yes(),
        }
    }
}

pub fn to_docx(source: &SourceRef, options: &ToDocxOptions, output: &Path) -> AppResult<OpOutcome> {
    to_docx_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`to_docx`] с отменой и ходом работы: флаг проверяется на границе страницы.
///
/// Остановленная операция не оставляет выходного файла: пакет OOXML создаётся
/// только после последней проверки.
pub fn to_docx_watched(
    source: &SourceRef,
    options: &ToDocxOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    watch.check()?;
    let collected = collect_pages_watched(source, &options.pages, watch)?;
    let body = body_font_size(&collected);

    let mut paragraphs = String::new();
    let mut push_paragraph = |text: &str, style: Option<&str>, size: f32, page_break: bool| {
        if text.trim().is_empty() && !page_break {
            return;
        }
        paragraphs.push_str("<w:p>");
        paragraphs.push_str("<w:pPr>");
        if let Some(style) = style {
            paragraphs.push_str(&format!("<w:pStyle w:val=\"{style}\"/>"));
        }
        // Кегль в OOXML измеряется в половинах пункта.
        paragraphs.push_str(&format!(
            "<w:rPr><w:sz w:val=\"{}\"/><w:szCs w:val=\"{}\"/></w:rPr>",
            (size * 2.0).round() as i32,
            (size * 2.0).round() as i32
        ));
        paragraphs.push_str("</w:pPr>");
        if page_break {
            paragraphs.push_str("<w:r><w:br w:type=\"page\"/></w:r>");
        }
        if !text.trim().is_empty() {
            paragraphs.push_str(&format!(
                "<w:r><w:rPr><w:sz w:val=\"{}\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>",
                (size * 2.0).round() as i32,
                xml_escape(text.trim())
            ));
        }
        paragraphs.push_str("</w:p>");
    };

    for (index, lines) in collected.iter().enumerate() {
        let mut pending_break = index > 0;
        let mut buffer = String::new();
        let mut buffer_size = body;

        for line in lines {
            let text = line.text();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let size = markdown::line_font_size(line);
            let level = if options.detect_headings {
                markdown::heading_level(size, body)
            } else {
                None
            };

            if let Some(level) = level {
                if !buffer.is_empty() {
                    push_paragraph(&buffer, None, buffer_size, pending_break);
                    pending_break = false;
                    buffer.clear();
                }
                push_paragraph(trimmed, Some(&format!("Heading{level}")), size, pending_break);
                pending_break = false;
                continue;
            }

            if options.merge_lines {
                if let Some(stripped) = buffer.strip_suffix('-') {
                    buffer = stripped.to_string();
                    buffer.push_str(trimmed);
                } else {
                    if !buffer.is_empty() {
                        buffer.push(' ');
                    }
                    buffer.push_str(trimmed);
                }
                buffer_size = size;
                if trimmed.ends_with(['.', '!', '?', ':']) && trimmed.len() > 40 {
                    push_paragraph(&buffer, None, buffer_size, pending_break);
                    pending_break = false;
                    buffer.clear();
                }
            } else {
                push_paragraph(trimmed, None, size, pending_break);
                pending_break = false;
            }
        }

        if !buffer.trim().is_empty() {
            push_paragraph(&buffer, None, buffer_size, pending_break);
        } else if pending_break {
            push_paragraph("", None, body, true);
        }
    }

    let document = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>{paragraphs}<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1134" w:right="850" w:bottom="1134" w:left="1701" w:header="708" w:footer="708" w:gutter="0"/></w:sectPr></w:body>
</w:document>"#
    );

    watch.check()?;
    let mut package = OoxmlPackage::create(output)?;
    package.add(
        "[Content_Types].xml",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
</Types>"#,
    )?;
    package.add(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
    )?;
    package.add(
        "word/_rels/document.xml.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
    )?;
    package.add("word/styles.xml", &docx_styles())?;
    package.add("word/document.xml", &document)?;
    package.finish()?;

    Ok(OpOutcome::single(output, collected.len() as u32, timer.ms())
        .note("Текст собран в редактируемые абзацы Word"))
}

fn docx_styles() -> String {
    let mut styles = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:cs="Calibri"/><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#,
    );
    for (level, size) in [(1u8, 32u32), (2, 26), (3, 24)] {
        styles.push_str(&format!(
            r#"<w:style w:type="paragraph" w:styleId="Heading{level}"><w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:pPr><w:outlineLvl w:val="{}"/><w:spacing w:before="240" w:after="120"/></w:pPr><w:rPr><w:b/><w:sz w:val="{size}"/></w:rPr></w:style>"#,
            level - 1
        ));
    }
    styles.push_str("</w:styles>");
    styles
}

// ---------------------------------------------------------------------------
// PDF → Excel
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToXlsxOptions {
    #[serde(default)]
    pub pages: Option<String>,
    /// Если таблиц не найдено — выгрузить хотя бы текст построчно.
    #[serde(default = "yes")]
    pub fallback_to_text: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for ToXlsxOptions {
    fn default() -> Self {
        ToXlsxOptions {
            pages: Default::default(),
            fallback_to_text: yes(),
        }
    }
}

/// Имя ячейки Excel по индексам: `(0, 0)` → `A1`.
fn cell_ref(row: usize, column: usize) -> String {
    let mut name = String::new();
    let mut n = column + 1;
    while n > 0 {
        let rem = (n - 1) % 26;
        name.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    format!("{name}{}", row + 1)
}

fn xlsx_sheet(rows: &[Vec<String>], numeric: Option<&[Vec<Option<f64>>]>) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );

    for (r, row) in rows.iter().enumerate() {
        xml.push_str(&format!("<row r=\"{}\">", r + 1));
        for (c, value) in row.iter().enumerate() {
            if value.trim().is_empty() {
                continue;
            }
            let reference = cell_ref(r, c);
            // Числа пишем числами, а не текстом: иначе Excel не даст считать
            // по ним формулы и покажет зелёные уголки «число как текст».
            let as_number = numeric
                .and_then(|matrix| matrix.get(r.wrapping_sub(1)))
                .and_then(|line| line.get(c))
                .copied()
                .flatten();
            match as_number {
                Some(number) if number.is_finite() => {
                    xml.push_str(&format!("<c r=\"{reference}\"><v>{number}</v></c>"));
                }
                _ => {
                    xml.push_str(&format!(
                        "<c r=\"{reference}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                        xml_escape(value)
                    ));
                }
            }
        }
        xml.push_str("</row>");
    }

    xml.push_str("</sheetData></worksheet>");
    xml
}

pub fn to_xlsx(source: &SourceRef, options: &ToXlsxOptions, output: &Path) -> AppResult<OpOutcome> {
    to_xlsx_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`to_xlsx`] с отменой и ходом работы: флаг проверяется на границе страницы,
/// пока таблицы только ищутся.
pub fn to_xlsx_watched(
    source: &SourceRef,
    options: &ToXlsxOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    watch.check()?;

    let table_options = TableOptions {
        pages: options.pages.clone(),
        ..Default::default()
    };
    let found = tables::extract_watched(source, &table_options, watch)?;

    // Каждый лист — это (имя, строки, необязательная числовая матрица).
    let mut sheets: Vec<(String, Vec<Vec<String>>, Option<Vec<Vec<Option<f64>>>>)> = Vec::new();

    for (index, table) in found.iter().enumerate() {
        let mut rows = Vec::with_capacity(table.rows.len() + 1);
        rows.push(table.headers.clone());
        rows.extend(table.rows.clone());
        sheets.push((
            format!("Таблица {} (стр. {})", index + 1, table.page),
            rows,
            Some(table.numeric.clone()),
        ));
    }

    if sheets.is_empty() {
        if !options.fallback_to_text {
            return Err(AppError::msg("Таблиц в документе не найдено"));
        }
        let collected = collect_pages_watched(source, &options.pages, watch)?;
        let rows: Vec<Vec<String>> = collected
            .iter()
            .enumerate()
            .flat_map(|(page, lines)| {
                lines.iter().map(move |line| {
                    vec![format!("{}", page + 1), line.text()]
                })
            })
            .collect();
        if rows.is_empty() {
            return Err(AppError::msg("В документе нет извлекаемого текста"));
        }
        let mut with_header = vec![vec!["Страница".to_string(), "Текст".to_string()]];
        with_header.extend(rows);
        sheets.push(("Текст".into(), with_header, None));
    }

    watch.check()?;
    let mut package = OoxmlPackage::create(output)?;

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
    );
    let mut workbook_sheets = String::new();
    let mut workbook_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );

    for (index, (name, rows, numeric)) in sheets.iter().enumerate() {
        let n = index + 1;
        let part = format!("xl/worksheets/sheet{n}.xml");
        package.add(&part, &xlsx_sheet(rows, numeric.as_deref()))?;
        content_types.push_str(&format!(
            r#"<Override PartName="/{part}" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
        // Excel не принимает имена листов длиннее 31 символа и с рядом знаков.
        let safe: String = name
            .chars()
            .filter(|c| !matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':'))
            .take(31)
            .collect();
        workbook_sheets.push_str(&format!(
            r#"<sheet name="{}" sheetId="{n}" r:id="rId{n}"/>"#,
            xml_escape(&safe)
        ));
        workbook_rels.push_str(&format!(
            r#"<Relationship Id="rId{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        ));
    }

    content_types.push_str("</Types>");
    workbook_rels.push_str("</Relationships>");

    package.add("[Content_Types].xml", &content_types)?;
    package.add(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#,
    )?;
    package.add(
        "xl/workbook.xml",
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{workbook_sheets}</sheets></workbook>"#
        ),
    )?;
    package.add("xl/_rels/workbook.xml.rels", &workbook_rels)?;
    package.finish()?;

    Ok(OpOutcome::single(output, sheets.len() as u32, timer.ms()).note(format!(
        "Листов: {} (распознанных таблиц: {})",
        sheets.len(),
        found.len()
    )))
}

// ---------------------------------------------------------------------------
// PDF → PowerPoint
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToPptxOptions {
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default = "default_slide_dpi")]
    pub dpi: u32,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for ToPptxOptions {
    fn default() -> Self {
        ToPptxOptions {
            pages: Default::default(),
            dpi: default_slide_dpi(),
        }
    }
}

fn default_slide_dpi() -> u32 {
    130
}

pub fn to_pptx(source: &SourceRef, options: &ToPptxOptions, output: &Path) -> AppResult<OpOutcome> {
    to_pptx_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`to_pptx`] с отменой и ходом работы: флаг проверяется на границе страницы.
///
/// Пакет OOXML пишется постепенно, поэтому при остановке недописанный файл
/// убирается.
pub fn to_pptx_watched(
    source: &SourceRef,
    options: &ToPptxOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    watch.check()?;
    let input = source.as_path();
    let doc = pdfium_engine::open(&input, source.password())?;
    let total = doc.pages().len() as u32;
    let spec = options.pages.clone().unwrap_or_default();
    let targets = util::parse_page_ranges(&spec, total)?;
    if targets.is_empty() {
        return Err(AppError::msg("Не выбрано ни одной страницы"));
    }

    // Размер слайда берём с первой страницы: презентация из документа A4
    // должна остаться A4, а не растянуться в 16:9 с полями.
    let (slide_w, slide_h) = {
        let first = doc.pages().get((targets[0] - 1) as i32)?;
        (emu(first.width().value), emu(first.height().value))
    };

    let mut package = OoxmlPackage::create(output)?;
    let mut partial = PartialFile {
        path: output,
        armed: true,
    };

    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Default Extension="png" ContentType="image/png"/>
<Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/>
<Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/>
<Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/>
<Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/>"#,
    );
    let mut slide_list = String::new();
    let mut presentation_rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdMaster" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/>
<Relationship Id="rIdTheme" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/>"#,
    );

    let total_targets = targets.len() as u32;
    for (index, number) in targets.iter().enumerate() {
        watch.check()?;
        let n = index + 1;
        let page = doc.pages().get((*number - 1) as i32)?;
        let image = info::render_page_image(&page, options.dpi)?;
        drop(page);
        let mut buffer: Vec<u8> = Vec::new();
        image.write_to(
            &mut std::io::Cursor::new(&mut buffer),
            image::ImageFormat::Png,
        )?;
        package.add_binary(&format!("ppt/media/image{n}.png"), &buffer)?;

        package.add(
            &format!("ppt/slides/slide{n}.xml"),
            &pptx_slide(slide_w, slide_h, *number),
        )?;
        package.add(
            &format!("ppt/slides/_rels/slide{n}.xml.rels"),
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdLayout" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
<Relationship Id="rIdImage" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/image{n}.png"/>
</Relationships>"#
            ),
        )?;

        content_types.push_str(&format!(
            r#"<Override PartName="/ppt/slides/slide{n}.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/>"#
        ));
        slide_list.push_str(&format!(r#"<p:sldId id="{}" r:id="rIdSlide{n}"/>"#, 255 + n));
        presentation_rels.push_str(&format!(
            r#"<Relationship Id="rIdSlide{n}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide{n}.xml"/>"#
        ));
        progress::page(index as u32 + 1, total_targets, *number);
    }

    content_types.push_str("</Types>");
    presentation_rels.push_str("</Relationships>");

    package.add("[Content_Types].xml", &content_types)?;
    package.add(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/>
</Relationships>"#,
    )?;
    package.add(
        "ppt/presentation.xml",
        &format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rIdMaster"/></p:sldMasterIdLst>
<p:sldIdLst>{slide_list}</p:sldIdLst>
<p:sldSz cx="{slide_w}" cy="{slide_h}"/><p:notesSz cx="{slide_h}" cy="{slide_w}"/>
</p:presentation>"#
        ),
    )?;
    package.add("ppt/_rels/presentation.xml.rels", &presentation_rels)?;
    package.add("ppt/slideMasters/slideMaster1.xml", PPTX_MASTER)?;
    package.add(
        "ppt/slideMasters/_rels/slideMaster1.xml.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdLayout" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/>
<Relationship Id="rIdTheme" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/>
</Relationships>"#,
    )?;
    package.add("ppt/slideLayouts/slideLayout1.xml", PPTX_LAYOUT)?;
    package.add(
        "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rIdMaster" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/>
</Relationships>"#,
    )?;
    package.add("ppt/theme/theme1.xml", PPTX_THEME)?;
    watch.check()?;
    package.finish()?;
    partial.armed = false;

    Ok(OpOutcome::single(output, targets.len() as u32, timer.ms())
        .note(format!("Слайдов: {}", targets.len())))
}

fn pptx_slide(width: i64, height: i64, page: u32) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cSld><p:spTree>
<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>
<p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{width}" cy="{height}"/><a:chOff x="0" y="0"/><a:chExt cx="{width}" cy="{height}"/></a:xfrm></p:grpSpPr>
<p:pic>
<p:nvPicPr><p:cNvPr id="2" name="Страница {page}"/><p:cNvPicPr><a:picLocks noChangeAspect="1"/></p:cNvPicPr><p:nvPr/></p:nvPicPr>
<p:blipFill><a:blip r:embed="rIdImage"/><a:stretch><a:fillRect/></a:stretch></p:blipFill>
<p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{width}" cy="{height}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>
</p:pic>
</p:spTree></p:cSld><p:clrMapOvr><a:overrideClrMapping bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/></p:clrMapOvr>
</p:sld>"#
    )
}

const PPTX_MASTER: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main">
<p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>
<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>
<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rIdLayout"/></p:sldLayoutIdLst>
</p:sldMaster>"#;

const PPTX_LAYOUT: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank" preserve="1">
<p:cSld name="Пустой слайд"><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld>
<p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr>
</p:sldLayout>"#;

const PPTX_THEME: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="marinPDF">
<a:themeElements>
<a:clrScheme name="marinPDF"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="1F1F1F"/></a:dk2><a:lt2><a:srgbClr val="EEEEEE"/></a:lt2><a:accent1><a:srgbClr val="2563EB"/></a:accent1><a:accent2><a:srgbClr val="0EA5E9"/></a:accent2><a:accent3><a:srgbClr val="10B981"/></a:accent3><a:accent4><a:srgbClr val="F59E0B"/></a:accent4><a:accent5><a:srgbClr val="EF4444"/></a:accent5><a:accent6><a:srgbClr val="8B5CF6"/></a:accent6><a:hlink><a:srgbClr val="2563EB"/></a:hlink><a:folHlink><a:srgbClr val="7C3AED"/></a:folHlink></a:clrScheme>
<a:fontScheme name="marinPDF"><a:majorFont><a:latin typeface="Calibri Light"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme>
<a:fmtScheme name="marinPDF">
<a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst>
<a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst>
<a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst>
<a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst>
</a:fmtScheme>
</a:themeElements>
</a:theme>"#;

// ---------------------------------------------------------------------------
// PDF → PDF/A
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PdfaReport {
    pub outcome: OpOutcome,
    /// Что было приведено в соответствие.
    pub applied: Vec<String>,
    /// Чего проверка гарантировать не может — показывается пользователю честно.
    pub warnings: Vec<String>,
}

/// Приводит документ к структуре PDF/A-2b.
///
/// Что делается:
///
/// * встраивается описание целевого цветового пространства (`/OutputIntent`)
///   с настоящим ICC-профилем sRGB — без него файл не проходит проверку;
/// * добавляются метаданные XMP с признаком уровня соответствия;
/// * снимается шифрование (в PDF/A оно запрещено);
/// * убираются встроенные файлы и активное содержимое, которых стандарт не
///   допускает.
///
/// Чего эта функция **не** делает и о чём честно предупреждает: она не может
/// встроить шрифты, которых нет в исходном файле. Если документ ссылается на
/// системный шрифт, полное соответствие PDF/A недостижимо без повторного
/// набора текста — об этом сообщается в `warnings`.
pub fn to_pdfa(source: &SourceRef, output: &Path) -> AppResult<PdfaReport> {
    use lopdf::{dictionary, Object, Stream};

    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let mut applied = Vec::new();
    let mut warnings = Vec::new();

    pdfdoc::strip_protection(&mut doc);
    applied.push("Шифрование снято (в PDF/A не допускается)".into());

    // --- Описание выходного цветового пространства ---
    let profile = icc::srgb_profile();
    let profile_len = profile.len() as i64;
    let mut profile_stream = Stream::new(
        dictionary! {
            "N" => Object::Integer(3),
            "Length" => Object::Integer(profile_len),
        },
        profile,
    );
    let _ = profile_stream.compress();
    let profile_id = doc.add_object(profile_stream);

    let intent_id = doc.add_object(dictionary! {
        "Type" => "OutputIntent",
        "S" => "GTS_PDFA1",
        "OutputConditionIdentifier" => Object::string_literal("sRGB IEC61966-2.1"),
        "Info" => Object::string_literal("sRGB IEC61966-2.1"),
        "RegistryName" => Object::string_literal("http://www.color.org"),
        "DestOutputProfile" => Object::Reference(profile_id),
    });
    applied.push("Добавлен профиль вывода sRGB (OutputIntent)".into());

    // --- Метаданные XMP ---
    // Заголовок берём из уже открытого документа. Отдельный вызов
    // `document_info` стоил ещё одного разбора файла — и полного обхода
    // страниц ради одного поля.
    let title = pdfdoc::info_dict(&doc)
        .get(b"Title")
        .ok()
        .and_then(|value| {
            lopdf::decode_text_string(value)
                .ok()
                .or_else(|| value.as_str().ok().map(|bytes| String::from_utf8_lossy(bytes).to_string()))
        })
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .unwrap_or_default();
    let xmp = build_xmp(&title);
    let xmp_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Metadata",
            "Subtype" => "XML",
        },
        xmp.into_bytes(),
    ));
    applied.push("Добавлены метаданные XMP с признаком PDF/A-2b".into());

    {
        let catalog = doc.catalog_mut()?;
        catalog.set("OutputIntents", Object::Array(vec![Object::Reference(intent_id)]));
        catalog.set("Metadata", Object::Reference(xmp_id));
        // `/AA` — каждый сам по себе: через `||` второй не снимался, если был
        // первый. `/OpenAction` снимает обход активного содержимого ниже.
        if catalog.remove(b"AA").is_some() {
            applied.push("Удалены дополнительные действия документа (/AA)".into());
        }
    }
    // `/Names` целиком не снимаем: там же именованные назначения, на которых
    // держатся ссылки и закладки (`ops::active`).
    let stripped = crate::ops::active::strip_names(&mut doc);
    if stripped.embedded_files {
        applied.push("Удалены вложенные файлы".into());
    }
    if stripped.javascript {
        applied.push("Удалены сценарии JavaScript документа".into());
    }
    // Активное содержимое снимаем целиком, как это делает шредер: одного
    // каталога мало. Вложенные файлы в аннотациях `/FileAttachment`, связи
    // `/AF` и действия JavaScript/Launch лежат на страницах и в цепочках
    // `/Next`, и без глубокого обхода они остаются — а файл называется PDF/A.
    let active = crate::ops::active::strip_active_content(&mut doc);
    if active.attachment_annotations > 0 {
        applied.push(format!(
            "Удалены аннотации-вложения: {}",
            active.attachment_annotations
        ));
    }
    if active.associated_files > 0 {
        applied.push(format!(
            "Удалены связанные файлы (/AF): {}",
            active.associated_files
        ));
    }
    if active.embedded_elsewhere > 0 {
        applied.push(format!(
            "Удалены встроенные файлы: {}",
            active.embedded_elsewhere
        ));
    }
    if active.actions > 0 {
        applied.push(format!("Удалены опасные действия: {}", active.actions));
    }
    if active.additional_actions > 0 {
        applied.push(format!(
            "Удалены дополнительные действия (/AA): {}",
            active.additional_actions
        ));
    }
    if active.open_action > 0 {
        applied.push("Удалено действие при открытии документа".into());
    }
    if active.xfa > 0 {
        applied.push(format!("Удалены формы XFA: {}", active.xfa));
    }
    if active.rich_media > 0 {
        applied.push(format!("Удалено мультимедиа: {}", active.rich_media));
    }
    if active.script_uris > 0 {
        applied.push(format!("Удалены адреса сценариев: {}", active.script_uris));
    }

    // --- Проверка шрифтов ---
    let missing = count_non_embedded_fonts(&doc);
    if missing > 0 {
        warnings.push(format!(
            "Шрифтов без встроенных данных: {missing}. Полное соответствие PDF/A требует \
             встраивания всех шрифтов; текст, использующий системные шрифты, придётся \
             распознать или набрать заново."
        ));
    } else {
        applied.push("Все используемые шрифты встроены в документ".into());
    }

    // PDF/A-2b основан на PDF 1.7, и объектные потоки (их использует запись
    // документа) появились в 1.5. Ниже 1.7 файл не должен быть: объявленная
    // в XMP версия обязана совпадать с той, что стоит в шапке.
    if doc.version.as_str() < "1.7" {
        doc.version = "1.7".into();
        applied.push("Версия формата повышена до 1.7".into());
    }

    let page_count = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;

    Ok(PdfaReport {
        outcome: OpOutcome::single(output, page_count, timer.ms()),
        applied,
        warnings,
    })
}

fn build_xmp(title: &str) -> String {
    let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z").to_string();
    format!(
        r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:pdfaid="http://www.aiim.org/pdfa/ns/id/">
   <pdfaid:part>2</pdfaid:part>
   <pdfaid:conformance>B</pdfaid:conformance>
  </rdf:Description>
  <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/">
   <xmp:CreatorTool>marinPDF</xmp:CreatorTool>
   <xmp:ModifyDate>{now}</xmp:ModifyDate>
  </rdf:Description>
  <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
   <dc:format>application/pdf</dc:format>
   <dc:title><rdf:Alt><rdf:li xml:lang="x-default">{}</rdf:li></rdf:Alt></dc:title>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        xml_escape(title)
    )
}

/// Считает шрифты, у которых нет встроенных данных.
///
/// Признак встраивания — наличие `/FontFile`, `/FontFile2` или `/FontFile3` в
/// дескрипторе. У составных шрифтов дескриптор лежит на уровень глубже, в
/// потомке `/DescendantFonts`, поэтому проверяем оба варианта.
fn count_non_embedded_fonts(doc: &lopdf::Document) -> u32 {
    use lopdf::Object;

    let has_file = |dict: &lopdf::Dictionary| -> bool {
        dict.has(b"FontFile") || dict.has(b"FontFile2") || dict.has(b"FontFile3")
    };

    let resolve = |object: &Object| -> Option<lopdf::Dictionary> {
        match object {
            Object::Dictionary(d) => Some(d.clone()),
            Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
            _ => None,
        }
    };

    let mut missing = 0;
    for object in doc.objects.values() {
        let Ok(dict) = object.as_dict() else { continue };
        if dict.get(b"Type").and_then(|o| o.as_name()).unwrap_or(b"") != b"Font" {
            continue;
        }
        let subtype = dict.get(b"Subtype").and_then(|o| o.as_name()).unwrap_or(b"");
        // Базовые 14 шрифтов встраивать не обязано даже само приложение,
        // но PDF/A их всё равно не разрешает — считаем как отсутствующие.
        if subtype == b"Type0" {
            let embedded = dict
                .get(b"DescendantFonts")
                .ok()
                .and_then(|o| match o {
                    Object::Array(items) => items.first().cloned(),
                    Object::Reference(id) => doc
                        .get_object(*id)
                        .ok()
                        .and_then(|o| o.as_array().ok())
                        .and_then(|a| a.first().cloned()),
                    _ => None,
                })
                .and_then(|o| resolve(&o))
                .and_then(|child| child.get(b"FontDescriptor").ok().and_then(resolve))
                .map(|descriptor| has_file(&descriptor))
                .unwrap_or(false);
            if !embedded {
                missing += 1;
            }
            continue;
        }
        if subtype == b"Type3" {
            continue; // шрифт из процедур рисования, встраивать нечего
        }
        let embedded = dict
            .get(b"FontDescriptor")
            .ok()
            .and_then(resolve)
            .map(|d| has_file(&d))
            .unwrap_or(false);
        if !embedded {
            missing += 1;
        }
    }
    missing
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn source_of(path: &Path) -> SourceRef {
        SourceRef {
            path: util::path_str(path),
            pages: None,
            password: None,
        }
    }

    /// Остановленная конвертация в офисный формат: ошибка отмены и ни одного
    /// выходного файла — ни для Word, ни для Excel, ни для PowerPoint.
    #[test]
    fn остановленная_конвертация_не_оставляет_файла() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-convert");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let source_ref = source_of(&source);
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let docx = dir.join("файл.docx");
        let xlsx = dir.join("файл.xlsx");
        let pptx = dir.join("файл.pptx");

        let error = to_docx_watched(&source_ref, &ToDocxOptions::default(), &docx, &watch)
            .expect_err("Word: операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!docx.exists(), "Word: остался файл");

        let error = to_xlsx_watched(&source_ref, &ToXlsxOptions::default(), &xlsx, &watch)
            .expect_err("Excel: операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!xlsx.exists(), "Excel: остался файл");

        let error = to_pptx_watched(&source_ref, &ToPptxOptions::default(), &pptx, &watch)
            .expect_err("PowerPoint: операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!pptx.exists(), "PowerPoint: остался файл");
    }

    /// Недописанный пакет OOXML убирается, если операцию остановили.
    #[test]
    fn недописанный_файл_убирается() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-partial");
        std::fs::create_dir_all(&dir).expect("каталог");
        let path = dir.join("презентация.pptx");
        std::fs::write(&path, b"started").expect("файл");

        {
            let _partial = PartialFile {
                path: &path,
                armed: true,
            };
        }

        assert!(!path.exists(), "недописанный файл остался");
    }
}
