//! Чтение документа: сведения о файле, миниатюры, растеризация страниц и
//! извлечение текста вместе с геометрией.
//!
//! Этот модуль — общий фундамент для более сложных инструментов. Анонимизация,
//! распознавание таблиц и сравнение версий работают не с «плоской» строкой
//! текста, а с координатами каждого символа, и получают их отсюда.
//!
//! ## Почему PDFium
//!
//! Текстовый слой PDF — это не текст, а последовательность команд «нарисовать
//! глиф номер N шрифтом F в точке (x, y)». Чтобы превратить её обратно в
//! человеческий текст, нужно разобрать кодировки (`Identity-H`, `Differences`,
//! `ToUnicode`), восстановить порядок чтения и склеить слова. PDFium делает это
//! годами отлаженным кодом; чистые Rust-решения (`pdf-extract`) не дают
//! координат и ломаются на составных шрифтах.

use std::collections::HashSet;
use std::path::Path;

use pdfium_render::prelude::*;
use serde::Serialize;
use unicode_bidi::BidiClass;

use crate::error::{AppError, AppResult};
use crate::ops::columns;
use crate::ops::regions;
use crate::ops::tables;
use crate::ops::BoxRect;
use crate::pdfdoc::{self, Rect};
use crate::pdfium_engine;
use crate::textfont::is_cjk;
use crate::textprobe::{self, TextPresence};
use crate::util;

// ---------------------------------------------------------------------------
// Сведения о документе
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageGeometry {
    pub number: u32,
    pub width_pt: f32,
    pub height_pt: f32,
    pub rotation: i64,
    /// Есть ли на странице извлекаемый текст. Если нет — страница
    /// отсканирована и нуждается в распознавании.
    ///
    /// `None` — определить не удалось (содержимое страницы не распаковалось).
    /// Такой страницей нельзя назвать ни сканом, ни текстом: лучше промолчать,
    /// чем отправить распознавание поверх готового слоя.
    pub has_text: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentInfo {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub page_count: u32,
    pub pdf_version: String,
    pub encrypted: bool,
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub creation_date: Option<String>,
    pub modification_date: Option<String>,
    pub has_form_fields: bool,
    pub has_outline: bool,
    pub has_xmp_metadata: bool,
    pub has_embedded_files: bool,
    /// Доля страниц без текстового слоя — подсказка «этот файл надо распознать».
    ///
    /// `None` — обход неполный: часть страниц не удалось разобрать. Показывать
    /// в этом случае процент нельзя — он обманет: «скан 40 %» на документе,
    /// где половина страниц не посчитана, означает совсем не то.
    pub scanned_ratio: Option<f32>,
    pub pages: Vec<PageGeometry>,
}

/// Сведения о документе: размеры страниц и метаданные.
///
/// Открытие вкладки **не разбирает документ через `lopdf`**: геометрию,
/// метаданные, форму, оглавление и вложения отдаёт PDFium, и на тяжёлом файле
/// это десятки мегабайт вместо гигабайтов. Признак «есть ли текстовый слой»
/// требует разбора содержимого страниц, поэтому приходит отдельным запросом
/// [`document_text_layer`] — уже после того, как документ открыт.
pub fn document_info(path: &Path, password: Option<&str>) -> AppResult<DocumentInfo> {
    let doc = pdfium_engine::open(path, password)?;
    let total = doc.pages().len() as usize;
    let mut pages = Vec::with_capacity(total);
    for index in 0..total {
        let page = doc.pages().get(index as i32)?;
        let display = PageDisplay::of(&page);
        pages.push(PageGeometry {
            number: index as u32 + 1,
            width_pt: display.width,
            height_pt: display.height,
            rotation: display.rotation,
            // Признак текста считается разбором содержимого страниц — он
            // приходит позже, отдельным запросом.
            has_text: None,
        });
    }

    let metadata = doc.metadata();
    let tag = |kind: PdfDocumentMetadataTagType| {
        metadata
            .get(kind)
            .map(|tag| tag.value().trim().to_string())
            .filter(|text| !text.is_empty())
    };

    Ok(DocumentInfo {
        path: util::path_str(path),
        file_name: path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default(),
        size_bytes: util::file_size(path),
        page_count: pages.len() as u32,
        pdf_version: version_text(doc.version()),
        encrypted: crate::pdfload::looks_encrypted(path),
        title: tag(PdfDocumentMetadataTagType::Title),
        author: tag(PdfDocumentMetadataTagType::Author),
        subject: tag(PdfDocumentMetadataTagType::Subject),
        keywords: tag(PdfDocumentMetadataTagType::Keywords),
        creator: tag(PdfDocumentMetadataTagType::Creator),
        producer: tag(PdfDocumentMetadataTagType::Producer),
        creation_date: tag(PdfDocumentMetadataTagType::CreationDate),
        modification_date: tag(PdfDocumentMetadataTagType::ModificationDate),
        has_form_fields: doc
            .form()
            .is_some_and(|form| !matches!(form.form_type(), PdfFormType::None)),
        has_outline: doc.bookmarks().root().is_some(),
        // Пакет XMP без объектной модели не увидеть — он приходит вместе с
        // признаком текста.
        has_xmp_metadata: false,
        has_embedded_files: !doc.attachments().is_empty(),
        scanned_ratio: None,
        pages,
    })
}

/// Признак текстового слоя по страницам и доля страниц без текста.
///
/// Считается разбором содержимого страниц, а не движком PDFium: стоимость
/// `FPDFText_LoadPage` пропорциональна числу глифов, и обход через движок на
/// документе с 2,5 млн символов занимал 13 секунд. Подробнее — в
/// [`crate::textprobe`].
///
/// Запрос ленивый: он поднимает объектную модель документа (через кэш вкладки
/// и предфильтрацию сырых байтов) в первый раз, когда она действительно
/// понадобилась.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextLayerReport {
    /// `false` — структуру документа разобрать не удалось, и признак текста
    /// неизвестен. Документ при этом открыт и просматривается.
    pub available: bool,
    /// Признак по страницам: `true` — текст есть, `false` — страница-скан,
    /// `null` — определить не удалось.
    pub pages: Vec<Option<bool>>,
    /// Доля страниц без текста. `None` — обход неполный.
    pub scanned_ratio: Option<f32>,
    /// Есть ли в каталоге пакет XMP.
    pub has_xmp_metadata: bool,
}

/// Признак текстового слоя по страницам — ленивый запрос после открытия.
pub fn document_text_layer(path: &Path, password: Option<&str>) -> AppResult<TextLayerReport> {
    let report = crate::doccache::read(path, password, |doc| {
        let page_ids = pdfdoc::page_ids(doc);
        let presence = textprobe::document_presence(doc, &page_ids);
        let pages: Vec<Option<bool>> = page_ids
            .iter()
            .enumerate()
            .map(|(index, _)| match presence.get(index) {
                Some(TextPresence::Present) => Some(true),
                Some(TextPresence::Absent) => Some(false),
                _ => None,
            })
            .collect();
        // Процент «скана» показываем только тогда, когда посчитаны все
        // страницы: неполный обход дал бы число, за которым стоит дыра.
        let scanned_ratio = if pages.is_empty() {
            Some(0.0)
        } else if pages.iter().any(|page| page.is_none()) {
            None
        } else {
            let with_text = pages.iter().filter(|page| **page == Some(true)).count();
            Some(1.0 - with_text as f32 / pages.len() as f32)
        };
        let has_xmp_metadata = doc
            .catalog()
            .map(|catalog| catalog.has(b"Metadata"))
            .unwrap_or(false);
        TextLayerReport {
            available: true,
            pages,
            scanned_ratio,
            has_xmp_metadata,
        }
    });
    match report {
        Ok(report) => Ok(report),
        // Документ, который нельзя разобрать целиком, остаётся доступным для
        // просмотра: признак текста у него неизвестен.
        Err(AppError::TooHeavy(_)) => Ok(TextLayerReport {
            available: false,
            pages: Vec::new(),
            scanned_ratio: None,
            has_xmp_metadata: false,
        }),
        Err(other) => Err(other),
    }
}
/// Версия файла словами — так же, как её отдаёт `lopdf`.
fn version_text(version: PdfDocumentVersion) -> String {
    match version {
        PdfDocumentVersion::Pdf1_0 => "1.0".to_string(),
        PdfDocumentVersion::Pdf1_1 => "1.1".to_string(),
        PdfDocumentVersion::Pdf1_2 => "1.2".to_string(),
        PdfDocumentVersion::Pdf1_3 => "1.3".to_string(),
        PdfDocumentVersion::Pdf1_4 => "1.4".to_string(),
        PdfDocumentVersion::Pdf1_5 => "1.5".to_string(),
        PdfDocumentVersion::Pdf1_6 => "1.6".to_string(),
        PdfDocumentVersion::Pdf1_7 => "1.7".to_string(),
        PdfDocumentVersion::Pdf2_0 => "2.0".to_string(),
        PdfDocumentVersion::Other(value) => format!("{}.{}", value / 10, value % 10),
        PdfDocumentVersion::Unset => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Растеризация
// ---------------------------------------------------------------------------

/// Растеризует уже открытую страницу под размер миниатюры.
///
/// Эскизы считаются поштучно: протокол `pdfpage://` отдаёт их по одному, по
/// мере того как человек доматывает панель слева. Прежняя версия строила их
/// пачкой на весь документ сразу — открытие файла в тысячу листов упиралось в
/// тысячу растеризаций, хотя на экране помещается полтора десятка.
///
/// `max_dimension` ограничивает большую сторону: соотношение сторон
/// сохраняется, портретные и альбомные страницы выглядят одинаково опрятно.
pub fn render_thumbnail_image(page: &PdfPage, max_dimension: u32) -> AppResult<image::DynamicImage> {
    let max_dimension = max_dimension.clamp(32, 4096);
    let (w, h) = (page.width().value, page.height().value);
    let scale = max_dimension as f32 / w.max(h).max(1.0);

    let config = PdfRenderConfig::new()
        .set_target_width((w * scale).round().max(1.0) as i32)
        .set_maximum_height((h * scale).round().max(1.0) as i32)
        .render_annotations(true)
        .render_form_data(true);

    let bitmap = page.render_with_config(&config)?;
    bitmap.as_image().map_err(AppError::from)
}

/// Растеризует уже открытую страницу.
///
/// Работа идёт с готовой страницей, а не с путём к файлу, намеренно: открывать
/// один и тот же документ вторым движковым дескриптором, пока жив первый, —
/// верный способ получить невнятную ошибку движка на ровном месте. Вызывающая
/// сторона открывает документ один раз и прогоняет через эту функцию все нужные
/// страницы; заодно исчезает повторный разбор файла на каждой странице.
pub fn render_page_image(page: &PdfPage, dpi: u32) -> AppResult<image::DynamicImage> {
    check_page_size(page)?;
    let dpi = fit_page_to_budget(dpi, page.width().value, page.height().value);
    let scale = dpi as f32 / 72.0;
    let width = (page.width().value * scale).round().max(1.0) as i32;
    let height = (page.height().value * scale).round().max(1.0) as i32;

    let config = PdfRenderConfig::new()
        .set_target_size(width, height)
        .render_annotations(true)
        .render_form_data(true);
    let bitmap = page.render_with_config(&config)?;
    bitmap.as_image().map_err(AppError::from)
}

/// Растеризует прямоугольную область страницы в экранных координатах.
///
/// Нужна снимку области. Раньше снимок делался целиком в браузере: кусок
/// вырезался из уже показанной картинки, а её разрешение подобрано под экран —
/// полтораста точек на дюйм и ниже, а при отдалении и того меньше. В буфер
/// обмена уезжала мыльная копия того, что видно, вместо чёткого фрагмента
/// документа. Теперь область рисует движок прямо из исходника.
///
/// Координаты приходят в пунктах от левого верхнего угла **видимой** страницы,
/// то есть уже с учётом `/Rotate`. Переводить их в систему PDF не нужно и
/// нельзя: PDFium растеризует страницу тоже в развёрнутом виде, и экранные
/// пункты превращаются в пиксели простым умножением на масштаб. Поэтому здесь
/// нет и не должно быть обращения к `annotate::display_to_pdf` — это тот
/// случай, когда пересчёт координат был бы ошибкой, а не заботой.
///
/// Страница целиком не растеризуется. Битмап заводится размером с область, а
/// страница въезжает в него отрицательным началом координат — приём, ради
/// которого `set_origin` и существует. Иначе снимок уголка листа при шестистах
/// точках на дюйм заставлял бы движок нарисовать под полтораста мегабайт,
/// чтобы выбросить из них почти всё.
pub fn render_page_region(
    path: &Path,
    password: Option<&str>,
    page_number: u32,
    region: BoxRect,
    dpi: Option<u32>,
) -> AppResult<(image::DynamicImage, u32)> {
    let doc = pdfium_engine::open(path, password)?;
    let page = page_of(&doc, page_number)?;
    render_page_region_of(&page, region, dpi)
}

/// Страница уже открытого документа по её номеру.
fn page_of(doc: &pdfium_engine::Document, page_number: u32) -> AppResult<PdfPage<'_>> {
    let total = doc.pages().len() as u32;
    if page_number == 0 || page_number > total {
        return Err(AppError::msg(format!(
            "Страница {page_number} отсутствует (всего {total})"
        )));
    }
    Ok(doc.pages().get((page_number - 1) as i32)?)
}

/// Растеризует область уже открытой страницы.
///
/// Отдельная функция — не для красоты. Раньше область открывала документ
/// заново, и просмотрщик платил за это дважды: второй дескриптор PDFium
/// вставал в очередь за **замком движка**, который держал уже открытый
/// документ просмотрщика, — то есть страница не рисовалась вовсе, пока
/// открытие не завершалось. На книге это и было главным «тормозом».
pub fn render_page_region_of(
    page: &PdfPage,
    region: BoxRect,
    dpi: Option<u32>,
) -> AppResult<(image::DynamicImage, u32)> {
    // Разрешение по умолчанию — то, в котором картинка лежит в документе.
    //
    // Фиксированные триста точек на дюйм годятся для текста и векторной
    // графики, но не для сканов: страница, снятая в шестистах точках, при
    // таком снимке теряет половину подробностей — а снимок с неё часто и
    // делают ради подробностей.
    check_page_size(page)?;
    let requested = match dpi {
        Some(value) => value,
        None => native_dpi(page).unwrap_or(DEFAULT_SNAPSHOT_DPI),
    };
    let dpi = fit_to_budget(requested, region);
    let scale = dpi as f32 / 72.0;
    let page_width = (page.width().value * scale).round().max(1.0) as i32;
    let page_height = (page.height().value * scale).round().max(1.0) as i32;

    // Область подрезаем по листу: рамку рисуют мышью, и вылезти за край она
    // может запросто — особенно снизу, где страница кончается раньше жеста.
    let left = (region.x * scale).round().max(0.0) as i32;
    let top = (region.y * scale).round().max(0.0) as i32;
    let right = ((region.x + region.width) * scale).round() as i32;
    let bottom = ((region.y + region.height) * scale).round() as i32;
    let width = right.min(page_width) - left;
    let height = bottom.min(page_height) - top;
    if width < 1 || height < 1 {
        return Err(AppError::msg("Область снимка оказалась пустой"));
    }

    let mut bitmap = PdfBitmap::empty(width, height, PdfBitmapFormat::BGRA)?;
    let config = PdfRenderConfig::new()
        .set_target_size(page_width, page_height)
        .set_origin(-left, -top)
        .render_annotations(true)
        // Поля формы рисуются так же, как на странице: иначе видимая часть
        // отличалась бы от того, что человек видит на листе.
        .render_form_data(true);
    page.render_into_bitmap_with_config(&mut bitmap, &config)?;
    Ok((bitmap.as_image().map_err(AppError::from)?, dpi))
}

/// Разрешение снимка, когда в области нет растра.
///
/// Текст и векторную графику движок рисует в любом разрешении одинаково
/// чётко, поэтому «исходного» у них нет. Триста точек — то, с чем снимок можно
/// вставить в документ и напечатать.
const DEFAULT_SNAPSHOT_DPI: u32 = 300;

/// Наибольшее разрешение растра, встроенного в страницу.
///
/// PDFium считает его сам: `horizontal_dpi` у объекта-изображения — это его
/// пиксельная ширина, делённая на ширину отрисовки. Берём максимум по всей
/// странице, а не по одной области, и вот почему. Границы объектов PDFium
/// отдаёт в собственной системе координат страницы, а рамка снимка приходит в
/// экранной, с учётом `/Rotate`. Свести их — значит написать третий экземпляр
/// пересчёта поворота, которого в проекте ровно два и должно остаться два:
/// смешать эти системы уже стоило нам уехавшей разметки на повёрнутых
/// страницах. Плата за упрощение невелика: на скане страница обычно и есть
/// одна большая картинка, так что максимум по странице и есть искомое число, а
/// от разрастания снимка защищает бюджет по пикселям.
fn native_dpi(page: &PdfPage) -> Option<u32> {
    let mut best = 0.0_f32;
    for object in page.objects().iter() {
        let Some(image) = object.as_image_object() else {
            continue;
        };
        // Крохотные картинки пропускаем: значок в десяток пикселей, втиснутый
        // в пару пунктов, даёт тысячи точек на дюйм и утащил бы за собой
        // разрешение всего снимка.
        let (Ok(w), Ok(h)) = (image.width(), image.height()) else {
            continue;
        };
        if w < 32 || h < 32 {
            continue;
        }
        if let (Ok(hx), Ok(vy)) = (image.horizontal_dpi(), image.vertical_dpi()) {
            best = best.max(hx).max(vy);
        }
    }
    if best.is_finite() && best >= 72.0 {
        Some((best.round() as u32).min(MAX_SNAPSHOT_DPI))
    } else {
        None
    }
}

/// Потолок разрешения снимка.
///
/// Две тысячи четыреста точек на дюйм — это «по пикселю на экранный пиксель»
/// при зуме двадцать пять процентов на экране с обычной плотностью. Дальше
/// различать уже нечего: глаз не видит разницы между картинкой, у которой
/// пиксель равен экранному, и картинкой вдвое мельче, — а память растёт
/// квадратом. Потолок стоит именно здесь, а не в просмотрщике, потому что
/// снимок области берут и из буфера обмена: там разрешение выше ценится.
const MAX_SNAPSHOT_DPI: u32 = 2400;

/// Ограничивает разрешение так, чтобы снимок остался разумного размера.
///
/// Тысячи точек на дюйм для вырезанного фрагмента — обычное дело, а вот
/// для целого листа A4 это двести сорок мегапикселей: почти гигабайт в памяти
/// и картинка, которую не примет ни один буфер обмена. Поэтому предел ставится
/// не на разрешение, а на итоговое число пикселей, и разрешение подбирается
/// под него: маленький фрагмент получает всю доступную чёткость, большой —
/// столько, сколько влезает.
fn fit_to_budget(dpi: u32, region: BoxRect) -> u32 {
    const BUDGET_PIXELS: f32 = 30.0 * 1024.0 * 1024.0;
    let dpi = dpi.clamp(72, MAX_SNAPSHOT_DPI);

    let width_in = (region.width / 72.0).max(0.01);
    let height_in = (region.height / 72.0).max(0.01);
    let area = width_in * height_in;
    let allowed = (BUDGET_PIXELS / area).sqrt();
    if allowed < dpi as f32 {
        (allowed.floor() as u32).max(72)
    } else {
        dpi
    }
}

/// Потолок на сторону листа в пунктах.
///
/// Двести дюймов — предел, который задаёт сама спецификация PDF (§7.5.3):
/// лист длиннее 14400 пунктов документом быть не может. Длиннее — значит,
/// размер задал себе автор файла, а растр строит движок целиком. При
/// `/MediaBox [0 0 20000 20000]` и трёхстах точках на дюйм это 83 тысячи
/// пикселей в сторону и около двадцати семи гигабайт памяти — на машине с
/// шестью гигабайтами это killing процесса.
const MAX_PAGE_SIDE_PT: f32 = 14_400.0;

/// Бюджет пикселей на целый лист.
///
/// Тот же потолок, что у снимка области, — тридцать мегапикселей. Лист A4 в
/// триста точек на дюйм — это 8,7 мегапикселя, а просмотрщик больше трёхсот
/// и не просит (`PageView.tsx`), так что в бюджет укладывается всё, что
/// человек открывает по-человечески.
const MAX_PAGE_PIXELS: f32 = 30.0 * 1024.0 * 1024.0;

/// Проверяет, что лист — настоящий лист, а не заявка на память.
///
/// Сторона приходит из документа, а битмап строится от неё целиком. Поэтому
/// длинный лист — это не «большая картинка», а попытка выделить памяти
/// больше, чем есть у машины.
fn check_page_size(page: &PdfPage) -> AppResult<()> {
    check_page_side(page.width().value, page.height().value)
}

/// Проверяет размеры листа, пришедшие не из страницы, а откуда угодно.
///
/// Отдельная функция — чтобы правило можно было проверить, не заводя
/// документа с таким `/MediaBox`.
fn check_page_side(width: f32, height: f32) -> AppResult<()> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(AppError::msg(format!(
            "У страницы неразумный размер: {width}×{height} пунктов"
        )));
    }
    if width > MAX_PAGE_SIDE_PT || height > MAX_PAGE_SIDE_PT {
        return Err(AppError::msg(format!(
            "Страница длиннее листа: {width:.0}×{height:.0} пунктов, а предел — \
             {MAX_PAGE_SIDE_PT:.0}"
        )));
    }
    Ok(())
}

/// Подбирает разрешение так, чтобы лист уложился в бюджет пикселей.
///
/// Разрешение приходит от просмотрщика и понижать его он не просил: если лист
/// в бюджет не влезает, уменьшаться должна картинка, а не документ. Поэтому
/// разрешение режется по площади, а лист не отвергается.
fn fit_page_to_budget(dpi: u32, width_pt: f32, height_pt: f32) -> u32 {
    let dpi = dpi.clamp(24, 900);
    let width_in = (width_pt / 72.0).max(0.01);
    let height_in = (height_pt / 72.0).max(0.01);
    let area = width_in * height_in;
    let allowed = (MAX_PAGE_PIXELS / area).sqrt();
    if allowed < dpi as f32 {
        (allowed.floor() as u32).max(24)
    } else {
        dpi
    }
}

/// Растеризует одну страницу документа. Удобно для разовых вызовов из
/// интерфейса; для обхода всех страниц открывайте документ сами.
pub fn render_page(
    path: &Path,
    password: Option<&str>,
    page_number: u32,
    dpi: u32,
) -> AppResult<image::DynamicImage> {
    let doc = pdfium_engine::open(path, password)?;
    let total = doc.pages().len() as u32;
    if page_number == 0 || page_number > total {
        return Err(AppError::msg(format!(
            "Страница {page_number} отсутствует (всего {total})"
        )));
    }
    let page = doc.pages().get((page_number - 1) as i32)?;
    render_page_image(&page, dpi)
}

// ---------------------------------------------------------------------------
// Текст с геометрией
// ---------------------------------------------------------------------------

/// Слово набрано полужирным.
pub const STYLE_BOLD: u8 = 0b0000_0001;

/// Слово набрано курсивом.
pub const STYLE_ITALIC: u8 = 0b0000_0010;

/// Один символ вместе с его прямоугольником на странице.
#[derive(Debug, Clone)]
pub struct Glyph {
    pub ch: char,
    pub rect: Rect,
    /// Границы чернил — по ним подсветка ложится на сам глиф, а не на всю
    /// высоту строки. Движок отдаёт их не всегда; для составных шрифтов они
    /// совпадают со свободными границами, и тогда подсветка остаётся прежней.
    pub ink_rect: Option<Rect>,
    pub font_size: f32,
    /// Начертание символа: полужирный и курсив.
    ///
    /// Признаки лежат битами в одном байте, а не отдельными полями: текстовый
    /// слой страницы — это сотни тысяч символов, и лишнее поле на каждый — это
    /// мегабайты на книгу.
    pub style: u8,
    /// Позиция символа в текстовом слое страницы — нужна, чтобы связать
    /// найденное регулярным выражением совпадение с координатами.
    pub index: usize,
    /// Куда идёт строка, которой принадлежит символ.
    pub direction: Direction,
    /// Символа нет в файле: PDFium вставил его сам — пробел там, где по
    /// положению пера увидел промежуток, или перевод строки.
    pub generated: bool,
}

/// Направление базовой линии в собственных координатах страницы — с точностью
/// до четверти оборота.
///
/// Слова и строки собираются по рамкам символов, а рамки PDFium отдаёт в
/// собственном пространстве страницы, где `/Rotate` не применён. Альбомный
/// лист нередко устроен так: `/Rotate 90`, а содержимое развёрнуто встречным
/// `cm`, чтобы на экране текст стоял прямо (`pdflscape` в LaTeX, иные драйверы
/// печати). Строка в файле идёт там вдоль оси Y, и разбор «по горизонтали»
/// видел в каждой букве отдельную строку: выделение в просмотрщике шло по
/// буквам, извлечённый текст — буквой на строку, задом наперёд.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Direction {
    /// Вдоль +X — обычный текст.
    #[default]
    Right,
    /// Вдоль +Y.
    Up,
    /// Вдоль −X: в файле текст вверх ногами.
    Left,
    /// Вдоль −Y.
    Down,
}

impl Direction {
    const ALL: [Direction; 4] = [
        Direction::Right,
        Direction::Up,
        Direction::Left,
        Direction::Down,
    ];

    /// Насколько угол может отойти от оси, чтобы строка ещё считалась идущей
    /// вдоль неё.
    const OBLIQUE_TOLERANCE: f32 = 30.0;

    /// Направление по матрице символа `[a b c d]`: `(a, b)` — образ единичного
    /// вектора `(1, 0)`, то есть то, куда символ продвигает перо. Матрица
    /// включает и `Tm`, и `cm`, поэтому встречный поворот содержимого в ней
    /// виден.
    pub fn from_matrix(a: f32, b: f32, c: f32, d: f32) -> Direction {
        // Зеркальный текст (определитель отрицателен): верх букв смотрит не
        // туда, куда его повёл бы поворот, и в системе строки строки шли бы
        // снизу вверх. Он остаётся, как был.
        if a * d - b * c <= 0.0 {
            return Direction::Right;
        }
        let angle = b.atan2(a).to_degrees().rem_euclid(360.0);
        let quarter = (angle / 90.0).round();
        // Косой текст — водяной знак по диагонали — разбор по осям не соберёт
        // ни так, ни этак. Он остаётся, как был: горизонтальным.
        if (angle - quarter * 90.0).abs() > Self::OBLIQUE_TOLERANCE {
            return Direction::Right;
        }
        Self::ALL[quarter as usize % 4]
    }

    /// Направление символа по его матрице и кеглю.
    ///
    /// Кегль бывает отрицательным (`/F1 -15 Tf`), и по PDF 32000-1, 9.4.4, он
    /// входит в матрицу отрисовки множителем: глиф встаёт вверх ногами, а перо
    /// идёт влево — это поворот на пол-оборота, не зеркало. `FPDFText_GetMatrix`
    /// кегля не содержит, поэтому знак приходится вносить самим. Иначе строка
    /// числилась горизонтальной и рассыпалась на буквы задом наперёд
    /// (`issue14415.pdf` из корпуса pdf.js: `/Rotate 180` и отрицательный кегль
    /// у всего текста). Определитель от смены знака у всех четырёх чисел не
    /// меняется, так что зеркало остаётся зеркалом.
    pub fn of_glyph(a: f32, b: f32, c: f32, d: f32, font_size: f32) -> Direction {
        let sign = if font_size < 0.0 { -1.0 } else { 1.0 };
        Self::from_matrix(a * sign, b * sign, c * sign, d * sign)
    }

    /// Направление, которое при данном `/Rotate` выглядит на экране прямым.
    pub fn upright(rotation: i64) -> Direction {
        match rotation.rem_euclid(360) {
            90 => Direction::Up,
            180 => Direction::Left,
            270 => Direction::Down,
            _ => Direction::Right,
        }
    }

    fn inverse(self) -> Direction {
        match self {
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
            other => other,
        }
    }

    /// Собственные координаты страницы → система строки, где текст идёт вдоль
    /// +X, а верх букв смотрит в +Y. Поворот на кратный четверти угол переводит
    /// прямоугольник в прямоугольник, поэтому группировка работает там
    /// по-прежнему — теми же порогами и тем же порядком чтения. Той же
    /// системой пользуется перевод (`layout`, `typeset`): абзац вписывается
    /// туда, где его прочёл текстовый слой.
    pub fn to_line_space(self, r: Rect) -> Rect {
        match self {
            Direction::Right => r,
            // (x, y) → (y, −x)
            Direction::Up => Rect::new(r.y0, -r.x1, r.y1, -r.x0),
            // (x, y) → (−x, −y)
            Direction::Left => Rect::new(-r.x1, -r.y1, -r.x0, -r.y0),
            // (x, y) → (−y, x)
            Direction::Down => Rect::new(-r.y1, r.x0, -r.y0, r.x1),
        }
    }

    /// Обратно, в собственные координаты страницы.
    pub fn from_line_space(self, r: Rect) -> Rect {
        self.inverse().to_line_space(r)
    }
}

/// Слово: связная группа символов.
#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub rect: Rect,
    /// Границы чернил слова — см. поле ink_rect у Glyph.
    pub ink_rect: Option<Rect>,
    pub font_size: f32,
    /// Начертание слова: полужирный и курсив — см. [`STYLE_BOLD`].
    ///
    /// Слово берёт начертание первого знака: разными шрифтами внутри слова
    /// набирают редко, а разорвать слово из-за одного знака нельзя.
    pub style: u8,
    pub first_index: usize,
    pub last_index: usize,
}

/// Строка: слова, лежащие на одной базовой линии.
#[derive(Debug, Clone)]
pub struct TextLine {
    pub words: Vec<Word>,
    pub rect: Rect,
}

impl TextLine {
    pub fn text(&self) -> String {
        self.words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn to_rect(r: PdfRect) -> Rect {
    Rect::new(
        r.left().value,
        r.bottom().value,
        r.right().value,
        r.top().value,
    )
}

/// Считывает все символы страницы вместе с координатами.
pub fn page_glyphs(page: &PdfPage) -> AppResult<Vec<Glyph>> {
    page_glyphs_inner(page, false)
}

/// Считывает все символы страницы вместе с координатами и начертанием.
///
/// Начертание стоит отдельного обхода: движок опрашивает шрифт каждого знака,
/// а это заметно дороже простого чтения текста. Оно нужно только экспорту в
/// Markdown, поэтому собирается по требованию, а не всегда.
pub fn page_glyphs_with_style(page: &PdfPage) -> AppResult<Vec<Glyph>> {
    page_glyphs_inner(page, true)
}

fn page_glyphs_inner(page: &PdfPage, with_style: bool) -> AppResult<Vec<Glyph>> {
    let text = page.text()?;
    let chars = text.chars();
    let mut out: Vec<Glyph> = Vec::with_capacity(chars.len());
    let mut styles = FontStyles::default();

    for (index, ch) in chars.iter().enumerate() {
        let Some(value) = ch.unicode_char() else {
            continue;
        };
        // Свободные границы включают полную высоту строки — по ним удобно
        // закрашивать текст, не оставляя торчащих хвостиков букв.
        let rect = match ch.loose_bounds().or_else(|_| ch.tight_bounds()) {
            Ok(r) => to_rect(r),
            Err(_) => continue,
        };
        // Границы чернил: по ним подсветка идёт по самому глифу — от верхушки
        // заглавной до низа выносных элементов. Если движок их не дал или они
        // совпали со свободными, подсветка остаётся по высоте строки.
        let ink_rect = ch.tight_bounds().ok().map(to_rect).filter(|r| *r != rect);
        let matrix = ch.matrix().ok();
        let size = ch.unscaled_font_size().value;
        // Пробел только разделяет слова, и направление у него берётся от
        // соседа: переводы строк PDFium вставляет сам, и какая матрица у
        // таких символов, зависит от его версии.
        let direction = if value.is_whitespace() {
            out.last().map(|glyph| glyph.direction).unwrap_or_default()
        } else {
            matrix
                .map(|m| Direction::of_glyph(m.a(), m.b(), m.c(), m.d(), size))
                .unwrap_or_default()
        };
        let font_size = match matrix {
            Some(m) => letter_height(direction, size, m.c(), m.d()),
            None => ch.scaled_font_size().value.abs(),
        };
        out.push(Glyph {
            ch: value,
            rect,
            ink_rect,
            font_size,
            style: if with_style { styles.style_of(&ch) } else { 0 },
            index,
            direction,
            generated: ch.is_generated().unwrap_or(false),
        });
    }
    Ok(out)
}

/// Начертание шрифта знака — по данным движка.
///
/// Движок отдаёт три разные вещи, и ни одной из них не хватает:
///
/// * курсив — флагом в дескрипторе шрифта;
/// * вес — числом, но у встроенных шрифтов PDFium его часто не знает вовсе;
/// * имя шрифта — в нём жирный и курсив записаны словами («-Bold»,
///   «BoldItalic», «-Oblique»).
///
/// Решение принимается по всем трём. Имя шрифта заодно служит ключом кэша:
/// подряд идущие знаки обычно набраны одним шрифтом, и опрашивать движок для
/// каждого — расточительство.
#[derive(Default)]
struct FontStyles {
    name: Option<String>,
    style: u8,
}

impl FontStyles {
    /// Начертание знака.
    fn style_of(&mut self, ch: &PdfPageTextChar<'_>) -> u8 {
        let name = ch.font_name();
        if self.name.as_deref() != Some(name.as_str()) {
            self.style = style_from_font(ch, &name);
            self.name = Some(name);
        }
        self.style
    }
}

/// Признаки начертания по шрифту знака.
fn style_from_font(ch: &PdfPageTextChar<'_>, name: &str) -> u8 {
    let mut style = 0u8;
    // Курсив: флаг дескриптора шрифта.
    if ch.font_is_italic() {
        style |= STYLE_ITALIC;
    }
    // Жирный, навязанный шрифтом: «ForceBold» в дескрипторе.
    if ch.font_is_bold_reenforced() {
        style |= STYLE_BOLD;
    }
    // Вес: когда движок его знает, верь ему.
    if let Some(weight) = ch.font_weight() {
        if weight_value(weight) >= 600 {
            style |= STYLE_BOLD;
        }
    }
    // Имя шрифта: «-Bold», «BoldItalic», «-Oblique».
    let lower = name.to_ascii_lowercase();
    if lower.contains("bold") {
        style |= STYLE_BOLD;
    }
    if lower.contains("italic") || lower.contains("oblique") {
        style |= STYLE_ITALIC;
    }
    style
}

/// Числовое значение веса шрифта: у PDFium это сотни, а у перечисления —
/// свои названия.
fn weight_value(weight: PdfFontWeight) -> u32 {
    match weight {
        PdfFontWeight::Weight100 => 100,
        PdfFontWeight::Weight200 => 200,
        PdfFontWeight::Weight300 => 300,
        PdfFontWeight::Weight400Normal => 400,
        PdfFontWeight::Weight500 => 500,
        PdfFontWeight::Weight600 => 600,
        PdfFontWeight::Weight700Bold => 700,
        PdfFontWeight::Weight800 => 800,
        PdfFontWeight::Weight900 => 900,
        PdfFontWeight::Custom(value) => value,
    }
}

/// Высота буквы в пунктах — по кеглю символа и столбцу `(c, d)` его матрицы.
///
/// У горизонтального текста это кегль, умноженный на `d`, — ровно то, что
/// отдаёт `scaled_font_size`. У повёрнутого на четверть `d` равен нулю, вверх
/// ногами — отрицателен, и пороги группировки, считанные в долях кегля,
/// схлопывались; высота там — длина образа вектора (0, 1). Знак не нужен ни
/// там, ни тут: отрицательный кегль уже учтён в направлении
/// ([`Direction::of_glyph`]), а с отрицательной высотой пороги разбора
/// сжимались до долей пункта, и слово рвалось на каждой букве.
pub fn letter_height(direction: Direction, font_size: f32, c: f32, d: f32) -> f32 {
    match direction {
        Direction::Right => (font_size * d).abs(),
        _ => font_size.abs() * c.hypot(d),
    }
}

/// Буква письменности, которая пишется справа налево: арабская, еврейская,
/// сирийская.
pub fn is_rtl_letter(c: char) -> bool {
    matches!(unicode_bidi::bidi_class(c), BidiClass::R | BidiClass::AL)
}

/// Одна и та же рамка с точностью до сотой пункта. Так PDFium отдаёт буквы
/// одного глифа: у лигатуры «لا» обе буквы получают рамку всего глифа.
pub fn same_box(a: Rect, b: Rect) -> bool {
    (a.x0 - b.x0).abs() < 0.01
        && (a.x1 - b.x1).abs() < 0.01
        && (a.y0 - b.y0).abs() < 0.01
        && (a.y1 - b.y1).abs() < 0.01
}

/// Возвращает в порядок чтения буквы одного глифа в письме справа налево.
///
/// У лигатуры «لا» один глиф и две буквы в `ToUnicode` — в порядке чтения, как
/// велит стандарт и как их читает xpdf. PDFium разворачивает прогон справа
/// налево целиком, вместе с буквами внутри глифа, и «لاختبار» читается
/// «الختبار», а «والاتجاه» — «واالتجاه». Буквы одного глифа узнаются по
/// признаку `one_glyph` (у PDFium — соседние номера и общая рамка); если среди
/// них есть буква справа налево и нет левой, их порядок разворачивается
/// обратно. Латинская «fi» остаётся как есть: её PDFium не трогает.
pub fn restore_ligatures<T>(
    items: &mut [T],
    one_glyph: impl Fn(&T, &T) -> bool,
    ch: impl Fn(&T) -> char,
) {
    let mut start = 0;
    while start < items.len() {
        let mut end = start + 1;
        while end < items.len()
            && !ch(&items[end - 1]).is_whitespace()
            && !ch(&items[end]).is_whitespace()
            && one_glyph(&items[end - 1], &items[end])
        {
            end += 1;
        }
        let run = &items[start..end];
        let rtl = run.iter().any(|item| is_rtl_letter(ch(item)))
            && !run
                .iter()
                .any(|item| unicode_bidi::bidi_class(ch(item)) == BidiClass::L);
        if run.len() > 1 && rtl {
            items[start..end].reverse();
        }
        start = end;
    }
}

/// Куда сдвигается перо после знака: `Some(true)` — влево, `Some(false)` —
/// вправо, `None` — у знака своего направления нет (точка, скобка, огласовка),
/// и он идёт туда же, куда слово.
///
/// Цифры идут вправо и среди арабских букв: число и в арабском тексте пишется
/// слева направо.
fn advances_leftward(c: char) -> Option<bool> {
    match unicode_bidi::bidi_class(c) {
        BidiClass::R | BidiClass::AL => Some(true),
        BidiClass::L | BidiClass::EN | BidiClass::AN => Some(false),
        _ => None,
    }
}

/// Идёт ли строка справа налево.
///
/// Решает большинство букв, а не первая из них, как у абзаца в алгоритме
/// Unicode Bidi. Строка — кусок абзаца: арабская строка, начатая словом
/// «Windows», остаётся арабской. Да и «первой» буквы тут не найти — порядок
/// чтения как раз и ищется.
pub fn is_rtl_line(text: &str) -> bool {
    let (mut rtl, mut ltr) = (0usize, 0usize);
    for c in text.chars() {
        match unicode_bidi::bidi_class(c) {
            BidiClass::R | BidiClass::AL => rtl += 1,
            BidiClass::L => ltr += 1,
            _ => {}
        }
    }
    rtl > ltr
}

/// Порядок чтения кусков строки, которые стоят на странице слева направо.
///
/// `pieces` — куски слева направо, текст каждого — в порядке чтения; `joint` —
/// что стоит между соседними кусками: пробел между словами или ничего между
/// знаками одного слова. Ответ — номера кусков в порядке чтения. Строку без
/// арабских и еврейских букв отдаёт как есть: латиница и кириллица читаются
/// слева направо, и порядок у них прежний.
///
/// Уровни вложенности считает алгоритм Unicode Bidi — по кускам в том порядке,
/// в каком они стоят. Порядок чтения ещё неизвестен, но уровню куска он почти
/// безразличен: уровень решают буквы самого куска и его соседи, а соседи при
/// развороте остаются соседями. Видимый порядок из порядка чтения получается
/// правилом L2 — разворотом отрезков от высшего уровня до низшего нечётного.
/// Развороты вложены друг в друга и перестановочны, поэтому правило само себе
/// обратно: применённое к видимому порядку, оно возвращает порядок чтения.
/// Так английское слово в арабской строке встаёт на своё место и читается
/// слева направо, а не задом наперёд.
pub fn reading_order(pieces: &[&str], joint: &str) -> Vec<usize> {
    if !pieces.iter().any(|piece| piece.chars().any(is_rtl_letter)) {
        return (0..pieces.len()).collect();
    }
    let text = pieces.join(joint);
    let base = if is_rtl_line(&text) {
        unicode_bidi::Level::rtl()
    } else {
        unicode_bidi::Level::ltr()
    };
    let info = unicode_bidi::ParagraphBidiInfo::new(&text, Some(base));

    let mut levels = Vec::with_capacity(pieces.len());
    let mut offset = 0;
    for piece in pieces {
        // Уровень куска — у его первой буквы, а у числа или знака препинания,
        // где букв нет, — у первого знака.
        let at = piece
            .char_indices()
            .find(|&(_, c)| {
                matches!(
                    unicode_bidi::bidi_class(c),
                    BidiClass::L | BidiClass::R | BidiClass::AL
                )
            })
            .map_or(0, |(at, _)| at);
        levels.push(info.levels.get(offset + at).copied().unwrap_or(base));
        offset += piece.len() + joint.len();
    }
    unicode_bidi::ParagraphBidiInfo::reorder_visual(&levels)
}

/// Пробел, который не разделяет слов: он стоит между знаками письма без
/// пробелов и места на странице не занимает.
///
/// Так набран `XiaoBiaoSong.pdf` из корпуса pdf.js: текст в GBK лежит в
/// однобайтовом шрифте, и каждый `Tj` — это два байта иероглифа и байт
/// пробела, а следующий `Td` сдвигает перо ровно на кегль. Пробел настоящий,
/// из файла (PDFium его не вставлял), но следующий иероглиф ложится прямо на
/// него. Без этой проверки строка читалась «关 于 红 军 作 战», и фраза не
/// находилась поиском, а копировалась с пробелом после каждого знака.
///
/// Пробел пропускается, когда:
/// * он из файла. Пробел, который PDFium вставил сам (`Glyph::generated`),
///   значит, что по положению пера там промежуток, — это разрыв всегда. По
///   рамкам этого может быть не видно: у курсива, собранного наклоном
///   матрицы, рамки раздуты и перекрываются (`issue20232.pdf`: «킘킷킼. 킛킸»
///   склеивалось в «킘킷킼.킛킸»);
/// * рядом иероглиф, кана или хангыль — в этом слове или в предыдущем
///   (`cjk_near`) либо следующим знаком. В слово попадают и знаки без своей
///   письменности: отточие оглавления «……», скобки, полноширинные цифры.
///   Предыдущее слово нужно ради отточия, отбитого от фразы настоящим
///   промежутком: иероглифов в нём нет, и без соседа оно читалось бы «… … …»;
/// * ни с одной стороны нет буквы или цифры письменности, где слова разделяют
///   пробелами: пробел между иероглифом и латиницей остаётся разрывом, как был;
/// * соседи стоят вплотную: `gap` — промежуток между ними в долях кегля, и
///   десятая доля — в разы меньше обычного пробела (четверть — треть кегля).
///   «目　　录», где между знаками два кегля, остаётся двумя словами.
fn void_space(word: &Word, cjk_near: bool, next: char, gap: f32) -> bool {
    let spaced_script = |c: char| c.is_alphanumeric() && !is_cjk(c);
    let last = word.text.chars().next_back().unwrap_or(' ');
    (cjk_near || is_cjk(next)) && !spaced_script(last) && !spaced_script(next) && gap <= 0.1
}

/// Склеивает символы в слова.
///
/// Границей слова считается пробел, либо горизонтальный разрыв шире четверти
/// кегля, либо уход на другую строку. Пороги в долях кегля, а не в пунктах, —
/// иначе алгоритм разваливается на мелком или очень крупном тексте.
///
/// Символы приходят в порядке чтения, и у арабского или еврейского слова
/// каждая следующая буква стоит **левее** предыдущей. Разрыв для неё считается
/// от левого края слова. Отсчёт от правого рос бы с длиной слова, и слово
/// рвалось бы на куски примерно по кеглю.
///
/// Пробел закрывает слово не всегда — см. [`void_space`].
pub fn group_words(glyphs: &[Glyph]) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut current: Option<Word> = None;
    // Куда шло перо на последнем знаке: туда же идёт и знак без своего
    // направления — точка после арабского слова стоит слева от него.
    let mut leftward = false;
    // После слова стоял пробел; среди этих пробелов был вставленный PDFium.
    let mut spaced = false;
    let mut generated = false;
    // Есть ли иероглиф, кана или хангыль в этом слове и в предыдущем.
    let mut cjk = false;
    let mut cjk_before = false;
    let mut glyphs: Vec<&Glyph> = glyphs.iter().collect();
    restore_ligatures(
        &mut glyphs,
        |a, b| b.index == a.index + 1 && same_box(a.rect, b.rect),
        |g| g.ch,
    );

    for glyph in glyphs {
        if glyph.ch.is_whitespace() {
            spaced = true;
            generated |= glyph.generated;
            continue;
        }

        leftward = advances_leftward(glyph.ch).unwrap_or(leftward);
        let start_new = match &current {
            None => true,
            Some(word) => {
                let size = glyph.font_size.max(word.font_size).max(1.0);
                let gap = if leftward {
                    word.rect.x0 - glyph.rect.x1
                } else {
                    glyph.rect.x0 - word.rect.x1
                };
                let baseline_shift = (glyph.rect.y0 - word.rect.y0).abs();
                let apart = gap > size * 0.25 || gap < -size * 0.9 || baseline_shift > size * 0.5;
                apart
                    || (spaced
                        && (generated || !void_space(word, cjk || cjk_before, glyph.ch, gap / size)))
            }
        };
        spaced = false;
        generated = false;

        if start_new {
            if let Some(word) = current.take() {
                words.push(word);
            }
            cjk_before = cjk;
            cjk = is_cjk(glyph.ch);
            current = Some(Word {
                text: glyph.ch.to_string(),
                rect: glyph.rect,
                ink_rect: glyph.ink_rect,
                font_size: glyph.font_size,
                style: glyph.style,
                first_index: glyph.index,
                last_index: glyph.index,
            });
        } else if let Some(word) = current.as_mut() {
            cjk |= is_cjk(glyph.ch);
            word.text.push(glyph.ch);
            word.rect = Rect::new(
                word.rect.x0.min(glyph.rect.x0),
                word.rect.y0.min(glyph.rect.y0),
                word.rect.x1.max(glyph.rect.x1),
                word.rect.y1.max(glyph.rect.y1),
            );
            // Чернила слова — объединение чернил его знаков. Если хоть у
            // одного знака их нет, слово идёт по свободным границам.
            word.ink_rect = match (word.ink_rect, glyph.ink_rect) {
                (Some(a), Some(b)) => Some(Rect::new(
                    a.x0.min(b.x0),
                    a.y0.min(b.y0),
                    a.x1.max(b.x1),
                    a.y1.max(b.y1),
                )),
                _ => None,
            };
            word.font_size = word.font_size.max(glyph.font_size);
            // Буквы лигатуры после разворота идут с убывающими номерами.
            word.first_index = word.first_index.min(glyph.index);
            word.last_index = word.last_index.max(glyph.index);
        }
    }

    if let Some(word) = current {
        words.push(word);
    }
    words
}

/// Собирает слова в строки. Слова относятся к одной строке, если их
/// вертикальные центры расходятся меньше чем на половину кегля.
///
/// Слова строки идут в порядке чтения: у латиницы и кириллицы — слева
/// направо, у арабской или еврейской строки — справа налево
/// (`reading_order`).
pub fn group_lines(mut words: Vec<Word>) -> Vec<TextLine> {
    // Сверху вниз, внутри строки — слева направо.
    words.sort_by(|a, b| {
        let ay = (a.rect.y0 + a.rect.y1) / 2.0;
        let by = (b.rect.y0 + b.rect.y1) / 2.0;
        by.partial_cmp(&ay)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.rect.x0.partial_cmp(&b.rect.x0).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut lines: Vec<TextLine> = Vec::new();
    for word in words {
        let center = (word.rect.y0 + word.rect.y1) / 2.0;
        let tolerance = word.font_size.max(4.0) * 0.5;

        let target = lines.last_mut().filter(|line| {
            let line_center = (line.rect.y0 + line.rect.y1) / 2.0;
            (line_center - center).abs() <= tolerance
        });

        match target {
            Some(line) => {
                line.rect = Rect::new(
                    line.rect.x0.min(word.rect.x0),
                    line.rect.y0.min(word.rect.y0),
                    line.rect.x1.max(word.rect.x1),
                    line.rect.y1.max(word.rect.y1),
                );
                line.words.push(word);
            }
            None => lines.push(TextLine {
                rect: word.rect,
                words: vec![word],
            }),
        }
    }

    for line in lines.iter_mut() {
        line.words
            .sort_by(|a, b| a.rect.x0.partial_cmp(&b.rect.x0).unwrap_or(std::cmp::Ordering::Equal));
        let texts: Vec<&str> = line.words.iter().map(|w| w.text.as_str()).collect();
        let order = reading_order(&texts, " ");
        let mut slots: Vec<Option<Word>> = line.words.drain(..).map(Some).collect();
        line.words = order.into_iter().filter_map(|i| slots[i].take()).collect();
    }
    lines
}

/// Полный текст страницы, собранный по строкам.
///
/// Рамки слов и строк на выходе — в собственных координатах страницы, как и
/// прежде: их ждут ссылки, таблицы, сравнение версий.
pub fn page_text_lines(page: &PdfPage) -> AppResult<Vec<TextLine>> {
    let glyphs = page_glyphs(page)?;
    Ok(lines_by_direction(glyphs, Direction::upright(page_rotation(page))))
}

/// Строки страницы вместе с начертанием слов — для экспорта в Markdown.
pub fn page_text_lines_with_style(page: &PdfPage) -> AppResult<Vec<TextLine>> {
    let glyphs = page_glyphs_with_style(page)?;
    Ok(lines_by_direction(glyphs, Direction::upright(page_rotation(page))))
}

/// Строки страницы и границы колонок — тем же проходом, что и
/// [`page_text_lines`]: второй проход по глифам стоил бы лишнего открытия
/// документа.
pub fn page_text_lines_with_columns(page: &PdfPage) -> AppResult<(Vec<TextLine>, Vec<Rect>)> {
    page_text_lines_with_columns_in(page, &[], &[])
}

/// Строки страницы и границы колонок — с учётом регионов по заливкам.
///
/// Регионы помечают слова таблиц: без них узкие столбцы таблицы становятся
/// текстовыми колонками, и выделение по строке цепляет заголовки столбцов.
pub fn page_text_lines_with_columns_in(
    page: &PdfPage,
    regions: &[regions::Region],
    grids: &[regions::TableRegion],
) -> AppResult<(Vec<TextLine>, Vec<Rect>)> {
    let glyphs = page_glyphs(page)?;
    Ok(lines_by_direction_with_columns_in(
        glyphs,
        Direction::upright(page_rotation(page)),
        regions,
        grids,
    ))
}

/// Собирает строки с учётом направления текста.
///
/// Символы делятся по направлению базовой линии, и каждая группа собирается
/// в своей системе — той, где её текст идёт слева направо. Тогда строка,
/// которая в файле идёт вдоль оси Y, а на экране — как обычно, остаётся одной
/// строкой. У горизонтального текста эта система совпадает с собственной, и
/// обычная страница разбирается ровно так же, как до появления направлений.
///
/// Порядок групп: сначала текст, стоящий на экране прямо, — его и читают;
/// повёрнутые подписи на полях идут следом, крупные группы раньше мелких.
pub fn lines_by_direction(glyphs: Vec<Glyph>, upright: Direction) -> Vec<TextLine> {
    lines_by_direction_with_columns(glyphs, upright).0
}

/// Строки страницы и границы колонок — тем же проходом.
///
/// Границы колонок нужны просмотрщику: по ним он подгоняет масштаб под
/// ширину колонки и центрирует её.
pub fn lines_by_direction_with_columns(
    glyphs: Vec<Glyph>,
    upright: Direction,
) -> (Vec<TextLine>, Vec<Rect>) {
    lines_by_direction_with_columns_in(glyphs, upright, &[], &[])
}

/// Строки и границы колонок — с учётом регионов по заливкам.
///
/// Регионы приходят в собственных координатах страницы и переводятся в
/// систему строки тем же поворотом, что и слова: иначе таблица на повёрнутой
/// странице нашлась бы не там, где она нарисована.
pub fn lines_by_direction_with_columns_in(
    glyphs: Vec<Glyph>,
    upright: Direction,
    regions: &[regions::Region],
    grids: &[regions::TableRegion],
) -> (Vec<TextLine>, Vec<Rect>) {
    let mut groups: Vec<(Direction, Vec<Glyph>)> =
        Direction::ALL.iter().map(|&d| (d, Vec::new())).collect();
    for mut glyph in glyphs {
        glyph.rect = glyph.direction.to_line_space(glyph.rect);
        groups[glyph.direction as usize].1.push(glyph);
    }
    groups.retain(|(_, glyphs)| !glyphs.is_empty());
    groups.sort_by_key(|(direction, glyphs)| (*direction != upright, std::cmp::Reverse(glyphs.len())));

    let mut lines = Vec::new();
    let mut columns: Vec<Rect> = Vec::new();
    for (direction, glyphs) in groups {
        let mut group = group_lines(group_words(&glyphs));
        // Настоящие ячейки по заливкам: слова внутри ячейки не ищут ни
        // межколонников, ни виртуальных столбцов — ячейка важнее догадок.
        let mut tables = filled_tables(grids, direction, &group);
        // Слова, занятые уже найденными таблицами. Список растёт по мере
        // поиска: иначе две таблицы занимают одно слово, и слой отдаёт его
        // дважды — второй раз в строке соседней ячейки. Выделение по словам
        // тогда захватывает чужое, а копирование повторяет слова.
        let mut taken: Vec<(usize, usize)> = refs_of(&tables);
        // Таблицы страницы: их слова не ищут колонок, а читаются построчно.
        // Слова занятые настоящими ячейками, из них убираются: иначе слой
        // отдаст их дважды.
        let by_rows = detect_tables(&group, &taken);
        taken.extend(refs_of(&by_rows));
        tables.extend(by_rows);
        // Таблицы по заливкам — те же, что видит перевод. Слова, занятые
        // таблицей по строкам, из них убираются: иначе слой отдаст их дважды.
        let by_fills = fill_tables(regions, direction, &group, &taken);
        taken.extend(refs_of(&by_fills));
        tables.extend(by_fills);
        let mut group_columns = split_columns(&mut group, &tables);
        for rect in group_columns.iter_mut() {
            *rect = direction.from_line_space(*rect);
        }
        columns.extend(group_columns);
        // Одно слово — одно место в слое.
        group = dedup_words(group);
        for mut line in group {
            line.rect = direction.from_line_space(line.rect);
            for word in line.words.iter_mut() {
                word.rect = direction.from_line_space(word.rect);
                if let Some(ink) = word.ink_rect.as_mut() {
                    *ink = direction.from_line_space(*ink);
                }
            }
            lines.push(line);
        }
    }
    (lines, columns)
}

/// Одно слово — одно место в слое.
///
/// Таблицу находят двумя способами — по сетке и по заливкам, — и её слова
/// попадают в слой дважды: второй раз в строке соседней ячейки. Выделение по
/// словам тогда тянет за собой чужое, а копирование повторяет слова. Совпадение
/// по тексту и рамке — это одно и то же слово, а не два.
fn dedup_words(lines: Vec<TextLine>) -> Vec<TextLine> {
    let mut seen: HashSet<(String, i32, i32, i32, i32)> = HashSet::new();
    let mut out: Vec<TextLine> = Vec::with_capacity(lines.len());
    for mut line in lines {
        let mut kept: Vec<Word> = Vec::with_capacity(line.words.len());
        for word in line.words.drain(..) {
            let key = (
                word.text.clone(),
                (word.rect.x0 * 10.0).round() as i32,
                (word.rect.y0 * 10.0).round() as i32,
                (word.rect.x1 * 10.0).round() as i32,
                (word.rect.y1 * 10.0).round() as i32,
            );
            if seen.insert(key) {
                kept.push(word);
            }
        }
        if kept.is_empty() {
            continue;
        }
        let rect = rect_of(&kept);
        line.words = kept;
        line.rect = rect;
        out.push(line);
    }
    out
}

/// Таблица страницы: ячейки в табличном порядке.
///
/// Ядро читает страницу колонками, а таблицу не знает: узкие правые
/// столбцы таблицы принимаются за текстовые колонки, и при протяжке
/// выделения по строке в буфер попадают заголовки пройденных столбцов.
/// Таблица читается построчно: сначала строка, потом её ячейки слева
/// направо.
#[derive(Debug, Clone)]
struct TableGrid {
    /// Габарит таблицы.
    rect: Rect,
    /// Ячейки: строка, столбец, рамка и слова.
    cells: Vec<TableCell>,
}

/// Ячейка таблицы.
#[derive(Debug, Clone)]
struct TableCell {
    /// Номер строки таблицы — сверху вниз.
    row: usize,
    /// Номер столбца — слева направо.
    col: usize,
    /// Рамка ячейки.
    rect: Rect,
    /// Слова ячейки: номер строки текстового слоя и номер слова в ней.
    refs: Vec<(usize, usize)>,
}

/// Края ячеек одного столбца совпадают в этих пределах.
const CELL_COL_TOLERANCE: f32 = 2.0;

/// Таблицы страницы по строкам текста.
///
/// Ищутся ячейки, выровненные по столбцам: так находится и таблица без
/// заливок, и список сокращений, и таблица с узкими правыми столбцами —
/// то, что иначе читается как текстовые колонки.
fn detect_tables(lines: &[TextLine], taken: &[(usize, usize)]) -> Vec<TableGrid> {
    let rows: Vec<regions::BorderlessRow> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let skip: Vec<usize> = taken
                .iter()
                .filter(|(line_index, _)| *line_index == index)
                .map(|(_, word)| *word)
                .collect();
            probe_row(line, &skip)
        })
        .collect();
    // Таблицы страницы: коридоры прежде сетки. Коридор режет строки по
    // настоящим промежуткам между ячейками, а сетка — по совпадению левых
    // краёв; и у коридора ячейка целиком, а у сетки — по кускам.
    let found = regions::page_tables(&rows);
    found.into_iter()
        .filter_map(|region| grid_of(region, lines))
        .map(|mut table| {
            // Слова настоящей ячейки ячейке по выравниванию не достаются:
            // ячейка важнее догадки, иначе слой отдаст их дважды.
            for cell in table.cells.iter_mut() {
                cell.refs.retain(|refs| !taken.contains(refs));
            }
            table.cells.retain(|cell| !cell.refs.is_empty());
            table
        })
        .filter(|table| table.cells.len() >= 4)
        .collect()
}

/// Строка текста в виде строки для детектора таблиц.
///
/// Слова занятые настоящими ячейками (`skip`) пропускаются: внутри ячейки
/// столбцов быть не может, а совпадение X у знаков «>» разрезало бы её на
/// виртуальные столбцы.
fn probe_row(line: &TextLine, skip: &[usize]) -> regions::BorderlessRow {
    regions::BorderlessRow {
        words: line
            .words
            .iter()
            .enumerate()
            .filter(|(index, _)| !skip.contains(index))
            .map(|(_, word)| regions::BorderlessWord {
                rect: word.rect,
                size: word.font_size,
                chars: word.text.chars().count(),
            })
            .collect(),
        text: line.text(),
    }
}

/// Строки страницы для детектора таблиц: слова с рамками и кеглем.
///
/// Тот же вид строки, что у детектора таблиц, — иначе редактор и слой страницы
/// смотрели бы на таблицу разными глазами.
pub(crate) fn probe_rows_of(lines: &[TextLine]) -> Vec<regions::BorderlessRow> {
    lines.iter().map(|line| probe_row(line, &[])).collect()
}

/// Таблица по региону: ячейки с номерами строк и столбцов и слова в них.
fn grid_of(region: regions::Region, lines: &[TextLine]) -> Option<TableGrid> {
    if region.cells.len() < 4 {
        return None;
    }
    // Номера строк: ячейки по пересечению, сверху вниз. Ячейка, занятая
    // несколькими строками, выше соседних и по середине не совпадает ни с
    // одной: по середине строки таблицы не найти.
    let mut row_of = vec![0usize; region.cells.len()];
    for (row, members) in regions::cell_rows(&region.cells).iter().enumerate() {
        for index in members {
            row_of[*index] = row;
        }
    }
    // Номера столбцов: ячейки по горизонтали, слева направо.
    let mut by_width: Vec<usize> = (0..region.cells.len()).collect();
    by_width.sort_by(|a, b| {
        region.cells[*a]
            .rect
            .x0
            .partial_cmp(&region.cells[*b].rect.x0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut col_of = vec![0usize; region.cells.len()];
    let mut cols: Vec<(f32, usize)> = Vec::new();
    for index in by_width {
        let x0 = region.cells[index].rect.x0;
        match cols
            .iter_mut()
            .find(|(x, _)| (x - x0).abs() <= CELL_COL_TOLERANCE)
        {
            Some((x, col)) => {
                *x = (*x + x0) / 2.0;
                col_of[index] = *col;
            }
            None => {
                let col = cols.len();
                cols.push((x0, col));
                col_of[index] = col;
            }
        }
    }
    // Слова в ячейки.
    let mut cells: Vec<TableCell> = (0..region.cells.len())
        .map(|index| TableCell {
            row: row_of[index],
            col: col_of[index],
            rect: region.cells[index].rect,
            refs: Vec::new(),
        })
        .collect();
    for (line_index, line) in lines.iter().enumerate() {
        for (word_index, word) in line.words.iter().enumerate() {
            let center_x = (word.rect.x0 + word.rect.x1) / 2.0;
            let center_y = (word.rect.y0 + word.rect.y1) / 2.0;
            let target = cells.iter_mut().find(|cell| {
                center_x >= cell.rect.x0
                    && center_x <= cell.rect.x1
                    && center_y >= cell.rect.y0
                    && center_y <= cell.rect.y1
            });
            if let Some(cell) = target {
                cell.refs.push((line_index, word_index));
                continue;
            }
            // Слово, чьи чернила по большей части лежат в таблице, — тоже её.
            let ink = word.ink_rect.unwrap_or(word.rect);
            if share(region.rect, ink) >= 0.6 {
                // Запасное правило берёт только ту ячейку, к которой слово
                // примыкает: соседний столбец ячейку не занимает.
                //
                // Раньше здесь бралась ближайшая ячейка вообще. Из-за этого
                // ячейка вбирала слова соседнего столбца, её текст
                // получался сшитым из двух столбцов, а сам текст ячейки
                // рвался на обрывки. В редакторе такой обрывок рисуется
                // рамкой поверх соседних ячеек — текст съезжал.
                let mut best: Option<(f32, usize)> = None;
                for (index, cell) in cells.iter().enumerate() {
                    if share(cell.rect, ink) <= 0.0 {
                        continue;
                    }
                    let gap = distance(ink, cell.rect);
                    if best.map_or(true, |(nearest, _)| gap < nearest) {
                        best = Some((gap, index));
                    }
                }
                if let Some((_, index)) = best {
                    cells[index].refs.push((line_index, word_index));
                }
            }
        }
    }
    cells.retain(|cell| !cell.refs.is_empty());
    if cells.len() < 4 {
        return None;
    }
    let rect = cells
        .iter()
        .map(|cell| cell.rect)
        .reduce(|a, b| {
            Rect::new(
                a.x0.min(b.x0),
                a.y0.min(b.y0),
                a.x1.max(b.x1),
                a.y1.max(b.y1),
            )
        })
        .expect("ячейки есть");
    Some(TableGrid { rect, cells })
}

/// Регион в системе строки: тот же поворот, что и у слов.
fn region_in_line_space(region: &regions::Region, direction: Direction) -> regions::Region {
    regions::Region {
        kind: region.kind,
        rect: direction.to_line_space(region.rect),
        cells: region
            .cells
            .iter()
            .map(|cell| regions::Cell {
                rect: direction.to_line_space(cell.rect),
                slot: direction.to_line_space(cell.slot),
                fill: cell.fill,
                skip_translate: cell.skip_translate,
            })
            .collect(),
    }
}

/// Таблицы по заливкам — без слов, занятых таблицей по строкам.
///
/// Один и тот же столбец виден и по заливкам, и по выравниванию. Если оставить
/// обе таблицы, слова попадут в слой дважды.
fn fill_tables(
    regions: &[regions::Region],
    direction: Direction,
    group: &[TextLine],
    taken: &[(usize, usize)],
) -> Vec<TableGrid> {
    let mut out = Vec::new();
    for region in regions {
        let Some(mut table) = grid_of(region_in_line_space(region, direction), group) else {
            continue;
        };
        for cell in table.cells.iter_mut() {
            cell.refs.retain(|refs| !taken.contains(refs));
        }
        table.cells.retain(|cell| !cell.refs.is_empty());
        if table.cells.len() < 4 {
            continue;
        }
        out.push(table);
    }
    out
}

/// Таблицы по настоящим ячейкам: сетка, найденная по заливкам.
///
/// Слова относятся к ячейке по центру: попали внутрь — значит, её. Ячейка
/// важнее догадок по выравниванию, поэтому слова, попавшие в ячейку, из
/// таблиц по строкам убираются, а сама ячейка читается построчно: сначала
/// строка, потом её ячейки слева направо.
fn filled_tables(
    grids: &[regions::TableRegion],
    direction: Direction,
    lines: &[TextLine],
) -> Vec<TableGrid> {
    let mut out: Vec<TableGrid> = Vec::new();
    for grid in grids {
        let mut cells: Vec<TableCell> = grid
            .cells
            .iter()
            .map(|cell| TableCell {
                row: cell.row,
                col: cell.col,
                rect: direction.to_line_space(cell.rect),
                refs: Vec::new(),
            })
            .collect();
        if cells.is_empty() {
            continue;
        }
        for (line_index, line) in lines.iter().enumerate() {
            for (word_index, word) in line.words.iter().enumerate() {
                // Ячейка — по площади пересечения: слово, перекрывающее
                // границу, принадлежит той ячейке, где больше его текста.
                // По центру такое слово уезжало к соседу или теряло ячейку
                // вовсе, и группа ячейки рвалась надвое.
                let Some(index) = cell_by_overlap(&cells, word.rect) else {
                    continue;
                };
                cells[index].refs.push((line_index, word_index));
            }
        }
        cells.retain(|cell| !cell.refs.is_empty());
        if cells.is_empty() {
            continue;
        }
        let rect = cells
            .iter()
            .map(|cell| cell.rect)
            .reduce(|a, b| {
                Rect::new(
                    a.x0.min(b.x0),
                    a.y0.min(b.y0),
                    a.x1.max(b.x1),
                    a.y1.max(b.y1),
                )
            })
            .expect("ячейки есть");
        out.push(TableGrid { rect, cells });
    }
    out
}

/// Строки ячейки: слова делятся по перекрытию высоты.
///
/// Ячейка многострочная — в ней несколько строк текста, и они должны идти
/// подряд: сначала верхняя, потом нижняя. Слова одной строки — слева направо.
fn rows_of_cell(words: Vec<Word>) -> Vec<Vec<Word>> {
    let mut sorted = words;
    sorted.sort_by(|a, b| {
        b.rect
            .y1
            .partial_cmp(&a.rect.y1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.rect
                    .x0
                    .partial_cmp(&b.rect.x0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let mut rows: Vec<Vec<Word>> = Vec::new();
    for word in sorted {
        let same = rows
            .iter()
            .position(|row| row.first().map(|first| same_row(first, &word)).unwrap_or(false));
        match same {
            Some(index) => rows[index].push(word),
            None => rows.push(vec![word]),
        }
    }
    for row in rows.iter_mut() {
        row.sort_by(|a, b| {
            a.rect
                .x0
                .partial_cmp(&b.rect.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    rows
}

/// Одной строке ли принадлежат два слова: по перекрытию высоты.
fn same_row(a: &Word, b: &Word) -> bool {
    let top = a.rect.y0.max(b.rect.y0);
    let bottom = a.rect.y1.min(b.rect.y1);
    let common = bottom - top;
    common >= 0.5 * a.rect.height().min(b.rect.height())
}

/// Площадь пересечения двух прямоугольников.
fn overlap_area(a: Rect, b: Rect) -> f32 {
    let width = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let height = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    width * height
}

/// Ячейка, в которую слово попало больше всего.
///
/// Площадь пересечения, а не центр: слово, перекрывающее границу, делится
/// между соседями, и принадлежит той ячейке, где больше его текста. По
/// центру такое слово уезжало к соседу или теряло ячейку вовсе — и группа
/// ячейки рвалась надвое.
fn cell_by_overlap(cells: &[TableCell], rect: Rect) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for (index, cell) in cells.iter().enumerate() {
        let share = share_in_cell(rect, cell.rect);
        if share < CELL_SHARE {
            continue;
        }
        if best.map(|(value, _)| share > value).unwrap_or(true) {
            best = Some((share, index));
        }
    }
    best.map(|(_, index)| index)
}

/// Доля слова, попавшая в ячейку.
///
/// Меньше половины — ячейка лишь задела слово краем, и слово ей не
/// принадлежит. Вертикальный текст на поле рядом с плашкой задевал её на
/// треть слова — и тянул за собой ячейку: текст с поля читался как
/// содержимое плашки. Половина — граница: слово на шве ячеек ещё принадлежит
/// одной из них, а задевшее ячейку краем — уже нет.
fn share_in_cell(word: Rect, cell: Rect) -> f32 {
    let area = word.width() * word.height();
    if area <= 0.0 {
        return 0.0;
    }
    overlap_area(word, cell) / area
}

/// Какая доля слова должна попасть в ячейку, чтобы слово ей принадлежало.
const CELL_SHARE: f32 = 0.5;

/// Ячейка таблицы, в которой стоит слово.
///
/// Вместе с рамкой ячейки в координатах страницы: по ней интерфейс кладёт
/// контейнер ячейки, и курсор в пустом поле ячейки не проваливается в
/// строку под ней.
fn cell_of(
    grids: &[regions::TableRegion],
    rect: Rect,
    to_display: &impl Fn(f32, f32) -> (f32, f32),
) -> Option<TableCellRef> {
    // Ячейка выбирается по площади пересечения — тем же правилом, что и в
    // потоке таблицы. По центру слова слово на границе уезжало к соседу или
    // теряло ячейку вовсе, и контейнер ячейки рвался надвое. Но ячейка должна
    // накрывать не меньше половины слова: текст, лишь задевший её краем, ей
    // не принадлежит.
    let mut best: Option<(f32, usize, usize)> = None;
    for (index, grid) in grids.iter().enumerate() {
        for (cell_index, cell) in grid.cells.iter().enumerate() {
            let share = share_in_cell(rect, cell.rect);
            if share < CELL_SHARE {
                continue;
            }
            if best.map(|(value, _, _)| share > value).unwrap_or(true) {
                best = Some((share, index, cell_index));
            }
        }
    }
    let (_, index, cell_index) = best?;
    let cell = &grids[index].cells[cell_index];
    let (ax, ay) = to_display(cell.rect.x0, cell.rect.y1);
    let (bx, by) = to_display(cell.rect.x1, cell.rect.y0);
    Some(TableCellRef {
        table_id: index as u32 + 1,
        row: cell.row,
        col: cell.col,
        bbox: CellBox {
            left: ax.min(bx),
            top: ay.min(by),
            width: (bx - ax).abs(),
            height: (by - ay).abs(),
        },
    })
}

/// Доля площади внутреннего прямоугольника, лежащая внутри внешнего.
fn share(outer: Rect, inner: Rect) -> f32 {
    let width = (outer.x1.min(inner.x1) - outer.x0.max(inner.x0)).max(0.0);
    let height = (outer.y1.min(inner.y1) - outer.y0.max(inner.y0)).max(0.0);
    let area = (inner.width() * inner.height()).max(0.01);
    width * height / area
}

/// Насколько прямоугольник далеко от другого.
fn distance(a: Rect, b: Rect) -> f32 {
    let dx = (a.x0 - b.x1).max(b.x0 - a.x1).max(0.0);
    let dy = (a.y0 - b.y1).max(b.y0 - a.y1).max(0.0);
    (dx * dx + dy * dy).sqrt()
}

/// Рамка группы слов.
fn rect_of(words: &[Word]) -> Rect {
    words
        .iter()
        .map(|word| word.rect)
        .reduce(|a, b| {
            Rect::new(
                a.x0.min(b.x0),
                a.y0.min(b.y0),
                a.x1.max(b.x1),
                a.y1.max(b.y1),
            )
        })
        .expect("слова не пусты")
}

/// Строка из группы слов.
fn line_of(words: &[Word]) -> TextLine {
    TextLine {
        rect: rect_of(words),
        words: words.to_vec(),
    }
}

/// В какой колонке стоит таблица.
///
/// Таблица на всю ширину (заголовок, широкая врезка) — перед колонками или
/// после них, по вертикали. Таблица в колонке — в своей.
fn column_for_table(
    split: &columns::Split,
    band: usize,
    index: usize,
    rect: Rect,
    rows: &[usize],
) -> usize {
    let spans = split.gutters_of(band).iter().any(|gutter| {
        rect.x0 < gutter.x0 - 0.5 && rect.x1 > gutter.x1 + 0.5
    });
    if !spans {
        return split.column_at(band, rect.x0);
    }
    // Последняя строка колонок полосы — строка, разорванная межколонником.
    // Строки самой таблицы не в счёт: первая строка таблицы может разорваться
    // межколонником, и тогда таблица встала бы перед колонками — между
    // левой и правой, и выделение через колонки цепляло бы её.
    let mut last_split = None;
    for row in 0..split.breaks.len() {
        if split.band_of(row) == band && !split.breaks[row].is_empty() && !rows.contains(&row) {
            last_split = Some(row);
        }
    }
    match last_split {
        Some(last) if index > last => split.columns_of(band),
        _ => 0,
    }
}

/// Слова, занятые таблицами: каждое слово достаётся слою один раз.
///
/// Список растёт по мере поиска таблиц: найденная таблица забирает слова,
/// и следующая их уже не получает. Иначе слово попадёт в слой дважды — из
/// двух разных таблиц, — и порядок чтения разорвётся.
fn refs_of(tables: &[TableGrid]) -> Vec<(usize, usize)> {
    tables
        .iter()
        .flat_map(|table| table.cells.iter().flat_map(|cell| cell.refs.iter().copied()))
        .collect()
}

/// Пометка таблицы у каждого слова: `0` — обычный текст, `n` — таблица
/// `n` (нумерация с единицы).
///
/// По этой пометке колоночный детектор понимает, где начинается и кончается
/// таблица: промежуток внутри одной таблицы межколонником не считается.
fn table_ids(lines: &[TextLine], tables: &[TableGrid]) -> Vec<Vec<u32>> {
    let mut ids: Vec<Vec<u32>> = lines
        .iter()
        .map(|line| vec![0u32; line.words.len()])
        .collect();
    for (table_index, table) in tables.iter().enumerate() {
        for cell in &table.cells {
            for &(line_index, word_index) in &cell.refs {
                if let Some(slot) = ids
                    .get_mut(line_index)
                    .and_then(|row| row.get_mut(word_index))
                {
                    *slot = table_index as u32 + 1;
                }
            }
        }
    }
    ids
}

/// Сколько таблиц найдено на странице: только замеру.
///
/// Сами таблицы — внутреннее дело ядра: наружу они не показываются.
pub fn tables_count(lines: &[TextLine]) -> usize {
    detect_tables(lines, &[]).len()
}

/// План колонок страницы — с учётом таблиц.
///
/// Тот же расчёт, что и в `split_columns`, но без перестановки строк: нужен
/// замеру, который смотрит на страницу глазами пользователя.
pub fn columns_plan(lines: &[TextLine]) -> columns::Split {
    let tables = detect_tables(lines, &[]);
    let rows: Vec<Vec<columns::Item>> = lines
        .iter()
        .map(|line| {
            line.words
                .iter()
                .map(|word| columns::Item::new(word.rect, word.font_size))
                .collect()
        })
        .collect();
    let ids = table_ids(lines, &tables);
    columns::plan_with_tables(&rows, &ids)
}

/// Разрывает строки по колонкам и переставляет их по колонкам.
///
/// Строка из двух колонок — дефект сборки: слова обеих колонок стоят на одной
/// базовой линии и склеились в одну строку. Разрыв возвращает строку в
/// границы колонки, а перестановка — порядок чтения: сначала левая колонка,
/// потом правая. Страница, где колонок не нашлось, разбирается как раньше.
///
/// Возвращает рамки колонок — по ним просмотрщик подгоняет масштаб под
/// ширину колонки.
fn split_columns(lines: &mut Vec<TextLine>, tables: &[TableGrid]) -> Vec<Rect> {
    // Пометка таблицы у каждого слова: промежуток внутри таблицы
    // межколонником не считается, иначе узкие столбцы таблицы станут
    // текстовыми колонками.
    let ids = table_ids(lines, tables);
    let rows: Vec<Vec<columns::Item>> = lines
        .iter()
        .map(|line| {
            line.words
                .iter()
                .map(|word| columns::Item::new(word.rect, word.font_size))
                .collect()
        })
        .collect();
    let split = columns::plan_with_tables(&rows, &ids);
    if split.count < 2 && tables.is_empty() {
        return Vec::new();
    }

    // Разрыв строк по колонкам. Вместе с частью помним номер исходной
    // строки: по нему известно, в какой полосе страницы строка живёт.
    let mut parts: Vec<(usize, TextLine)> = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        // Слова таблицы уходят в таблицу, в строку попадает остальное.
        let free: Vec<usize> = (0..line.words.len())
            .filter(|word| ids[index][*word] == 0)
            .collect();
        if free.is_empty() {
            continue;
        }
        let free_words: Vec<Word> = free
            .iter()
            .map(|word| line.words[*word].clone())
            .collect();
        // Разрывы считаются по словам строки, а режутся по свободным:
        // индексы пересчитываются.
        let mut breaks: Vec<usize> = Vec::new();
        for &at in &split.breaks[index] {
            if at == 0 {
                continue;
            }
            let position = free.iter().filter(|word| **word < at).count();
            if position == 0 || position >= free_words.len() {
                continue;
            }
            breaks.push(position);
        }
        breaks.sort_unstable();
        breaks.dedup();
        if breaks.is_empty() {
            parts.push((index, line_of(&free_words)));
            continue;
        }
        let mut start = 0;
        for &at in &breaks {
            push_part(&mut parts, index, &free_words[start..at]);
            start = at;
        }
        push_part(&mut parts, index, &free_words[start..]);
    }

    // Порядок чтения: полоса за полосой, внутри полосы — колонка за колонкой.
    // Сортировка устойчивая — внутри колонки строки остаются в прежнем
    // порядке.
    //
    // Строка, идущая через колонки (заголовок на всю ширину, колонтитул), в
    // колонку не входит: по вертикали её относят либо к началу полосы, либо
    // к концу — иначе колонтитул встал бы в середину текста.
    let mut keyed: Vec<(usize, usize, usize, (usize, usize), bool, TextLine)> = parts
        .into_iter()
        .map(|(index, line)| {
            let band = split.band_of(index);
            let column = column_in_band(&split, band, index, &line);
            (band, column, index, (0usize, 0usize), false, line)
        })
        .collect();
    // Таблица — единый блок на своей высоте: ячейки идут построчно, слева
    // направо. Заголовок таблицы не попадёт в выделение строки данных.
    for table in tables {
        let mut cells: Vec<&TableCell> = table.cells.iter().collect();
        cells.sort_by(|a, b| a.row.cmp(&b.row).then(a.col.cmp(&b.col)));
        let mut rows_of_table: Vec<usize> = cells
            .iter()
            .flat_map(|cell| cell.refs.iter().map(|(line, _)| *line))
            .collect();
        rows_of_table.sort_unstable();
        rows_of_table.dedup();
        let first_line = rows_of_table.first().copied().unwrap_or(0);
        let band = split.band_of(first_line);
        let column = column_for_table(&split, band, first_line, table.rect, &rows_of_table);
        for (sub, cell) in cells.into_iter().enumerate() {
            let words: Vec<Word> = cell
                .refs
                .iter()
                .filter_map(|(line, word)| lines[*line].words.get(*word).cloned())
                .collect();
            if words.is_empty() {
                continue;
            }
            // Строки ячейки идут подряд: сначала верхняя, потом нижняя. Сама
            // ячейка стоит на высоте всей таблицы, а не своей строки: иначе
            // многострочная ячейка развалилась бы на куски, разнесённые
            // строками соседних столбцов.
            for (row, row_words) in rows_of_cell(words).into_iter().enumerate() {
                let rect = rect_of(&row_words);
                keyed.push((
                    band,
                    column,
                    first_line,
                    (sub, row),
                    true,
                    TextLine {
                        words: row_words,
                        rect,
                    },
                ));
            }
        }
    }
    keyed.sort_by_key(|(band, column, index, sub, _, _)| (*band, *column, *index, *sub));

    // Рамки колонок: объединение рамок их строк. По ним просмотрщик
    // подгоняет масштаб под ширину колонки.
    let mut boxes: Vec<(usize, usize, Rect)> = Vec::new();
    for (band, column, _, _, table, line) in keyed.iter() {
        if *table {
            // Ячейка таблицы — не колонка текста.
            continue;
        }
        if *column >= split.columns_of(*band) {
            // Строка во всю ширину — в колонку не входит.
            continue;
        }
        if split.columns_of(*band) < 2 {
            // Полоса без колонок: блок во всю ширину (таблица, врезка).
            // Её строки — не колонки, и рамка шириной во весь лист только
            // мешала бы выбирать колонку под курсором.
            continue;
        }
        if spans_gutter(&split, *band, line) {
            // Строка, перекрывающая межколонник (заголовок на всю ширину,
            // широкая таблица), в рамку колонки тоже не входит. Раньше
            // заголовок попадал в колонку 0, и та растягивалась на весь лист:
            // подгонка под колонку вставала по ширине всей страницы, а по
            // правой колонке выбрать было нечего.
            continue;
        }
        boxes.push((*band, *column, line.rect));
    }
    let mut columns: Vec<Rect> = Vec::new();
    let mut current: Option<(usize, usize)> = None;
    let mut rect: Option<Rect> = None;
    for (band, column, box_) in boxes {
        match current {
            Some((b, c)) if b == band && c == column => {
                if let Some(value) = rect.as_mut() {
                    *value = Rect::new(
                        value.x0.min(box_.x0),
                        value.y0.min(box_.y0),
                        value.x1.max(box_.x1),
                        value.y1.max(box_.y1),
                    );
                }
            }
            _ => {
                if let Some(value) = rect {
                    columns.push(value);
                }
                current = Some((band, column));
                rect = Some(box_);
            }
        }
    }
    if let Some(value) = rect {
        columns.push(value);
    }

    // Рамки полос одной колонки сливаются в одну.
    //
    // Страница режется на полосы, и в каждой полосе колонки свои: на
    // статье с широкой таблицей посередине их было бы по две на колонку, и
    // подгонка под «колонку» выбирала бы половину. Сливаем рамки с
    // одинаковыми краями — по ширине набора колонки они совпадают.
    let mut merged: Vec<Rect> = Vec::new();
    for rect in columns {
        match merged
            .iter_mut()
            .find(|other| (other.x0 - rect.x0).abs() <= 3.0 && (other.x1 - rect.x1).abs() <= 3.0)
        {
            Some(other) => {
                *other = Rect::new(
                    other.x0.min(rect.x0),
                    other.y0.min(rect.y0),
                    other.x1.max(rect.x1),
                    other.y1.max(rect.y1),
                );
            }
            None => merged.push(rect),
        }
    }
    merged.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));

    *lines = keyed
        .into_iter()
        .map(|(_, _, _, _, _, line)| line)
        .collect();
    merged
}

/// Номер колонки части строки внутри её полосы.
///
/// Строка, перекрывающая колонки, в колонку не входит: если она ниже всех
/// разорванных строк полосы (колонтитул), её место — после колонок; выше
/// (заголовок) — перед ними.
fn column_in_band(split: &columns::Split, band: usize, index: usize, line: &TextLine) -> usize {
    let spans = spans_gutter(split, band, line);
    if !spans {
        return split.column_at(band, line.rect.x0);
    }
    let mut last_split = None;
    for row in 0..split.breaks.len() {
        if split.band_of(row) == band && !split.breaks[row].is_empty() {
            last_split = Some(row);
        }
    }
    match last_split {
        Some(last) if index > last => split.columns_of(band),
        _ => 0,
    }
}

/// Перекрывает ли строка межколонник своей полосы.
///
/// Такая строка идёт во всю ширину полосы: заголовок, колонтитул, широкая
/// таблица. В колонку она не входит — ни в порядке чтения, ни в рамку.
fn spans_gutter(split: &columns::Split, band: usize, line: &TextLine) -> bool {
    split
        .gutters_of(band)
        .iter()
        .any(|gutter| line.rect.x0 < gutter.x1 && line.rect.x1 > gutter.x0)
}

/// Добавляет часть строки — с её рамкой.
fn push_part(parts: &mut Vec<(usize, TextLine)>, index: usize, words: &[Word]) {
    if words.is_empty() {
        return;
    }
    let rect = words
        .iter()
        .map(|word| word.rect)
        .reduce(|a, b| {
            Rect::new(
                a.x0.min(b.x0),
                a.y0.min(b.y0),
                a.x1.max(b.x1),
                a.y1.max(b.y1),
            )
        })
        .expect("слова не пусты");
    parts.push((
        index,
        TextLine {
            words: words.to_vec(),
            rect,
        },
    ));
}

/// Поворот страницы при показе, в градусах по часовой стрелке.
pub fn page_rotation(page: &PdfPage) -> i64 {
    match page.rotation() {
        Ok(PdfPageRenderRotation::Degrees90) => 90,
        Ok(PdfPageRenderRotation::Degrees180) => 180,
        Ok(PdfPageRenderRotation::Degrees270) => 270,
        _ => 0,
    }
}

/// Страница в том виде, в каком её видно на экране.
///
/// ## Зачем отдельным типом
///
/// PDFium отдаёт рамки объектов в **собственном** пространстве страницы:
/// начало в левом нижнем углу, поворот `/Rotate` не применён. А размеры
/// страницы он отдаёт уже **развёрнутые** — те, что видны на экране. Смешать
/// их легко, и тогда на повёрнутых страницах текстовый слой уезжает в
/// сторону. Пересчёт лежит здесь, в одном месте: и слой текста, и поиск
/// рисунков (`ops::crossref`) считают по нему одному.
#[derive(Debug, Clone, Copy)]
pub struct PageDisplay {
    /// Поворот страницы при показе, в градусах по часовой стрелке.
    pub rotation: i64,
    /// Ширина в собственных координатах страницы.
    pub own_width: f32,
    /// Высота в собственных координатах страницы.
    pub own_height: f32,
    /// Ширина, которую видно на экране.
    pub width: f32,
    /// Высота, которую видно на экране.
    pub height: f32,
}

impl PageDisplay {
    /// Размеры страницы и её поворот.
    pub fn of(page: &PdfPage) -> Self {
        let width = page.width().value;
        let height = page.height().value;
        let rotation = page_rotation(page);
        // Размер в собственных координатах страницы: у четверти поворота
        // стороны меняются местами.
        let (own_width, own_height) = if rotation == 90 || rotation == 270 {
            (height, width)
        } else {
            (width, height)
        };
        Self {
            rotation,
            own_width,
            own_height,
            width,
            height,
        }
    }

    /// Точка собственных координат страницы → точка экрана.
    ///
    /// Обратное преобразование к тому, что делает разметка при записи в файл
    /// (`ops::annotate::display_to_pdf`).
    pub fn to_display(&self, x: f32, y: f32) -> (f32, f32) {
        match self.rotation {
            90 => (y, x),
            180 => (self.own_width - x, y),
            270 => (self.own_height - y, self.own_width - x),
            _ => (x, self.own_height - y),
        }
    }
}

/// Слово текстового слоя: рамка в тех же координатах, что и строка.
///
/// Нужна просмотрщику, чтобы рисовать выделение **прямоугольником строки**, а
/// не по глифам: браузер красит выделение по буквам, и выключенная по формату
/// строка рассыпается на куски — между словами остаются белые промежутки.
/// Слова здесь — настоящие рамки из файла, поэтому подсветка ложится точно на
/// напечатанный текст, а не рядом с ним.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextWordBox {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Верх и высота по чернилам, если движок их отдал: подсветка ложится на
    /// сам глиф, а не на всю высоту строки. Без них подсветка идёт по строке.
    pub ink_top: Option<f32>,
    pub ink_height: Option<f32>,
    /// Кегль шрифта слова — в пунктах.
    ///
    /// Отдельно от рамки: рамка слова выше кегля (в ней и выносные элементы),
    /// и слой, который набирает это слово своим шрифтом, должен знать именно
    /// кегль. По рамке буквы сели бы на треть ниже настоящих, и верхний край
    /// слова заезжал бы на строку выше.
    pub font_size: f32,
    /// Ячейка таблицы, в которой стоит слово.
    ///
    /// Пусто, если слово не в таблице. По ячейке интерфейс собирает
    /// контейнер: курсор в пустом поле ячейки не проваливается в строку под
    /// ней, а слова одной ячейки идут подряд.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_cell: Option<TableCellRef>,
}

/// Ячейка таблицы для интерфейса: где она стоит и в какой сетке.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableCellRef {
    /// Номер таблицы на странице — с единицы.
    pub table_id: u32,
    /// Номер строки сетки — сверху вниз.
    pub row: usize,
    /// Номер столбца сетки — слева направо.
    pub col: usize,
    /// Рамка ячейки — в тех же координатах, что и слова слоя.
    pub bbox: CellBox,
}

/// Рамка прямоугольника в координатах страницы: от левого верхнего угла.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellBox {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Строка текстового слоя: координаты в пунктах от левого верхнего угла.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextLineBox {
    pub text: String,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Слова строки слева направо — в том же порядке, что и в `text`.
    pub words: Vec<TextWordBox>,
}

/// Границы колонки страницы — координаты в пунктах от левого верхнего угла.
///
/// Просмотрщику нужно, чтобы подогнать масштаб под ширину колонки и
/// центрировать её: на двухколоночных статьях «по ширине страницы» текст
/// слишком мелкий, а при ручном зуме приходится двигать горизонтальную
/// прокрутку.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageColumnBox {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Источник PDF для чтения потока содержимого страницы.
///
/// PDFium отдаёт слова и картинки, но не отдаёт поток содержимого: заливки и
/// таблицы по ним видны только в самом файле. При переводе и правке источник
/// и так под рукой, а в просмотрщике документ открыт движком — путь к нему
/// приходится передавать отдельно. Без этого таблица с плашками читается как
/// обычные колонки текста.
#[derive(Debug, Clone, Copy)]
pub struct ContentSource<'a> {
    /// Путь к файлу на диске.
    pub path: &'a Path,
    /// Пароль документа, если он есть.
    pub password: Option<&'a str>,
}

/// Заливка страницы — прямоугольник фона из потока содержимого.
///
/// По ней видно, где таблица: такие места читаются построчно, а не по
/// колонкам.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageFillBox {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Цвет заливки в долях единицы.
    pub color: crate::ops::Rgb,
}

/// Текстовый слой страницы для выделения мышью.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageTextLayer {
    pub page: u32,
    /// Размер страницы в том виде, в каком её видно на экране.
    pub width_pt: f32,
    pub height_pt: f32,
    pub rotation: i64,
    pub lines: Vec<TextLineBox>,
    /// Границы колонок страницы — по ним просмотрщик подгоняет масштаб под
    /// ширину колонки.
    pub columns: Vec<PageColumnBox>,
    /// Ссылки: записанные в файл и угаданные по тексту (`ops::links`).
    pub links: Vec<crate::ops::links::PageLinkBox>,
    /// Упоминания целей — «Table 4», «Figure 2», «[128]» (`ops::crossref`).
    ///
    /// Просмотрщику они нужны, чтобы показать превью цели, не уводя читателя
    /// на другую страницу.
    pub mentions: Vec<crate::ops::crossref::MentionBox>,
    /// Заливки страницы — прямоугольники фона из потока содержимого.
    ///
    /// Пусто, если источник не передан: PDFium поток содержимого не отдаёт,
    /// а без файла заливку не увидеть.
    pub fills: Vec<PageFillBox>,
}

/// Собирает слова страницы с координатами.
///
/// Нужен просмотрщику: страница показывается растром, и выделять в картинке
/// нечего. Поверх неё интерфейс кладёт прозрачные слова на их настоящих
/// местах — тот же приём, что у pdf.js. Тогда выделение, копирование и
/// контекстное меню работают обычным браузерным способом.
///
/// ## Про две системы координат
///
/// PDFium отдаёт рамки символов в **собственном** пространстве страницы: начало
/// в левом нижнем углу, поворот `/Rotate` не применён. А `FPDF_GetPageWidth`
/// возвращает уже **развёрнутый** размер — тот, что виден на экране. Смешать их
/// легко, и тогда на повёрнутых страницах текстовый слой уезжает в сторону.
/// Поэтому пересчёт делается здесь, один раз, и наружу выходят координаты
/// ровно того изображения, которое видит пользователь.
pub fn page_text_layer(
    path: &Path,
    password: Option<&str>,
    number: u32,
) -> AppResult<PageTextLayer> {
    let doc = pdfium_engine::open(path, password)?;
    page_text_layer_from(
        &doc,
        number,
        Some(ContentSource {
            path,
            password,
        }),
    )
}

/// Собирает слова страницы по **уже открытому** документу.
///
/// Отдельная функция — ради просмотрщика. Он берёт слой у того же документа,
/// что и картинки, и раньше открывал файл заново на каждую страницу: на
/// книге в четыре тысячи страниц это стоило дороже самой выборки текста
/// (замер: 15 мс у первой страницы и 149 мс у последней), а ещё и вставало
/// в очередь на замок движка — картинки в это время не рисовались вовсе.
pub fn page_text_layer_of(doc: &PdfDocument<'_>, number: u32) -> AppResult<PageTextLayer> {
    page_text_layer_from(doc, number, None)
}

/// Таблицы, нарисованные линиями.
///
/// Заливок у такой таблицы нет, и по заливкам она для просмотрщика не
/// отличима от обычного текста: слова её ячеек склеиваются в одну строку, и
/// выделение ползёт по всей строке таблицы. Линии дают настоящие, видимые
/// границы — по ним ячейки видны, и рамка ячейки совпадает с рисунком.
///
/// Линейки ищет `ops::tables`: там же, где ищутся таблицы для извлечения,
/// и тем же приёмом — тонкий прямоугольник считается линией независимо от
/// того, нарисован он обводкой или заливкой.
fn ruled_grids(page: &PdfPage, glyphs: &[Glyph]) -> Vec<regions::TableRegion> {
    let area = Rect::new(0.0, 0.0, page.width().value, page.height().value);
    let (verticals, horizontals) = tables::find_rulings(page, area);
    if verticals.len() < 3 || horizontals.len() < 3 {
        return Vec::new();
    }
    // Только прямой текст: слова, идущие вдоль оси Y, в сетку таблицы не
    // попадают и ячейку только сбивают.
    let words: Vec<Rect> = glyphs
        .iter()
        .filter(|glyph| glyph.direction == Direction::Right)
        .map(|glyph| glyph.rect)
        .collect();
    // Длина границы — по высоте строки: у мелкого шрифта и границы короче,
    // и порог в пунктах их отсекал.
    let min_length = regions::rule_length_of(&words);
    let verticals: Vec<regions::GridLine> = verticals
        .into_iter()
        .filter(|line| line.to - line.from >= min_length)
        .collect();
    let horizontals: Vec<regions::GridLine> = horizontals
        .into_iter()
        .filter(|line| line.to - line.from >= min_length)
        .collect();
    regions::detect_ruled_grid_cells(&verticals, &horizontals, &words)
}

/// Слой страницы по **уже открытому** документу и, если он есть, по исходному
/// файлу.
///
/// Источник нужен ради заливок и таблиц по ним: PDFium поток содержимого не
/// отдаёт, а без него страница с таблицей читается как обычные колонки.
/// Источника нет — слой собирается как раньше, только без заливок.
pub fn page_text_layer_from(
    doc: &PdfDocument<'_>,
    number: u32,
    source: Option<ContentSource<'_>>,
) -> AppResult<PageTextLayer> {
    let total = doc.pages().len() as u32;
    if number == 0 || number > total {
        return Err(AppError::msg(format!(
            "Страницы {number} нет: в документе {total}"
        )));
    }
    let page = doc.pages().get((number - 1) as i32)?;

    // Размеры страницы и пересчёт координат — в одном месте, чтобы и слой
    // текста, и поиск рисунков считали по одной и той же системе.
    let display = PageDisplay::of(&page);
    let display_width = display.width;
    let display_height = display.height;
    let rotation = display.rotation;
    let to_display = |x: f32, y: f32| display.to_display(x, y);

    // Заливки и регионы — из исходного файла. Их читает `doccache`: разбор
    // документа один на файл, и перевод с правкой берут тот же самый.
    let (fills, found, mut grids) = page_fills_and_regions(source, number);

    // Глифы достаются один раз: по ним и строки собираются, и ячейки таблиц,
    // нарисованных линиями, ищутся.
    let glyphs = page_glyphs(&page)?;
    let upright = Direction::upright(page_rotation(&page));
    // Таблица, нарисованная линиями, заливок не имеет — по заливкам её нет.
    // Линии дают настоящие границы: слова её ячеек не склеиваются в одну
    // строку, а рамка ячейки совпадает с нарисованной сеткой.
    grids.extend(ruled_grids(&page, &glyphs));

    let (text_lines, column_rects) =
        lines_by_direction_with_columns_in(glyphs, upright, &found, &grids);
    let mut lines = Vec::new();
    for line in text_lines.iter() {
        let text = line.text();
        if text.trim().is_empty() {
            continue;
        }
        // Рамка строки — объединение рамок её слов. Берём её целиком, вместе с
        // промежутками: разрывов в выделении быть не должно.
        let mut x0 = f32::MAX;
        let mut y0 = f32::MAX;
        let mut x1 = f32::MIN;
        let mut y1 = f32::MIN;
        for word in &line.words {
            x0 = x0.min(word.rect.x0);
            y0 = y0.min(word.rect.y0);
            x1 = x1.max(word.rect.x1);
            y1 = y1.max(word.rect.y1);
        }
        if x0 > x1 || y0 > y1 {
            continue;
        }

        // Считаем по двум противоположным углам: после поворота ширина и
        // высота меняются местами, складывать их в исходной системе нельзя.
        let (ax, ay) = to_display(x0, y1);
        let (bx, by) = to_display(x1, y0);

        // Слова — те же рамки, что и у строки, только по отдельности. Их
        // отдаём вместе со строкой: по ним просмотрщик рисует выделение
        // прямоугольником, а не по глифам.
        let mut words = Vec::with_capacity(line.words.len());
        for word in &line.words {
            let (wx0, wy1) = to_display(word.rect.x0, word.rect.y1);
            let (wx1, wy0) = to_display(word.rect.x1, word.rect.y0);
            // Чернила, если они есть: подсветка ложится на сам глиф.
            let (ink_top, ink_height) = match word.ink_rect {
                Some(ink) => {
                    let (_ix0, iy1) = to_display(ink.x0, ink.y1);
                    let (_ix1, iy0) = to_display(ink.x1, ink.y0);
                    (Some(iy0.min(iy1)), Some((iy1 - iy0).abs()))
                }
                None => (None, None),
            };
            words.push(TextWordBox {
                text: word.text.clone(),
                left: wx0.min(wx1),
                top: wy0.min(wy1),
                width: (wx1 - wx0).abs(),
                height: (wy1 - wy0).abs(),
                ink_top,
                ink_height,
                font_size: word.font_size,
                table_cell: cell_of(&grids, word.rect, &to_display),
            });
        }

        lines.push(TextLineBox {
            text,
            left: ax.min(bx),
            top: ay.min(by),
            width: (bx - ax).abs(),
            height: (by - ay).abs(),
            words,
        });
    }

    // Ссылки идут тем же ответом и тем же пересчётом координат: второй запрос
    // на каждую страницу был бы вторым открытием документа, а второй пересчёт
    // — вторым местом, где повёрнутая страница может уехать.
    let links = crate::ops::links::page_links(doc, &page, &text_lines, &to_display);

    // Границы колонок — тем же пересчётом, что и строки: после поворота
    // страницы колонка едет вместе с текстом.
    let columns: Vec<PageColumnBox> = column_rects
        .iter()
        .map(|rect| {
            let (ax, ay) = to_display(rect.x0, rect.y1);
            let (bx, by) = to_display(rect.x1, rect.y0);
            PageColumnBox {
                left: ax.min(bx),
                top: ay.min(by),
                width: (bx - ax).abs(),
                height: (by - ay).abs(),
            }
        })
        .collect();

    // Упоминания целей («Table 4», «[128]») — по тем же словам и тем же
    // координатам, что и ссылки: свой запрос на страницу был бы вторым
    // открытием документа.
    let mentions = crate::ops::crossref::mentions_in_lines(number, &lines, &links);

    // Заливки — тем же пересчётом, что и строки: после поворота страницы
    // прямоугольник фона едет вместе с текстом.
    let fills: Vec<PageFillBox> = fills
        .iter()
        .map(|fill| {
            let (ax, ay) = to_display(fill.rect.x0, fill.rect.y1);
            let (bx, by) = to_display(fill.rect.x1, fill.rect.y0);
            PageFillBox {
                left: ax.min(bx),
                top: ay.min(by),
                width: (bx - ax).abs(),
                height: (by - ay).abs(),
                color: fill.color,
            }
        })
        .collect();

    Ok(PageTextLayer {
        page: number,
        width_pt: display_width,
        height_pt: display_height,
        rotation,
        lines,
        columns,
        links,
        mentions,
        fills,
    })
}

/// Размер файла, выше которого заливки в просмотрщике не ищутся, байт.
///
/// Файл разбирается `lopdf`, а на тяжёлом документе это дорого: лучше потерять
/// заливки на странице, чем посадить приложение на несколько гигабайт. При
/// переводе и правке заливки не теряются — там источник и так под рукой.
const MAX_FILL_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

/// Заливки и регионы страницы по исходному файлу.
///
/// PDFium поток содержимого не отдаёт, поэтому заливки видны только там, где
/// есть файл: при переводе, при правке и — с пробрасыванием источника — в
/// просмотрщике. Разбор документа берётся из кэша вкладки: он один на файл,
/// иначе каждая страница читала бы файл заново.
///
/// Не разобрался — заливок нет, а слой собирается как раньше: текст виден,
/// просто таблица читается по колонкам.
fn page_fills_and_regions(
    source: Option<ContentSource<'_>>,
    number: u32,
) -> (
    Vec<regions::Fill>,
    Vec<regions::Region>,
    Vec<regions::TableRegion>,
) {
    let Some(source) = source else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    // Тяжёлый файл в просмотрщике лучше не разбирать: PDFium рисует его
    // прекрасно, а `lopdf` на такой объём съедает память. Заливки — украшение,
    // без них текст виден как обычно.
    let Ok(meta) = std::fs::metadata(source.path) else {
        return (Vec::new(), Vec::new(), Vec::new());
    };
    if meta.len() > MAX_FILL_SOURCE_BYTES {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    crate::doccache::read(source.path, source.password, |doc| {
        let ids = pdfdoc::page_ids(doc);
        let Some(&id) = ids.get((number - 1) as usize) else {
            return (Vec::new(), Vec::new(), Vec::new());
        };
        let fills = regions::page_fills(doc, id);
        let box_ = pdfdoc::visible_box(doc, id);
        let found = regions::regions_of(&fills, box_);
        // Настоящие ячейки таблиц: сетка по заливкам, с белыми швами.
        let grids = regions::detect_filled_grid_cells(&fills, box_);
        (fills, found, grids)
    })
    .unwrap_or_else(|_| (Vec::new(), Vec::new(), Vec::new()))
}

/// Извлекает текст документа. Страницы разделяются переводом формы (`\f`) —
/// так их легко разделить обратно на стороне интерфейса.
pub fn extract_text(path: &Path, password: Option<&str>, pages: Option<&[u32]>) -> AppResult<String> {
    let doc = pdfium_engine::open(path, password)?;
    let total = doc.pages().len() as u32;
    let wanted: Vec<u32> = match pages {
        Some(list) if !list.is_empty() => list.to_vec(),
        _ => (1..=total).collect(),
    };

    let mut chunks = Vec::with_capacity(wanted.len());
    for number in wanted {
        if number == 0 || number > total {
            continue;
        }
        let page = doc.pages().get((number - 1) as i32)?;
        let lines = page_text_lines(&page)?;
        chunks.push(
            lines
                .iter()
                .map(TextLine::text)
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    Ok(chunks.join("\n\u{000C}\n"))
}

// ---------------------------------------------------------------------------
// Закладки и поля форм
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutlineNode {
    pub title: String,
    pub page: Option<u32>,
    pub children: Vec<OutlineNode>,
}

pub fn outline(path: &Path, password: Option<&str>) -> AppResult<Vec<OutlineNode>> {
    let doc = pdfium_engine::open(path, password)?;
    let mut roots = Vec::new();
    // Корневой узел оглавления виртуален: PDFium отдаёт первую закладку
    // верхнего уровня, остальные добираем через соседей.
    let mut current = doc.bookmarks().root();
    while let Some(bookmark) = current {
        roots.push(convert_bookmark(&bookmark));
        current = bookmark.next_sibling();
    }
    Ok(roots)
}

fn convert_bookmark(bookmark: &PdfBookmark) -> OutlineNode {
    OutlineNode {
        title: bookmark.title().unwrap_or_default(),
        page: bookmark
            .destination()
            .and_then(|d| d.page_index().ok())
            .map(|i| i as u32 + 1),
        children: bookmark.iter_direct_children().map(|c| convert_bookmark(&c)).collect(),
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFieldInfo {
    pub name: String,
    pub value: Option<String>,
}

/// Перечисляет поля интерактивной формы вместе с текущими значениями.
pub fn form_fields(path: &Path, password: Option<&str>) -> AppResult<Vec<FormFieldInfo>> {
    let doc = pdfium_engine::open(path, password)?;
    let Some(form) = doc.form() else {
        return Ok(Vec::new());
    };
    let pages = doc.pages();
    let mut out: Vec<FormFieldInfo> = form
        .field_values(&pages)
        .into_iter()
        .map(|(name, value)| FormFieldInfo { name, value })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glyph(ch: char, rect: Rect, direction: Direction, index: usize) -> Glyph {
        Glyph {
            ch,
            rect,
            ink_rect: None,
            font_size: 12.0,
            style: 0,
            index,
            direction,
            generated: false,
        }
    }

    /// Фраза, набранная вдоль +Y, — как на альбомном листе с `/Rotate 90` и
    /// встречным `cm`: каждая буква шириной 13 пт по X и 6 пт по Y.
    fn along_y(text: &str, x: f32, start: f32) -> Vec<Glyph> {
        text.chars()
            .enumerate()
            .map(|(i, ch)| {
                let y = start + i as f32 * 6.0;
                glyph(ch, Rect::new(x, y, x + 13.0, y + 6.0), Direction::Up, i)
            })
            .collect()
    }

    fn along_x(text: &str, baseline: f32, first_index: usize) -> Vec<Glyph> {
        text.chars()
            .enumerate()
            .map(|(i, ch)| {
                let x = 72.0 + i as f32 * 6.0;
                let rect = Rect::new(x, baseline - 3.0, x + 6.0, baseline + 10.0);
                glyph(ch, rect, Direction::Right, first_index + i)
            })
            .collect()
    }

    /// Направление поворота `(a, b)` с верхом букв, повёрнутым туда же.
    fn turned(a: f32, b: f32) -> Direction {
        Direction::from_matrix(a, b, -b, a)
    }

    /// Слово с рамкой и кеглем 12 — как его видит разбор страницы.
    fn word_at(text: &str, rect: Rect) -> Word {
        Word {
            text: text.to_string(),
            rect,
            ink_rect: None,
            font_size: 12.0,
            style: 0,
            first_index: 0,
            last_index: 0,
        }
    }

    #[test]
    fn words_of_two_columns_join_one_line_but_are_cut_by_the_columns() {
        // Слова колонок стоят на одной базовой линии: на слове строки это не
        // видно. Разрезают их колонки — см. `split_columns`, где разрыв
        // считается по геометрии межколонника, а не по порогу в кеглях.
        let words = vec![
            word_at("левая", Rect::new(50.0, 100.0, 110.0, 112.0)),
            word_at("правая", Rect::new(300.0, 100.0, 360.0, 112.0)),
        ];
        let lines = group_lines(words);
        assert_eq!(lines.len(), 1, "слова одной базовой линии — одна строка");
    }

    /// Строка из слов с готовыми X: слова одной базовой линии.
    fn line_at(y: f32, words: &[(&str, f32, f32)]) -> TextLine {
        let words: Vec<Word> = words
            .iter()
            .map(|(text, x0, x1)| word_at(text, Rect::new(*x0, y, *x1, y + 12.0)))
            .collect();
        let rect = rect_of(&words);
        TextLine { words, rect }
    }

    /// Две колонки читаются по колонкам, а не по строкам.
    ///
    /// Слова обеих колонок стоят на одной базовой линии и склеиваются в одну
    /// строку. Разрыв по межколоннику возвращает слова в свои колонки, а
    /// перестановка — порядок чтения: сначала левая колонка, потом правая.
    /// Иначе выделение через колонки цепляло бы чужой текст.
    #[test]
    fn two_columns_are_read_column_by_column() {
        let mut lines = Vec::new();
        for index in 0..4 {
            let y = 700.0 - index as f32 * 14.0;
            lines.push(line_at(
                y,
                &[("левая", 50.0, 250.0), ("правая", 300.0, 500.0)],
            ));
        }
        let columns = split_columns(&mut lines, &[]);
        assert_eq!(columns.len(), 2, "две колонки: {columns:?}");
        let texts: Vec<String> = lines.iter().map(|line| line.text()).collect();
        assert_eq!(
            texts,
            vec![
                "левая",
                "левая",
                "левая",
                "левая",
                "правая",
                "правая",
                "правая",
                "правая",
            ],
            "порядок чтения — по колонкам"
        );
    }

    #[test]
    fn words_of_one_line_join_despite_a_space() {
        // Разрыв в кегль — обычный пробел при разреженном наборе.
        let words = vec![
            word_at("левая", Rect::new(50.0, 100.0, 110.0, 112.0)),
            word_at("правая", Rect::new(122.0, 100.0, 182.0, 112.0)),
        ];
        let lines = group_lines(words);
        assert_eq!(lines.len(), 1, "слова одной строки остаются одной строкой");
    }

    #[test]
    fn direction_follows_the_baseline() {
        assert_eq!(turned(1.0, 0.0), Direction::Right);
        assert_eq!(turned(0.0, 1.0), Direction::Up);
        assert_eq!(turned(-1.0, 0.0), Direction::Left);
        assert_eq!(turned(0.0, -1.0), Direction::Down);
        // Чуть ниже оси — всё ещё обычный текст, а не «вдоль −Y».
        assert_eq!(turned(1.0, -0.05), Direction::Right);
        assert_eq!(turned(0.17, 0.98), Direction::Up);
        // Масштаб матрицы на направление не влияет.
        assert_eq!(turned(0.0, 12.0), Direction::Up);
        // Курсив, собранный наклоном, — по-прежнему обычный текст.
        assert_eq!(Direction::from_matrix(1.0, 0.0, 0.2, 1.0), Direction::Right);
        // Диагональ остаётся горизонтальной, как было до направлений.
        assert_eq!(turned(0.7, 0.7), Direction::Right);
    }

    #[test]
    fn mirrored_text_keeps_the_old_grouping() {
        // Отражение по горизонтали: перо идёт влево, верх букв — вверх. Как
        // поворот на пол-оборота это прочитать нельзя: строки пошли бы снизу
        // вверх.
        assert_eq!(Direction::from_matrix(-1.0, 0.0, 0.0, 1.0), Direction::Right);
        // Отражение по вертикали — та же история вдоль оси Y.
        assert_eq!(Direction::from_matrix(0.0, 1.0, 1.0, 0.0), Direction::Right);
    }

    #[test]
    fn line_space_goes_there_and_back() {
        let rect = Rect::new(100.0, 200.0, 113.0, 290.0);
        for direction in Direction::ALL {
            let there = direction.to_line_space(rect);
            assert_eq!(direction.from_line_space(there), rect, "{direction:?}");
        }
        // Строка вдоль +Y в своей системе — горизонтальная.
        let there = Direction::Up.to_line_space(rect);
        assert!(there.width() > there.height());
    }

    #[test]
    fn a_line_along_y_is_one_line() {
        let mut glyphs = along_y("слева", 100.0, 200.0);
        glyphs.push(glyph(' ', Rect::new(100.0, 230.0, 113.0, 233.0), Direction::Up, 5));
        let tail = along_y("направо", 100.0, 234.0);
        glyphs.extend(tail.into_iter().map(|mut g| {
            g.index += 6;
            g
        }));

        let lines = lines_by_direction(glyphs, Direction::Up);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].text(), "слева направо");
        // Рамка — по-прежнему в собственных координатах страницы: узкая по X,
        // длинная по Y.
        let rect = lines[0].rect;
        assert!((rect.x0 - 100.0).abs() < 1e-3 && (rect.x1 - 113.0).abs() < 1e-3);
        assert!((rect.y0 - 200.0).abs() < 1e-3 && rect.height() > 70.0);
        assert!(lines[0].words[0].rect.y1 < lines[0].words[1].rect.y0);
    }

    #[test]
    fn horizontal_text_is_grouped_as_before() {
        let mut glyphs = along_x("Первая строка", 700.0, 0);
        glyphs.extend(along_x("Вторая", 680.0, 13));
        let before = group_lines(group_words(&glyphs));
        let after = lines_by_direction(glyphs, Direction::Right);
        assert_eq!(format!("{after:?}"), format!("{before:?}"));
    }

    #[test]
    fn upright_text_comes_before_a_rotated_margin_note() {
        let mut glyphs = along_y("arXiv", 20.0, 300.0);
        glyphs.extend(along_x("Основной текст", 700.0, 5));
        let lines = lines_by_direction(glyphs, Direction::Right);
        let texts: Vec<String> = lines.iter().map(TextLine::text).collect();
        assert_eq!(texts, ["Основной текст", "arXiv"]);
    }

    /// Ширина буквы и пробела в синтетической строке, пункты; кегль — 12.
    const LETTER: f32 = 6.0;
    const SPACE: f32 = 3.0;

    /// Буква горизонтальной строки шириной `LETTER` от `x0`.
    fn letter(ch: char, x0: f32, index: usize) -> Glyph {
        Glyph {
            ch,
            rect: Rect::new(x0, 700.0, x0 + LETTER, 712.0),
            ink_rect: None,
            font_size: 12.0,
            style: 0,
            index,
            direction: Direction::Right,
            generated: false,
        }
    }

    /// Строка в том виде, в каком её отдаёт PDFium: `visual` — слова слева
    /// направо, как они стоят на странице, `reading` — те же слова в порядке
    /// чтения, в котором идут символы. Буквы арабского слова стоят справа
    /// налево: каждая следующая левее предыдущей.
    fn set_line(visual: &[&str], reading: &[&str]) -> Vec<Glyph> {
        let mut left = std::collections::HashMap::new();
        let mut x = 72.0;
        for word in visual {
            left.insert(*word, x);
            x += word.chars().count() as f32 * LETTER + SPACE;
        }
        let mut glyphs = Vec::new();
        for (n, word) in reading.iter().enumerate() {
            if n > 0 {
                glyphs.push(letter(' ', 0.0, glyphs.len()));
            }
            let count = word.chars().count();
            let rtl = word.chars().any(is_rtl_letter);
            for (i, ch) in word.chars().enumerate() {
                let slot = if rtl { count - 1 - i } else { i };
                glyphs.push(letter(ch, left[word] + slot as f32 * LETTER, glyphs.len()));
            }
        }
        glyphs
    }

    fn read(glyphs: &[Glyph]) -> Vec<Vec<String>> {
        group_lines(group_words(glyphs))
            .iter()
            .map(|line| line.words.iter().map(|w| w.text.clone()).collect())
            .collect()
    }

    fn words(list: &[&str]) -> Vec<Vec<String>> {
        vec![list.iter().map(|w| w.to_string()).collect()]
    }

    #[test]
    fn an_arabic_line_holds_its_words_together_and_reads_from_the_right() {
        // Разбор, ждавший следующую букву справа, рвал арабское слово на куски
        // по кеглю и ставил куски слева направо: «التشكيل» читалось как «ل»,
        // «كي», «ش», «الت». Точка после слова стоит слева от него — и
        // остаётся в слове.
        let reading = ["هذه", "فقرة", "مترجمة", "إلى", "العربية", "لاختبار", "التشكيل."];
        let visual: Vec<&str> = reading.iter().rev().copied().collect();
        assert_eq!(read(&set_line(&visual, &reading)), words(&reading));
    }

    #[test]
    fn a_latin_name_in_an_arabic_line_keeps_its_place_and_its_order() {
        // «Windows 11» стоит одним куском слева направо и читается после
        // «على», хотя на странице стоит левее.
        let reading = ["يعمل", "على", "Windows", "11", "بسرعة"];
        let visual = ["بسرعة", "Windows", "11", "على", "يعمل"];
        assert_eq!(read(&set_line(&visual, &reading)), words(&reading));
    }

    #[test]
    fn a_number_in_an_arabic_line_reads_left_to_right() {
        let reading = ["في", "عام", "2024", "صدر"];
        let visual = ["صدر", "2024", "عام", "في"];
        assert_eq!(read(&set_line(&visual, &reading)), words(&reading));
    }

    #[test]
    fn an_arabic_phrase_in_a_latin_line_reads_from_its_own_right_edge() {
        let reading = ["The", "phrase", "مرحبا", "بالعالم", "means", "hello"];
        let visual = ["The", "phrase", "بالعالم", "مرحبا", "means", "hello"];
        assert_eq!(read(&set_line(&visual, &reading)), words(&reading));
    }

    #[test]
    fn a_line_starting_with_a_latin_word_stays_arabic() {
        // Арабская строка, начатая латинским словом: по первой букве она была
        // бы левой, и арабские слова встали бы задом наперёд.
        let reading = ["PDF", "هو", "تنسيق", "للمستندات"];
        let visual = ["للمستندات", "تنسيق", "هو", "PDF"];
        assert_eq!(read(&set_line(&visual, &reading)), words(&reading));
    }

    #[test]
    fn latin_text_is_grouped_as_before() {
        let reading = ["Первая", "строка", "текста"];
        assert_eq!(read(&set_line(&reading, &reading)), words(&reading));
        // Поток вразнобой и без пробела: второе слово записано первым. Буква
        // далеко слева от слова начинает новое, строка — по положению.
        let mut glyphs = set_line(&["Hello", "world"], &["world", "Hello"]);
        glyphs.retain(|g| !g.ch.is_whitespace());
        assert_eq!(read(&glyphs), words(&["Hello", "world"]));
    }

    /// Арабское слово по глифам справа налево от `right`, как его отдаёт PDFium:
    /// буквы одного глифа идут задом наперёд и с одной рамкой.
    fn rtl_word(glyphs: &[&str], right: f32, first_index: usize) -> Vec<Glyph> {
        let mut out = Vec::new();
        for (slot, letters) in glyphs.iter().enumerate() {
            let x0 = right - (slot + 1) as f32 * LETTER;
            for ch in letters.chars().rev() {
                out.push(letter(ch, x0, first_index + out.len()));
            }
        }
        out
    }

    #[test]
    fn a_lam_alef_ligature_reads_lam_first() {
        // У «لا» один глиф и две буквы в `ToUnicode`, в порядке чтения. PDFium
        // разворачивает прогон справа налево вместе с ними и отдаёт «ا», «ل»
        // под соседними номерами с одной рамкой: «لاختبار» читалось
        // «الختبار», а «والاتجاه» — «واالتجاه».
        let mut glyphs = rtl_word(&["لا", "خ", "ت", "ب", "ا", "ر"], 300.0, 0);
        glyphs.push(letter(' ', 0.0, glyphs.len()));
        let right = 300.0 - 6.0 * LETTER - SPACE;
        glyphs.extend(rtl_word(&["و", "ا", "لا", "ت", "ج", "ا", "ه"], right, glyphs.len()));
        assert_eq!(read(&glyphs), words(&["لاختبار", "والاتجاه"]));

        // Номера слова — по-прежнему от первого до последнего символа.
        let first = group_words(&glyphs).remove(0);
        assert_eq!((first.first_index, first.last_index), (0, 6));

        // Латинскую «ffi» PDFium не разворачивает — и мы её не трогаем. Три
        // буквы, один глиф и одна рамка.
        let office: Vec<Glyph> = [('o', 0), ('f', 1), ('f', 1), ('i', 1), ('c', 2), ('e', 3)]
            .iter()
            .enumerate()
            .map(|(i, &(ch, slot))| letter(ch, 72.0 + slot as f32 * LETTER, i))
            .collect();
        assert_eq!(read(&office), words(&["office"]));
    }

    #[test]
    fn reading_order_leaves_a_line_without_rtl_letters_alone() {
        assert_eq!(reading_order(&["b", "a", "123"], " "), [0, 1, 2]);
        assert!(reading_order(&[], " ").is_empty());
        // Знаки одного слова, стоящие вплотную: число внутри — слева направо.
        assert_eq!(reading_order(&["ل", "ا", "1", "2", "ب"], ""), [4, 2, 3, 1, 0]);
    }

    #[test]
    fn a_negative_font_size_turns_the_glyph_upside_down() {
        // `/F1 -15 Tf` при единичной матрице: глиф вверх ногами, перо идёт
        // влево. Матрица из `FPDFText_GetMatrix` кегля не знает, и строка
        // числилась обычной — каждая буква в ней становилась словом.
        assert_eq!(Direction::of_glyph(1.0, 0.0, 0.0, 1.0, -15.0), Direction::Left);
        assert_eq!(Direction::of_glyph(1.0, 0.0, 0.0, 1.0, 15.0), Direction::Right);
        // Отрицательный кегль поверх перевёрнутой матрицы — снова прямо.
        assert_eq!(Direction::of_glyph(-1.0, 0.0, 0.0, -1.0, -12.0), Direction::Right);
        assert_eq!(Direction::of_glyph(0.0, 1.0, -1.0, 0.0, -10.0), Direction::Down);
        // Зеркало остаётся зеркалом при любом знаке кегля.
        assert_eq!(Direction::of_glyph(-1.0, 0.0, 0.0, 1.0, -12.0), Direction::Right);

        // Высота буквы — без знака: с отрицательной пороги разбора сжимались
        // до долей пункта.
        assert_eq!(letter_height(Direction::Left, -15.0, 0.0, 1.0), 15.0);
        assert_eq!(letter_height(Direction::Right, -12.0, 0.0, -1.0), 12.0);
        assert_eq!(letter_height(Direction::Right, 12.0, 0.2, 1.0), 12.0);
        assert_eq!(letter_height(Direction::Up, 10.0, -1.0, 0.0), 10.0);
    }

    #[test]
    fn an_upside_down_page_reads_from_its_top_line() {
        // Так устроен `issue14415.pdf`: `/Rotate 180` и отрицательный кегль.
        // В файле каждая следующая буква левее предыдущей, а первая на экране
        // строка лежит внизу страницы.
        let upside_down = |text: &str, right: f32, bottom: f32, first: usize| -> Vec<Glyph> {
            text.chars()
                .enumerate()
                .map(|(i, ch)| {
                    let x1 = right - i as f32 * LETTER;
                    let rect = Rect::new(x1 - LETTER, bottom, x1, bottom + 12.0);
                    glyph(ch, rect, Direction::Left, first + i)
                })
                .collect()
        };
        let mut glyphs = upside_down("Authority", 576.0, 52.0, 0);
        glyphs.extend(upside_down("This agreement", 576.0, 95.0, 9));
        let lines = lines_by_direction(glyphs, Direction::Left);
        let texts: Vec<String> = lines.iter().map(TextLine::text).collect();
        assert_eq!(texts, ["Authority", "This agreement"]);
    }

    /// Строка письма без пробелов, набранная по знаку: куски из `pieces`
    /// стоят один за другим, знаки внутри куска — вплотную, а после каждого
    /// куска — пробел из файла. Пробел места не занимает: следующий кусок
    /// начинается там же, где кончился предыдущий, плюс `gap` пунктов. Так
    /// набран `XiaoBiaoSong.pdf`: два байта GBK и байт пробела в одном `Tj`,
    /// а `Td` сдвигает перо ровно на кегль. Иероглиф и отточие — во весь
    /// кегль, остальное — `LETTER`.
    fn set_by_piece(pieces: &[&str], gap: f32) -> Vec<Glyph> {
        let mut glyphs = Vec::new();
        let mut x = 72.0;
        for piece in pieces {
            for ch in piece.chars() {
                let width = if is_cjk(ch) || ch == '…' { 12.0 } else { LETTER };
                let mut g = letter(ch, x, glyphs.len());
                g.rect.x1 = x + width;
                glyphs.push(g);
                x += width;
            }
            glyphs.push(letter(' ', x, glyphs.len()));
            x += gap;
        }
        glyphs
    }

    #[test]
    fn ideographs_set_one_by_one_with_spaces_read_as_one_word() {
        // Пробел, на который ложится следующий иероглиф, слов не разделяет:
        // строка читалась «关 于 红 军 作 战».
        let phrase = ["关", "于", "红", "军", "作", "战", "的", "原", "则"];
        assert_eq!(read(&set_by_piece(&phrase, 0.0)), words(&["关于红军作战的原则"]));
        // Кана и хангыль — так же.
        assert_eq!(read(&set_by_piece(&["テ", "ス", "ト"], 0.0)), words(&["テスト"]));
        assert_eq!(read(&set_by_piece(&["한", "국", "어"], 0.0)), words(&["한국어"]));
        // Отточие оглавления, скобки и полноширинные цифры рядом с иероглифом
        // уходят в то же слово.
        let entry = ["原", "则", "…", "…", "…", "１", "１"];
        assert_eq!(read(&set_by_piece(&entry, 0.0)), words(&["原则………１１"]));
        let date = ["（", "一", "九", "三", "七", "年", "）"];
        assert_eq!(read(&set_by_piece(&date, 0.0)), words(&["（一九三七年）"]));

        // Отточие, отбитое от фразы настоящим промежутком в 0,6 кегля, —
        // отдельное слово, но одно: иероглифов в нём нет, и рядом с письмом без
        // пробелов его держит предыдущее слово. Строка оглавления читалась
        // «解释 … … …».
        let mut entry = set_by_piece(&["解", "释"], 0.0);
        let first = entry.len();
        entry.extend(set_by_piece(&["…", "…", "…"], 0.0).into_iter().map(|mut g| {
            g.rect.x0 += 24.0 + 7.6;
            g.rect.x1 += 24.0 + 7.6;
            g.index += first;
            g
        }));
        assert_eq!(read(&entry), words(&["解释", "………"]));
    }

    #[test]
    fn a_space_that_takes_room_still_splits_ideographs() {
        // Настоящий промежуток — четверть кегля, обычный пробел, — остаётся
        // разрывом.
        assert_eq!(read(&set_by_piece(&["目", "录"], 3.0)), words(&["目", "录"]));
        // Без пробела в файле те же четверть кегля — по-прежнему одно слово:
        // правило о пробеле порогов разрыва не трогает.
        let mut glyphs = set_by_piece(&["目", "录"], 3.0);
        glyphs.retain(|g| !g.ch.is_whitespace());
        assert_eq!(read(&glyphs), words(&["目录"]));

        // Пробел, вставленный PDFium, — разрыв, даже когда рамки соседей
        // перекрываются: у курсива, собранного наклоном матрицы, они раздуты
        // (`issue20232.pdf`, где «킘킷킼. 킛킸» склеивалось в «킘킷킼.킛킸»).
        let mut glyphs = set_by_piece(&["킘킷킼.", "킛킸"], -0.5);
        for g in glyphs.iter_mut().filter(|g| g.ch == ' ') {
            g.generated = true;
        }
        assert_eq!(read(&glyphs), words(&["킘킷킼.", "킛킸"]));
    }

    #[test]
    fn a_space_between_an_ideograph_and_a_latin_word_splits_them() {
        // Даже не занимая места: латиница слова разделяет пробелами.
        let pieces = ["使用", "PDF", "文件", "2024", "年"];
        assert_eq!(read(&set_by_piece(&pieces, 0.0)), words(&pieces));
        // Латиница и кириллица — как прежде: пробел есть пробел.
        let pieces = ["Hello", "world", "Привет"];
        assert_eq!(read(&set_by_piece(&pieces, 0.0)), words(&pieces));
    }

    /// Строка из одного слова с заданной рамкой.
    fn line(words: Vec<(f32, f32, f32, f32)>, y: f32) -> TextLine {
        let words: Vec<Word> = words
            .iter()
            .enumerate()
            .map(|(index, (x0, x1, top, bottom))| Word {
                text: format!("слово{index}"),
                rect: Rect::new(*x0, *top, *x1, *bottom),
                ink_rect: None,
                font_size: 10.0,
                style: 0,
                first_index: index,
                last_index: index,
            })
            .collect();
        let rect = words
            .iter()
            .fold(None::<Rect>, |acc, word| match acc {
                None => Some(word.rect),
                Some(value) => Some(Rect::new(
                    value.x0.min(word.rect.x0),
                    value.y0.min(word.rect.y0),
                    value.x1.max(word.rect.x1),
                    value.y1.max(word.rect.y1),
                )),
            })
            .unwrap_or(Rect::new(0.0, y, 0.0, y));
        TextLine { words, rect }
    }

    #[test]
    fn a_wide_heading_does_not_stretch_the_left_column() {
        // Двухколоночная страница с заголовком на всю ширину: колонки
        // должны остаться своими, а полосная рамка — не появиться.
        let mut lines: Vec<TextLine> = Vec::new();
        // Заголовок: одно слово во всю ширину.
        lines.push(line(vec![(48.0, 548.0, 720.0, 730.0)], 720.0));
        // Тело: двадцать строк, в каждой — слово слева и слово справа.
        for row in 0..20 {
            let y = 700.0 - row as f32 * 12.0;
            lines.push(line(
                vec![(48.0, 268.0, y, y + 10.0), (320.0, 548.0, y, y + 10.0)],
                y,
            ));
        }

        let columns = split_columns(&mut lines, &[]);

        assert_eq!(columns.len(), 2, "колонок должно быть две");
        // Ни одна рамка не должна быть во всю ширину: иначе подгонка под
        // колонку встаёт по ширине всего листа, а по правой колонке выбрать
        // нечего.
        for rect in columns.iter() {
            assert!(
                rect.width() < 300.0,
                "рамка во всю ширину: {:?}",
                rect
            );
        }
        // Левая и правая колонки — на своих местах.
        assert!(columns[0].x0 < 60.0 && columns[0].x1 < 300.0);
        assert!(columns[1].x0 > 300.0 && columns[1].x1 > 500.0);
    }

    /// Строка из слов: текст и горизонтальные границы, высота — 10 пунктов.
    fn row_of(words: &[(&str, f32, f32)], y: f32) -> TextLine {
        let words: Vec<Word> = words
            .iter()
            .enumerate()
            .map(|(index, (text, x0, x1))| Word {
                text: (*text).to_string(),
                rect: Rect::new(*x0, y, *x1, y + 10.0),
                ink_rect: None,
                font_size: 10.0,
                style: 0,
                first_index: index,
                last_index: index,
            })
            .collect();
        let rect = words
            .iter()
            .fold(None::<Rect>, |acc, word| match acc {
                None => Some(word.rect),
                Some(value) => Some(Rect::new(
                    value.x0.min(word.rect.x0),
                    value.y0.min(word.rect.y0),
                    value.x1.max(word.rect.x1),
                    value.y1.max(word.rect.y1),
                )),
            })
            .unwrap_or(Rect::new(0.0, y, 0.0, y));
        TextLine { words, rect }
    }

    #[test]
    fn a_table_with_narrow_columns_reads_row_by_row() {
        // Таблица: широкий левый столбец и два узких правых. Раньше узкие
        // столбцы принимались за текстовые колонки: страница разъезжалась на
        // колонки, и при протяжке выделения по строке в буфер попадали
        // заголовки столбцов. Таблица читается построчно: сначала строка,
        // потом её ячейки слева направо.
        let mut lines: Vec<TextLine> = Vec::new();
        lines.push(row_of(
            &[("Name", 50.0, 95.0), ("Qty", 210.0, 235.0), ("Price", 250.0, 272.0)],
            700.0,
        ));
        lines.push(row_of(
            &[("Widget", 50.0, 110.0), ("12", 212.0, 228.0), ("3.50", 252.0, 272.0)],
            680.0,
        ));
        lines.push(row_of(
            &[("Gadget", 50.0, 112.0), ("7", 212.0, 222.0), ("1.25", 252.0, 272.0)],
            660.0,
        ));

        let tables = detect_tables(&lines, &[]);
        assert_eq!(tables.len(), 1, "таблица должна быть найдена: {tables:?}");
        split_columns(&mut lines, &tables);

        // Порядок чтения — построчно.
        let read: Vec<String> = lines.iter().map(|line| line.text()).collect();
        assert_eq!(
            read,
            vec![
                "Name", "Qty", "Price", "Widget", "12", "3.50", "Gadget", "7", "1.25"
            ],
            "{read:?}"
        );
    }

    /// Видимая область на большом зуме получает то разрешение, которое
    /// запросили.
    ///
    /// Это и есть смысл всей затеи: кусок листа величиной с окно рисуется
    /// с экрашным разрешением и стоит столько же, сколько целый лист в
    /// потолок. Размер области здесь — настоящий: экран 1920 на 1080 при зуме
    /// двадцать процентов даёт около семидесяти пунктов по ширине, а с
    /// запасом — сто восемь.
    #[test]
    fn a_visible_region_keeps_the_requested_resolution() {
        let region = BoxRect {
            x: 40.0,
            y: 60.0,
            width: 108.0,
            height: 61.0,
        };
        assert_eq!(fit_to_budget(1920, region), 1920);
        // Потолок по разрешению тоже стоит: выше него область не рисуется.
        assert_eq!(fit_to_budget(5000, region), MAX_SNAPSHOT_DPI);
    }

    /// А целый лист в том же разрешении — нет: это двести сорок мегапикселей.
    ///
    /// Бюджет по числу пикселей тут не «приятельская настройка», а единственное,
    /// что удерживает приложение в памяти.
    #[test]
    fn a_whole_page_is_cut_down_to_the_budget() {
        let page = BoxRect {
            x: 0.0,
            y: 0.0,
            width: 595.0,
            height: 842.0,
        };
        let dpi = fit_to_budget(2400, page);
        assert!(dpi < 2400, "целый лист в полном разрешении не помещается");
        assert!(dpi >= 72, "разрешение не опускается ниже границы");
        // Проверяем, что бюджет выдержан: площадь картинки — не больше него.
        let pixels = (page.width / 72.0) * (page.height / 72.0) * dpi as f32 * dpi as f32;
        assert!(
            pixels <= 30.0 * 1024.0 * 1024.0,
            "пикселей получилось {pixels}, бюджет превышен"
        );
    }

    /// Лист длиннее предела — отказ, а не уменьшение.
    ///
    /// `/MediaBox [0 0 20000 20000]` в трёхстах точках на дюйм — это 83 тысячи
    /// пикселей в сторону и около двадцати семи гигабайт памяти. Документ с
    /// таким листом документом быть не может, поэтому его и не рисуют: к
    /// бюджету пикселей такой лист не подрезается, он отвергается целиком.
    #[test]
    fn a_page_longer_than_the_sheet_is_refused() {
        assert!(
            check_page_side(20_000.0, 20_000.0).is_err(),
            "лист в двадцать тысяч пунктов должен быть отвергнут"
        );
        // Предел — двести дюймов, ровно 14 400 пунктов: на границе ещё можно.
        assert!(check_page_side(MAX_PAGE_SIDE_PT, MAX_PAGE_SIDE_PT).is_ok());
        assert!(check_page_side(MAX_PAGE_SIDE_PT + 1.0, 100.0).is_err());
    }

    /// Лист нулевого размера или не-число — тоже отказ.
    #[test]
    fn a_page_of_no_size_is_refused() {
        assert!(check_page_side(0.0, 100.0).is_err());
        assert!(check_page_side(100.0, -5.0).is_err());
        assert!(check_page_side(f32::NAN, 100.0).is_err());
        assert!(check_page_side(f32::INFINITY, 100.0).is_err());
    }

    /// A4 в трёхстах точках на дюйм — обычный документ, и бюджет на него не
    /// влияет: разрешение должно остаться тем, что запросили.
    #[test]
    fn an_a4_page_keeps_the_requested_resolution() {
        assert_eq!(fit_page_to_budget(300, 595.0, 842.0), 300);
    }

    /// А лист, который в бюджет не влезает, уменьшается по разрешению — и
    /// итоговое число пикселей в бюджет укладывается.
    #[test]
    fn a_page_over_the_budget_loses_resolution() {
        let (width, height) = (14_400.0_f32, 14_400.0_f32);
        let dpi = fit_page_to_budget(300, width, height);
        assert!(dpi < 300, "разрешение не урезано");
        assert!(dpi >= 24, "разрешение опустилось ниже пола");
        let pixels = (width / 72.0) * (height / 72.0) * dpi as f32 * dpi as f32;
        assert!(
            pixels <= MAX_PAGE_PIXELS,
            "пикселей получилось {pixels}, бюджет превышен"
        );
    }
}
