//! Оптимизация: сжатие и восстановление повреждённых документов.
//!
//! ## Как здесь считается «лишнее разрешение»
//!
//! Наивные оптимизаторы уменьшают все картинки до фиксированного размера в
//! пикселях и портят те, что и так были маленькими. Правильная величина —
//! *эффективное разрешение*: сколько пикселей изображения приходится на дюйм
//! бумаги в том месте, где оно нарисовано.
//!
//! Чтобы её узнать, нужен размер картинки на странице, а он задаётся матрицей
//! преобразования в потоке содержимого. Поэтому здесь есть небольшой
//! интерпретатор графического состояния: он проходит по операторам страницы и
//! рисуемых ею форм (с `/Matrix` и `/Resources` каждой), ведёт стек `q`/`Q`,
//! перемножает матрицы `cm` и на каждом `Do` запоминает, какого размера в
//! пунктах вышла картинка. Дальше уменьшаем только то, что действительно
//! избыточно.
//!
//! ## Что сжатие не трогает
//!
//! Картинку, у которой есть хоть одна неизмеренная отрисовка: в узоре, в
//! мягкой маске графического состояния, в шрифте Type3, во внешнем виде
//! аннотации, в потоке, который не разобрался. Прежде такой картинке
//! приписывались «шесть дюймов по ширине», и скан во весь лист A4 (8,27
//! дюйма) внутри формы при цели 150 dpi выходил в 109. Уменьшить картинку по
//! измеренной отрисовке, если есть неизмеренная, — испортить неизмеренную.
//!
//! И маски: `/SMask` и `/Mask` — тоже потоки `/Subtype /Image`, но маска
//! обязана остаться серой. Её ведёт [`resize_mask`] вслед за хозяйкой.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use image::DynamicImage;
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use rayon::prelude::*;
use serde::Deserialize;
use sha2::{Digest, Sha256};

// Кодировщики. `mozjpeg-rs` — JPEG с треллис-квантованием и оптимальными
// таблицами Хаффмана; `libdeflater` — zlib-формат уровня 12 для `/FlateDecode`;
// `oxideav-mjpeg` — разбор JPEG до коэффициентов DCT и обратная сборка с
// новыми таблицами (перепаковка без потерь).
use libdeflater::CompressionLvl;
use mozjpeg_rs::{Encoder as MozJpegEncoder, Preset as MozJpegPreset};
use oxideav_mjpeg::{EncodeOptions, HuffmanTables, JpegProcess};

use crate::editor::content as page_content;
use crate::editor::tokens::{self, Operand};
use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::ops::jpegsource;
use crate::ops::progress;
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc;
use crate::pdfium_engine;
use crate::util;
// ---------------------------------------------------------------------------
// Интерпретатор матриц содержимого
// ---------------------------------------------------------------------------

pub(crate) type Matrix = [f32; 6];
pub(crate) const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// Умножение матриц в порядке PDF: новая CTM = M × CTM.
pub(crate) fn multiply(m: Matrix, ctm: Matrix) -> Matrix {
    [
        m[0] * ctm[0] + m[1] * ctm[2],
        m[0] * ctm[1] + m[1] * ctm[3],
        m[2] * ctm[0] + m[3] * ctm[2],
        m[2] * ctm[1] + m[3] * ctm[3],
        m[4] * ctm[0] + m[5] * ctm[2] + ctm[4],
        m[4] * ctm[1] + m[5] * ctm[3] + ctm[5],
    ]
}

pub(crate) fn operands_to_matrix(operands: &[Object]) -> Option<Matrix> {
    if operands.len() < 6 {
        return None;
    }
    let mut m = IDENTITY;
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = operands[i].as_float().ok()?;
    }
    Some(m)
}

fn matrix_of(operands: &[Operand]) -> Option<Matrix> {
    if operands.len() < 6 {
        return None;
    }
    let mut m = IDENTITY;
    for (i, slot) in m.iter_mut().enumerate() {
        *slot = operands[i].number()?;
    }
    Some(m)
}

/// Размер, с которым объект отрисован на странице (в пунктах).
#[derive(Debug, Clone, Copy, Default)]
pub struct DrawnSize {
    pub width_pt: f32,
    pub height_pt: f32,
}

fn resolve<'a>(doc: &'a Document, object: &'a Object) -> &'a Object {
    match object {
        Object::Reference(id) => doc.get_object(*id).unwrap_or(&Object::Null),
        other => other,
    }
}

fn dict_entry<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    match resolve(doc, dict.get(key).ok()?) {
        Object::Dictionary(found) => Some(found),
        _ => None,
    }
}

pub(crate) fn is_image(stream: &Stream) -> bool {
    stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image".as_slice())
}

/// Как картинки документа нарисованы на страницах.
#[derive(Default)]
pub(crate) struct ImageUsage {
    /// Самый крупный размер каждой картинки по всем измеренным отрисовкам.
    /// Одна картинка бывает на многих страницах в разном масштабе —
    /// ориентируемся на самую крупную, чтобы нигде не получить мыло.
    pub(crate) drawn: HashMap<ObjectId, DrawnSize>,
    /// Картинки, у которых есть неизмеренная отрисовка. Их не трогаем.
    pub(crate) unmeasured: HashSet<ObjectId>,
    /// Картинки, занявшие весь лист страницы без текста: такие страницы —
    /// сканы, и к ним применимы нормализация бумаги и выравнивание перекоса.
    pub(crate) scans: HashSet<ObjectId>,
    /// Картинки, которые хотя бы где-то нарисованы не во весь лист. Такие
    /// сканами не считаются: на одной странице скан, на другой — картинка
    /// в рамке, и выправлять надо только первую.
    pub(crate) partial: HashSet<ObjectId>,
    /// Картинки во весь лист, но поверх них лежит текстовый слой.
    ///
    /// Повернуть такую картинку нельзя: буквы останутся на месте, а картинка
    /// уедет. Фон выравнивать можно — он никуда не двигается.
    pub(crate) with_text: HashSet<ObjectId>,
}

impl ImageUsage {
    /// Картинка занимает весь лист страницы: перед нами скан, которому можно
    /// и бумагу выправить, и перекос.
    pub(crate) fn is_scan(&self, id: ObjectId) -> bool {
        self.scans.contains(&id) && !self.partial.contains(&id)
    }

    /// Скан, который можно поворачивать: без текстового слоя поверх.
    pub(crate) fn can_deskew(&self, id: ObjectId) -> bool {
        self.is_scan(id) && !self.with_text.contains(&id)
    }

    /// Сканов, к которым перекос не применим из-за текстового слоя.
    fn deskew_skipped(&self) -> u32 {
        self.with_text
            .iter()
            .filter(|id| self.is_scan(**id))
            .count() as u32
    }
}

/// Предел вложенности форм.
const MAX_FORM_DEPTH: usize = 32;
/// Предел операторов на весь обход: формы, рисующие соседку дважды на
/// каждом из тридцати уровней, развернулись бы в миллиарды отрисовок.
const MAX_OPERATORS: usize = 20_000_000;

struct Walker<'a> {
    doc: &'a Document,
    usage: ImageUsage,
    /// Разобранные потоки форм: логотип на каждой странице разбирается один
    /// раз. `None` — поток не читается.
    forms: HashMap<ObjectId, Option<Rc<Vec<tokens::Op>>>>,
    /// Объекты, от которых неизмеренные картинки уже помечены.
    marked: HashSet<ObjectId>,
    /// Формы на пути от страницы к текущей — защита от петли.
    path: Vec<ObjectId>,
    operators: usize,
    gave_up: bool,
    /// Размер текущего листа в пунктах.
    page_size: (f32, f32),
    /// Картинки, нарисованные на текущей странице, с их размером.
    page_draws: HashMap<ObjectId, DrawnSize>,
    /// На текущей странице показывают текст.
    ///
    /// Текстовый слой (распознанный или настоящий) стоит на странице поверх
    /// картинки. Пока он есть, страницу нельзя поворачивать: картинка уедет,
    /// а буквы останутся на месте.
    page_text: bool,
}

impl<'a> Walker<'a> {
    fn page(&mut self, page_id: ObjectId) {
        let doc = self.doc;
        let resources = pdfdoc::effective_resources(doc, page_id);
        let box_ = pdfdoc::visible_box(doc, page_id);
        self.page_size = (box_.width(), box_.height());
        self.page_draws.clear();
        self.page_text = false;
        let ops = page_content::read_raw(doc, page_id)
            .ok()
            .and_then(|raw| tokens::parse_ops(&raw.bytes).ok());
        match ops {
            Some(ops) => self.run(&ops, &resources, IDENTITY),
            None => self.mark_object(&Object::Dictionary(resources)),
        }
        self.mark_scans();

        // Внешний вид аннотации рисуется по её `/Rect`, а не потоком
        // страницы: обход его не меряет.
        let Ok(page) = doc.get_dictionary(page_id) else { return };
        let Ok(annots) = page.get(b"Annots") else { return };
        if let Object::Array(items) = resolve(doc, annots) {
            for item in items {
                if let Object::Dictionary(annotation) = resolve(doc, item) {
                    if let Ok(appearance) = annotation.get(b"AP") {
                        self.mark_object(appearance);
                    }
                }
            }
        }
    }

    fn run(&mut self, ops: &[tokens::Op], resources: &Dictionary, base: Matrix) {
        self.mark_branches(resources);
        let doc = self.doc;
        let xobjects = dict_entry(doc, resources, b"XObject");
        let mut ctm = base;
        let mut stack: Vec<Matrix> = Vec::new();
        for op in ops {
            self.operators += 1;
            if self.operators > MAX_OPERATORS {
                self.gave_up = true;
            }
            if self.gave_up {
                return;
            }
            match op.operator.as_str() {
                "q" => stack.push(ctm),
                // Лишний `Q` не выводит за пределы формы.
                "Q" => ctm = stack.pop().unwrap_or(base),
                "cm" => {
                    if let Some(m) = matrix_of(&op.operands) {
                        ctm = multiply(m, ctm);
                    }
                }
                "Do" => {
                    let Some(Operand::Name(name)) = op.operands.first() else { continue };
                    let target = xobjects
                        .and_then(|bucket| bucket.get(name).ok())
                        .and_then(|value| value.as_reference().ok());
                    if let Some(id) = target {
                        self.draw(id, ctm, resources);
                    }
                }
                // Показ текста: на странице есть текстовый слой, и поворачивать
                // такую страницу нельзя — буквы останутся на месте, а картинка
                // уедет.
                "Tj" | "TJ" | "'" | "\"" => self.page_text = true,
                _ => {}
            }
        }
    }

    fn draw(&mut self, id: ObjectId, ctm: Matrix, resources: &Dictionary) {
        let doc = self.doc;
        let Ok(stream) = doc.get_object(id).and_then(Object::as_stream) else { return };
        let subtype = stream.dict.get(b"Subtype").and_then(Object::as_name).unwrap_or(b"");
        if subtype == b"Image" {
            // Единичный квадрат XObject превращается матрицей в
            // параллелограмм; длины его сторон и есть размер на бумаге.
            let w = (ctm[0] * ctm[0] + ctm[1] * ctm[1]).sqrt();
            let h = (ctm[2] * ctm[2] + ctm[3] * ctm[3]).sqrt();
            let entry = self.usage.drawn.entry(id).or_default();
            entry.width_pt = entry.width_pt.max(w);
            entry.height_pt = entry.height_pt.max(h);
            // Размер на текущей странице: по нему и решается, заняла ли
            // картинка весь лист.
            let on_page = self.page_draws.entry(id).or_default();
            on_page.width_pt = on_page.width_pt.max(w);
            on_page.height_pt = on_page.height_pt.max(h);
        } else if subtype == b"Form" {
            if self.path.contains(&id) || self.path.len() >= MAX_FORM_DEPTH {
                self.mark_object(&Object::Reference(id));
                return;
            }
            let Some(ops) = self.form_ops(id, stream) else {
                self.mark_object(&Object::Reference(id));
                return;
            };
            let matrix = stream
                .dict
                .get(b"Matrix")
                .and_then(Object::as_array)
                .ok()
                .and_then(|items| operands_to_matrix(items))
                .unwrap_or(IDENTITY);
            // Форма без своих ресурсов берёт ресурсы того, кто её рисует, —
            // так их читают и PDFium, и PDF.js.
            let own = dict_entry(doc, &stream.dict, b"Resources");
            self.path.push(id);
            self.run(&ops, own.unwrap_or(resources), multiply(matrix, ctm));
            self.path.pop();
        }
    }

    fn form_ops(&mut self, id: ObjectId, stream: &Stream) -> Option<Rc<Vec<tokens::Op>>> {
        self.forms
            .entry(id)
            .or_insert_with(|| {
                let bytes = stream
                    .decompressed_content_with_limit(page_content::MAX_CONTENT_BYTES)
                    .ok()?;
                tokens::parse_ops(&bytes).ok().map(Rc::new)
            })
            .clone()
    }

    /// Помечает сканами картинки, занявшие весь лист страницы.
    ///
    /// Текст на странице — значит, поверх картинки лежит текстовый слой. Бумагу
    /// выправить можно, а вот повернуть картинку нельзя: буквы останутся на
    /// месте, а картинка уедет. Картинка, которая хоть где-то нарисована не во
    /// весь лист, сканом тоже не считается.
    fn mark_scans(&mut self) {
        if self.page_size.0 <= 0.0 || self.page_size.1 <= 0.0 {
            return;
        }
        for (id, drawn) in &self.page_draws {
            let size = (drawn.width_pt, drawn.height_pt);
            if !crate::ops::scanfix::covers_page(size, self.page_size) {
                self.usage.partial.insert(*id);
                continue;
            }
            if self.page_text {
                // Бумагу выправить можно, а повернуть — нет.
                self.usage.with_text.insert(*id);
            }
            self.usage.scans.insert(*id);
        }
    }

    /// Пути к картинкам, которых обход потока не меряет: узоры, мягкие маски
    /// графического состояния, шрифты Type3.
    fn mark_branches(&mut self, resources: &Dictionary) {
        let doc = self.doc;
        for key in [b"Pattern".as_slice(), b"ExtGState".as_slice()] {
            if let Some(bucket) = dict_entry(doc, resources, key) {
                for (_, value) in bucket.iter() {
                    self.mark_object(value);
                }
            }
        }
        if let Some(fonts) = dict_entry(doc, resources, b"Font") {
            for (_, value) in fonts.iter() {
                if let Object::Dictionary(font) = resolve(doc, value) {
                    if font.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Type3".as_slice()) {
                        self.mark_object(value);
                    }
                }
            }
        }
    }

    /// Помечает неизмеренными все картинки, достижимые от объекта.
    ///
    /// Обход по ссылкам, а не по смыслу ключей: лишняя пометка стоит лишь
    /// несжатой картинки, а пропущенная — испорченной. Дерево страниц
    /// обходится стороной, иначе через `/Parent` пометилось бы всё.
    fn mark_object(&mut self, object: &Object) {
        let doc = self.doc;
        let mut pending: Vec<&Object> = vec![object];
        while let Some(object) = pending.pop() {
            let dict = match object {
                Object::Reference(id) => {
                    if !self.marked.insert(*id) {
                        continue;
                    }
                    if let Ok(target) = doc.get_object(*id) {
                        if matches!(target, Object::Stream(stream) if is_image(stream)) {
                            self.usage.unmeasured.insert(*id);
                        }
                        pending.push(target);
                    }
                    continue;
                }
                Object::Array(items) => {
                    pending.extend(items.iter());
                    continue;
                }
                Object::Dictionary(dict) => dict,
                Object::Stream(stream) => &stream.dict,
                _ => continue,
            };
            let kind = dict.get(b"Type").and_then(Object::as_name).unwrap_or(b"");
            if kind == b"Page" || kind == b"Pages" {
                continue;
            }
            pending.extend(
                dict.iter()
                    .filter(|(key, _)| key.as_slice() != b"Parent" && key.as_slice() != b"P")
                    .map(|(_, value)| value),
            );
        }
    }
}

/// Собирает по всему документу размеры отрисовки картинок и картинки с
/// неизмеренными отрисовками.
pub(crate) fn measure_images(
    doc: &Document,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<ImageUsage> {
    let mut walker = Walker {
        doc,
        usage: ImageUsage::default(),
        forms: HashMap::new(),
        marked: HashSet::new(),
        path: Vec::new(),
        operators: 0,
        gave_up: false,
        page_size: (0.0, 0.0),
        page_draws: HashMap::new(),
        page_text: false,
    };
    let pages = pdfdoc::page_ids(doc);
    // Отчёт идёт по страницам: обход меряет каждую из них, и по счётчику
    // видно, документ как разбирается. Номер страницы — в документе,
    // поэтому он совпадает с порядком обхода.
    let total = pages.len() as u32;
    let mut done = 0u32;
    for (index, page_id) in pages.iter().enumerate() {
        watch.check()?;
        walker.page(*page_id);
        if walker.gave_up {
            break;
        }
        done += 1;
        progress::page(done, total, index as u32 + 1);
    }
    let mut usage = walker.usage;
    if walker.gave_up {
        // Обход не дошёл до конца — ни одна картинка не измерена наверняка.
        usage.drawn.clear();
    }
    Ok(usage)
}

/// Картинки, которые служат маской другой картинке: `/SMask` и `/Mask`,
/// когда она поток, а не массив цветов.
pub(crate) fn mask_ids(doc: &Document) -> HashSet<ObjectId> {
    let mut masks = HashSet::new();
    for object in doc.objects.values() {
        let Ok(stream) = object.as_stream() else { continue };
        if !is_image(stream) {
            continue;
        }
        for key in [b"SMask".as_slice(), b"Mask".as_slice()] {
            if let Ok(id) = stream.dict.get(key).and_then(Object::as_reference) {
                masks.insert(id);
            }
        }
    }
    masks
}

// ---------------------------------------------------------------------------
// Разбор изображений
// ---------------------------------------------------------------------------

fn stream_filters(stream: &Stream) -> Vec<String> {
    match stream.dict.get(b"Filter") {
        Ok(Object::Name(n)) => vec![String::from_utf8_lossy(n).to_string()],
        Ok(Object::Array(items)) => items
            .iter()
            .filter_map(|o| o.as_name().ok())
            .map(|n| String::from_utf8_lossy(n).to_string())
            .collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Gray,
    Rgb,
    Cmyk,
}

impl Kind {
    pub(crate) fn components(self) -> usize {
        match self {
            Kind::Gray => 1,
            Kind::Rgb => 3,
            Kind::Cmyk => 4,
        }
    }
}

/// Пространство цвета картинки: сколько в нём каналов и чем оно записано.
///
/// `ICCBased` — это большинство картинок из современных программ, и число
/// каналов у него лежит в `/N` профиля. Профиль с отсчётами вне `[0 1]` (так
/// бывает у профилей на основе Lab) не разбирается: пересчитывать `/Range`
/// здесь некому.
pub(crate) fn image_space(doc: &Document, stream: &Stream) -> Option<(Kind, Object)> {
    let object = stream.dict.get(b"ColorSpace").ok()?;
    let kind = match resolve(doc, object) {
        Object::Name(name) => match name.as_slice() {
            b"DeviceGray" => Kind::Gray,
            b"DeviceRGB" => Kind::Rgb,
            b"DeviceCMYK" => Kind::Cmyk,
            _ => return None,
        },
        Object::Array(items) => match items.first().and_then(|o| o.as_name().ok())? {
            b"CalGray" => Kind::Gray,
            b"CalRGB" => Kind::Rgb,
            b"ICCBased" => {
                let profile = resolve(doc, items.get(1)?).as_stream().ok()?;
                if let Ok(range) = profile.dict.get(b"Range").and_then(Object::as_array) {
                    let unit = range.chunks(2).all(|pair| {
                        pair.len() == 2
                            && pair[0].as_float().ok() == Some(0.0)
                            && pair[1].as_float().ok() == Some(1.0)
                    });
                    if !unit {
                        return None;
                    }
                }
                match profile.dict.get(b"N").and_then(Object::as_i64).ok()? {
                    1 => Kind::Gray,
                    3 => Kind::Rgb,
                    4 => Kind::Cmyk,
                    _ => return None,
                }
            }
            _ => return None,
        },
        _ => return None,
    };
    Some((kind, object.clone()))
}

/// `/Decode` по каналам; без массива — `[0 1]` у каждого. `None` — массив не
/// того размера или не из чисел: такую картинку не трогаем.
fn decode_ranges(stream: &Stream, components: usize) -> Option<Vec<(f32, f32)>> {
    let Ok(items) = stream.dict.get(b"Decode").and_then(Object::as_array) else {
        return Some(vec![(0.0, 1.0); components]);
    };
    if items.len() != components * 2 {
        return None;
    }
    items
        .chunks(2)
        .map(|pair| Some((pair[0].as_float().ok()?, pair[1].as_float().ok()?)))
        .collect()
}

/// Применяет `/Decode` к отсчётам (32000-1, 8.9.5.2): запись картинки его
/// снимает, и неприменённый `[1 0]` давал негатив.
fn apply_decode(pixels: &mut DynamicImage, ranges: &[(f32, f32)]) {
    if ranges.iter().all(|&range| range == (0.0, 1.0)) {
        return;
    }
    let tables: Vec<[u8; 256]> = ranges
        .iter()
        .map(|&(low, high)| {
            let mut table = [0u8; 256];
            for (sample, slot) in table.iter_mut().enumerate() {
                let value = low + sample as f32 / 255.0 * (high - low);
                *slot = (value * 255.0).round().clamp(0.0, 255.0) as u8;
            }
            table
        })
        .collect();
    match pixels {
        DynamicImage::ImageLuma8(gray) => {
            for pixel in gray.pixels_mut() {
                pixel[0] = tables[0][pixel[0] as usize];
            }
        }
        DynamicImage::ImageRgb8(rgb) => {
            for pixel in rgb.pixels_mut() {
                for channel in 0..3 {
                    pixel[channel] = tables[channel][pixel[channel] as usize];
                }
            }
        }
        _ => {}
    }
}

/// Картинка, приведённая к растру.
struct Decoded {
    pixels: DynamicImage,
    /// Пространство, в котором лежат отсчёты: исходное, если они остались в
    /// нём, — тогда при записи оно и остаётся, вместе с профилем ICC. `None` —
    /// отсчёты уже в sRGB.
    space: Option<Object>,
}

/// Разжимает поток-картинку и разворачивает предиктор PNG.
///
/// Разжимаем и разворачиваем сами, а не через `lopdf`: lopdf 0.44 в фильтре
/// Average считает предсказание как `left + above/2` вместо правильного
/// `(left + above)/2`. Ошибка копится вдоль строки (соседний пиксель идёт в
/// расчёт следующего) и уходит дальше по строкам вниз — из-за чего целые
/// полосы страницы, где цветные плашки, превращаются в мусор. PDFium и
/// просмотрщики считают правильно, поэтому в самом документе страница цела,
/// а в сжатом выходила битой.
///
/// `None` — поток не наш: тогда картинку лучше не трогать вовсе.
fn inflate_pixels(doc: &Document, stream: &Stream, components: usize, bpc: i64) -> Option<Vec<u8>> {
    let filters = stream_filters(stream);
    let inflated = if filters.is_empty() {
        // Поток без фильтра — данные уже как есть.
        stream.content.clone()
    } else if filters.iter().all(|f| f == "FlateDecode") {
        inflate(&stream.content)?
    } else {
        // Остальные фильтры (LZW, ASCII85) разбирает lopdf — предиктор он там
        // и снимает сам. Второй раз разворачивать нельзя.
        return stream.decompressed_content().ok();
    };
    let Some(params) = decode_params(doc, stream) else {
        return Some(inflated);
    };
    let predictor = params.get(b"Predictor").and_then(Object::as_i64).unwrap_or(1);
    if !(10..=15).contains(&predictor) {
        return Some(inflated);
    }
    let width = stream.dict.get(b"Width").ok()?.as_i64().ok()? as usize;
    let height = stream.dict.get(b"Height").ok()?.as_i64().ok()? as usize;
    let columns = params
        .get(b"Columns")
        .and_then(Object::as_i64)
        .unwrap_or(width as i64)
        .max(1) as usize;
    let bits = params
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(bpc)
        .max(8) as usize;
    let colors = params
        .get(b"Colors")
        .and_then(Object::as_i64)
        .unwrap_or(components as i64)
        .max(1) as usize;
    unfilter_png(&inflated, columns, height, colors * bits / 8)
}

/// Параметры декодирования потока: `/DecodeParms` — прямо или по ссылке.
fn decode_params(doc: &Document, stream: &Stream) -> Option<Dictionary> {
    let value = stream.dict.get(b"DecodeParms").ok()?;
    match resolve(doc, &value) {
        Object::Dictionary(params) => Some(params.clone()),
        _ => None,
    }
}

/// Распаковывает поток zlib. Запасной путь — без заголовка zlib.
fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    if flate2::read::ZlibDecoder::new(data)
        .read_to_end(&mut out)
        .is_ok()
    {
        return Some(out);
    }
    if data.len() > 2 {
        let mut out = Vec::new();
        if flate2::read::DeflateDecoder::new(&data[2..])
            .read_to_end(&mut out)
            .is_ok()
        {
            return Some(out);
        }
    }
    None
}

/// Разворачивает предиктор PNG — своей реализацией, с правильным Average.
///
/// Фильтры те же, что у PNG: 0 — как есть, 1 — «слева», 2 — «сверху»,
/// 3 — «среднее», 4 — «Пэтса». В каждой строке первым байтом идёт номер
/// фильтра.
fn unfilter_png(data: &[u8], columns: usize, height: usize, bytes_per_pixel: usize) -> Option<Vec<u8>> {
    let stride = columns * bytes_per_pixel;
    if data.len() != (stride + 1) * height {
        // Не предсказанные данные: разворачивать нечего.
        return None;
    }
    let mut out = vec![0u8; stride * height];
    for y in 0..height {
        let row_start = y * (stride + 1);
        let filter = data[row_start];
        let base = y * stride;
        out[base..base + stride].copy_from_slice(&data[row_start + 1..row_start + 1 + stride]);
        let (head, tail) = out.split_at_mut(base);
        let row = &mut tail[..stride];
        let previous: &[u8] = if y == 0 {
            &[]
        } else {
            &head[(y - 1) * stride..]
        };
        match filter {
            0 => {}
            1 => {
                for i in bytes_per_pixel..stride {
                    row[i] = row[i].wrapping_add(row[i - bytes_per_pixel]);
                }
            }
            2 => {
                for i in 0..stride {
                    row[i] = row[i].wrapping_add(previous[i]);
                }
            }
            3 => {
                for i in 0..bytes_per_pixel.min(stride) {
                    row[i] = row[i].wrapping_add(previous[i] / 2);
                }
                for i in bytes_per_pixel.min(stride)..stride {
                    let left = row[i - bytes_per_pixel] as u16;
                    let above = previous[i] as u16;
                    row[i] = row[i].wrapping_add(((left + above) / 2) as u8);
                }
            }
            4 => {
                for i in 0..bytes_per_pixel.min(stride) {
                    row[i] = row[i].wrapping_add(previous[i]);
                }
                for i in bytes_per_pixel.min(stride)..stride {
                    let left = row[i - bytes_per_pixel];
                    let above = previous[i];
                    let upperleft = previous[i - bytes_per_pixel];
                    row[i] = row[i].wrapping_add(paeth_predict(left, above, upperleft));
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Предсказание «Пэтса» — по ближайшему из трёх соседей.
fn paeth_predict(left: u8, above: u8, upperleft: u8) -> u8 {
    let estimate = left as i16 + above as i16 - upperleft as i16;
    let to_left = (estimate - left as i16).abs();
    let to_above = (estimate - above as i16).abs();
    let to_upperleft = (estimate - upperleft as i16).abs();
    if to_left <= to_above && to_left <= to_upperleft {
        left
    } else if to_above <= to_upperleft {
        above
    } else {
        upperleft
    }
}

/// Приводит поток-изображение к обычному растру.
///
/// Серое и цветное в восемь бит разбираются здесь, CMYK — движком PDFium
/// (см. [`decode_with_pdfium`]). Экзотика (JPEG 2000, факсовое сжатие, JBIG2,
/// палитры, плашечные цвета) намеренно пропускается: пережимать её нечем, а
/// портить нельзя — такие изображения остаются как есть.
fn decode_image(doc: &Document, stream: &Stream) -> Option<Decoded> {
    let filters = stream_filters(stream);
    let width = stream.dict.get(b"Width").ok()?.as_i64().ok()? as u32;
    let height = stream.dict.get(b"Height").ok()?.as_i64().ok()? as u32;
    if width == 0 || height == 0 || width > 20_000 || height > 20_000 {
        return None;
    }
    if filters
        .iter()
        .any(|f| f == "JPXDecode" || f == "CCITTFaxDecode" || f == "JBIG2Decode")
    {
        return None;
    }
    if stream.dict.get(b"ImageMask").and_then(Object::as_bool).unwrap_or(false) {
        return None;
    }
    let bpc = stream
        .dict
        .get(b"BitsPerComponent")
        .ok()
        .and_then(|o| o.as_i64().ok())
        .unwrap_or(8);
    if bpc != 8 {
        return None;
    }
    let (kind, space) = image_space(doc, stream)?;
    let ranges = decode_ranges(stream, kind.components())?;
    if kind == Kind::Cmyk {
        let pixels = decode_with_pdfium(doc, stream, width, height)?;
        return Some(Decoded { pixels, space: None });
    }

    let mut pixels = if filters.iter().any(|f| f == "DCTDecode") {
        // Не через `image` напрямую: часть JPEG он читает мусором без ошибки,
        // и сжатие подменило бы им картинку. Отвергнутая остаётся как есть.
        // И не `decode_upright`: метку EXIF внутри PDF никто не читает, и
        // поворот по ней развернул бы картинку на уже свёрстанной странице.
        let decoded = imaging::decode_bytes(&stream.content).ok()?;
        match (kind, decoded) {
            (Kind::Gray, gray @ DynamicImage::ImageLuma8(_)) => gray,
            (Kind::Rgb, rgb @ DynamicImage::ImageRgb8(_)) => rgb,
            // Число каналов JPEG не совпало с пространством — не наш случай.
            _ => return None,
        }
    } else {
        // Разжимаем и разворачиваем предиктор сами: у lopdf в фильтре Average
        // ошибка, из-за которой цветные плашки страницы выходят мусором.
        let raw = inflate_pixels(doc, stream, kind.components(), bpc)?;
        let pixels = (width as usize) * (height as usize);
        match kind {
            Kind::Rgb if raw.len() >= pixels * 3 => {
                DynamicImage::ImageRgb8(image::RgbImage::from_raw(width, height, raw[..pixels * 3].to_vec())?)
            }
            Kind::Gray if raw.len() >= pixels => {
                DynamicImage::ImageLuma8(image::GrayImage::from_raw(width, height, raw[..pixels].to_vec())?)
            }
            _ => return None,
        }
    };
    apply_decode(&mut pixels, &ranges);
    Some(Decoded {
        pixels,
        space: Some(space),
    })
}

/// Раскодирует картинку движком PDFium — так, как её рисует страница.
///
/// Нужен для CMYK. Декодер JPEG внутри `image` считает любой CMYK-JPEG
/// инвертированным по соглашению Adobe и о `/Decode` не знает: файл,
/// записанный прямыми значениями (так пишет, например, Ghostscript), выходил
/// негативом, а грубый перевод CMYK в RGB уводил пурпурный в розовый. PDFium
/// применяет `/Decode` и свой перевод цвета, тот же, что при отрисовке, а
/// у `ICCBased` — профиль.
///
/// Ресурсных имён и номеров объектов PDFium не знает, поэтому картинка
/// уходит к нему отдельным документом, где она одна.
fn decode_with_pdfium(doc: &Document, stream: &Stream, width: u32, height: u32) -> Option<DynamicImage> {
    use pdfium_render::prelude::*;

    let bytes = single_image_pdf(doc, stream).ok()?;
    let document = pdfium_engine::open_bytes(bytes).ok()?;
    let page = document.pages().get(0).ok()?;
    let pixels = page
        .objects()
        .iter()
        .find_map(|object| object.as_image_object().and_then(|image| image.get_raw_image().ok()))?;
    if pixels.width() != width || pixels.height() != height {
        return None;
    }
    Some(DynamicImage::ImageRgb8(pixels.to_rgb8()))
}

/// Документ из одной картинки: только то, что нужно её пикселям, —
/// пространство цвета с профилем и параметры фильтра. Маски, слои и
/// метаданные к пикселям отношения не имеют.
fn single_image_pdf(doc: &Document, stream: &Stream) -> AppResult<Vec<u8>> {
    const KEEP: [&[u8]; 9] = [
        b"Type",
        b"Subtype",
        b"Width",
        b"Height",
        b"ColorSpace",
        b"BitsPerComponent",
        b"Filter",
        b"DecodeParms",
        b"Decode",
    ];
    let mut single = Document::with_version("1.7");
    let mut copied = HashMap::new();
    let mut picture = stream.clone();
    picture.dict = Dictionary::new();
    for (key, value) in stream.dict.iter() {
        if KEEP.contains(&key.as_slice()) {
            let value = copy_object(doc, &mut single, value, &mut copied, 0);
            picture.dict.set(key.clone(), value);
        }
    }
    let picture = single.add_object(picture);
    let content = single.add_object(Stream::new(dictionary! {}, b"q 100 0 0 100 0 0 cm /Im Do Q".to_vec()));
    let pages = single.new_object_id();
    let page = single.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im" => picture } },
        "Contents" => content,
    });
    single.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }),
    );
    let catalog = single.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    single.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    single.save_to(&mut bytes)?;
    Ok(bytes)
}

/// Переносит объект в другой документ вместе со всем, на что он ссылается.
fn copy_object(
    from: &Document,
    into: &mut Document,
    object: &Object,
    copied: &mut HashMap<ObjectId, ObjectId>,
    depth: usize,
) -> Object {
    if depth > 32 {
        return Object::Null;
    }
    match object {
        Object::Reference(id) => {
            if let Some(done) = copied.get(id) {
                return Object::Reference(*done);
            }
            let Ok(target) = from.get_object(*id) else {
                return Object::Null;
            };
            let new_id = into.new_object_id();
            copied.insert(*id, new_id);
            let value = copy_object(from, into, target, copied, depth + 1);
            into.objects.insert(new_id, value);
            Object::Reference(new_id)
        }
        Object::Array(items) => Object::Array(
            items
                .iter()
                .map(|item| copy_object(from, into, item, copied, depth + 1))
                .collect(),
        ),
        Object::Dictionary(dict) => Object::Dictionary(copy_dict(from, into, dict, copied, depth)),
        Object::Stream(stream) => {
            let mut copy = stream.clone();
            copy.dict = copy_dict(from, into, &stream.dict, copied, depth);
            Object::Stream(copy)
        }
        other => other.clone(),
    }
}

fn copy_dict(
    from: &Document,
    into: &mut Document,
    dict: &Dictionary,
    copied: &mut HashMap<ObjectId, ObjectId>,
    depth: usize,
) -> Dictionary {
    let mut copy = Dictionary::new();
    for (key, value) in dict.iter() {
        if key.as_slice() != b"Parent" {
            copy.set(key.clone(), copy_object(from, into, value, copied, depth + 1));
        }
    }
    copy
}

// ---------------------------------------------------------------------------
// Сжатие
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CompressLevel {
    /// Только структура: потоки, мусорные объекты, дубликаты. Пиксели не трогаем.
    Lossless,
    /// 200 dpi / качество 82 — печать не пострадает.
    #[default]
    Balanced,
    /// 150 dpi / качество 68 — комфортно для почты.
    Strong,
    /// 96 dpi / качество 45 — экран и мессенджеры.
    Extreme,
}

impl CompressLevel {
    pub(crate) fn image_params(self) -> Option<(u32, u8)> {
        match self {
            CompressLevel::Lossless => None,
            CompressLevel::Balanced => Some((200, 82)),
            CompressLevel::Strong => Some((150, 68)),
            CompressLevel::Extreme => Some((96, 45)),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressOptions {
    #[serde(default)]
    pub level: CompressLevel,
    /// Переопределяет разрешение из уровня.
    #[serde(default)]
    pub target_dpi: Option<u32>,
    /// Переопределяет качество JPEG из уровня.
    #[serde(default)]
    pub jpeg_quality: Option<u8>,
    /// Перевести изображения в оттенки серого.
    #[serde(default)]
    pub grayscale: bool,
    /// Монохромные страницы упаковывать в JBIG2 (один бит на пиксель).
    ///
    /// Кодируется generic region, без словаря символов: словарь подменяет
    /// похожие начертания, и в медицинском тексте «6» становится «8». Цветные
    /// страницы и страницы без контраста остаются обычными картинками.
    #[serde(default)]
    pub jbig2: bool,
    /// Удалить метаданные и миниатюры страниц.
    #[serde(default = "super::optimize::default_true")]
    pub strip_metadata: bool,
    /// Выровнять бумагу к белому на страницах-сканах.
    ///
    /// Скан с серой или желтоватой бумагой жмётся хуже: в кадре полно
    /// полутонов, которые ничего не несут. Нормализация оценивает бумагу и
    /// подтягивает её к белому, сохраняя контраст текста и оттенок цветных
    /// элементов.
    ///
    /// По умолчанию выключено: это правка картинки, а человек, нажавший
    /// «Сжать», ждёт сжатия, а не выправления листа.
    #[serde(default)]
    pub normalize_background: bool,
    /// Выровнять перекос страницы-скана.
    ///
    /// Лист, снятый или отсканированный чуть набок, в один бит на пиксель не
    /// проходит, и страница остаётся картинкой. Страницы с текстовым слоем
    /// не трогаются: поворот картинки сдвинул бы текст.
    #[serde(default)]
    pub deskew: bool,
}

/// Значения по умолчанию задаются вручную: производный `Default` не читает
/// `#[serde(default = "…")]` и оставил бы `strip_metadata` выключенным.
///
/// Расхождение проявляется только там, где параметры создаются из кода, а не
/// приходят из интерфейса, — например в пакетном движке. Интерфейс шлёт поле
/// всегда, и там метаданные снимались; в пакете — нет, и человек отправлял
/// документ с чужим именем, думая, что галочка была включена.
impl Default for CompressOptions {
    fn default() -> Self {
        CompressOptions {
            level: CompressLevel::default(),
            target_dpi: None,
            jpeg_quality: None,
            grayscale: false,
            jbig2: false,
            strip_metadata: default_true(),
            normalize_background: false,
            deskew: false,
        }
    }
}

pub(crate) fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompressReport {
    pub outcome: OpOutcome,
    pub original_size: u64,
    pub compressed_size: u64,
    /// Во сколько раз уменьшился файл.
    pub ratio: f32,
    pub images_processed: u32,
    pub images_skipped: u32,
    /// Сколько картинок ушло в JBIG2, одним битом на пиксель.
    pub images_bilevel: u32,
}

pub fn compress(
    source: &SourceRef,
    options: &CompressOptions,
    output: &Path,
) -> AppResult<CompressReport> {
    compress_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`compress`] с отменой: флаг проверяется на границе страницы и картинки.
///
/// Остановленная операция не оставляет выходного файла: запись идёт через
/// временный файл и начинается только после последней проверки.
pub fn compress_watched(
    source: &SourceRef,
    options: &CompressOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<CompressReport> {
    let timer = Timer::start();
    watch.check()?;
    let input = source.as_path();
    let original_size = util::file_size(&input);
    let mut doc = pdfdoc::load(&input, source.password())?;

    let mut images_processed = 0u32;
    let mut images_skipped = 0u32;
    let mut images_bilevel = 0u32;
    // Картинки, которые не пережимали повторно: они уже сжаты не хуже, чем
    // просит режим, и повторное сжатие только испортило бы их.
    let mut already_compressed = 0u32;
    // Сканов, у которых выровняли бумагу и выправили перекос.
    let mut normalized = 0u32;
    let mut deskewed = 0u32;
    // Картинки, которые мы сами пережали: их второй раз не трогаем.
    let mut rewritten: HashSet<ObjectId> = HashSet::new();
    let mut notes: Vec<String> = Vec::new();

    if let Some((level_dpi, level_quality)) = options.level.image_params() {
        let target_dpi = options.target_dpi.unwrap_or(level_dpi).max(36);
        let quality = options.jpeg_quality.unwrap_or(level_quality).clamp(10, 100);
        let usage = measure_images(&doc, watch)?;
        let masks = mask_ids(&doc);

        // Маски в перебор не идут: их ведёт `resize_mask` вслед за хозяйкой.
        // Пережатая сама по себе — например, потому, что страница рисует её
        // ещё и как обычную серую картинку, — маска ушла бы в RGB и JPEG.
        let images = doc
            .objects
            .iter()
            .filter(|(id, object)| {
                !masks.contains(*id) && object.as_stream().map(is_image).unwrap_or(false)
            })
            .count() as u32;
        let mut candidates: Vec<ObjectId> = usage
            .drawn
            .keys()
            .filter(|id| !masks.contains(*id) && !usage.unmeasured.contains(*id))
            .copied()
            .collect();
        // Порядок не должен зависеть от хэша: маску, общую для двух картинок,
        // ведёт последняя из них.
        candidates.sort();

        let settings = ShrinkSettings {
            target_dpi,
            quality,
            grayscale: options.grayscale,
            jbig2: options.jbig2,
            // Прогрессивная развёртка — для обычных режимов. Путь PDF/A
            // (`convert_from::to_pdfa`) сжатием не пользуется, а если
            // захочет, ему достанется baseline: там важнее предсказуемость
            // для принтеров и валидаторов, чем ещё несколько процентов.
            progressive: true,
            normalize_background: options.normalize_background,
            deskew: options.deskew,
        };
        // Картинки — свои единицы работы: страницы к этому моменту уже
        // перебраны, и «страниц» в подписи было бы враньём.
        let candidates_total = candidates.len() as u32;
        let mut candidates_done = 0u32;
        // Тяжёлая часть — разбор растра, масштабирование и кодирование —
        // идёт по потокам: картинки друг от друга не зависят, а работы там
        // больше, чем во всём остальном сжатии вместе взятого.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads((num_cpus().saturating_sub(1)).max(1))
            .build();
        let prepared: Vec<(ObjectId, Outcome)> = {
            // Документ на этой фазе только читается — общий и неизменный.
            let source: &Document = &doc;
            let prepare = |id: &ObjectId| {
                let result = shrink_prepare(
                    source,
                    *id,
                    usage.drawn[id],
                    usage.is_scan(*id),
                    usage.can_deskew(*id),
                    settings,
                )
                .unwrap_or(Outcome::Untouched);
                (*id, result)
            };
            match pool {
                Ok(pool) => pool.install(|| candidates.par_iter().map(prepare).collect()),
                // Пул не собрался — считаем по одному, лишь бы не отказывать.
                Err(_) => candidates.iter().map(prepare).collect(),
            }
        };
        for (id, ready) in prepared {
            watch.check()?;
            match ready {
                Outcome::Ready(ready) => {
                    let kind = ready.kind;
                    if ready.normalized {
                        normalized += 1;
                    }
                    if ready.deskewed {
                        deskewed += 1;
                    }
                    if shrink_apply(&mut doc, id, ready, &usage.unmeasured).is_ok() {
                        images_processed += 1;
                        if kind == Shrunk::Jbig2 {
                            images_bilevel += 1;
                        }
                        rewritten.insert(id);
                    }
                }
                // Картинка уже сжата не хуже просимого: пережимать её нельзя,
                // но lossless-перепаковка ей ещё предстоит.
                Outcome::AlreadyCompressed => already_compressed += 1,
                Outcome::Untouched => {}
            }
            candidates_done += 1;
            // Ход работы отчитывается здесь, а не в потоках: приёмник прогресса
            // живёт в потоке операции и в чужие потоки не виден.
            progress::named(candidates_done, candidates_total, "изображений");
        }
        images_skipped = images.saturating_sub(images_processed);
        if already_compressed > 0 {
            notes.push(format!(
                "Картинок пропущено от двойного сжатия: {already_compressed}"
            ));
        }
        if normalized > 0 {
            notes.push(format!("Фон выровнен на {normalized} сканах"));
        }
        if deskewed > 0 {
            notes.push(format!("Перекос выправлен на {deskewed} сканах"));
        }
        if options.deskew {
            let skipped = usage.deskew_skipped();
            if skipped > 0 {
                notes.push(format!(
                    "Перекос не выправлен на {skipped} сканах с текстовым слоем: \
                     сдвинулась бы картинка, а буквы остались на месте"
                ));
            }
        }
    }

    // Чистка без потери качества: встроенные миниатюры, приватные данные
    // программ и перепаковка потоков в Flate. Делаем до структурного прохода,
    // чтобы выброшенное ушло из файла вместе с недостижимыми объектами.
    let cleanup = cleanup(&mut doc, options.strip_metadata);
    if cleanup.thumbnails > 0 {
        notes.push(format!("Встроенных миниатюр убрано: {}", cleanup.thumbnails));
    }
    if cleanup.piece_info > 0 {
        notes.push(format!(
            "Приватных данных программ (/PieceInfo) убрано: {}",
            cleanup.piece_info
        ));
    }
    if cleanup.repacked > 0 {
        notes.push(format!(
            "Потоков перепаковано в Flate: {} (освобождено {} байт)",
            cleanup.repacked, cleanup.saved_bytes
        ));
    }

    // Шрифты урезаем всегда, в любом режиме: глифов, не встречающихся в
    // тексте, документу не нужно, а весят они порой больше картинок.
    //
    // Делаем это **до** общего прохода сжатия: новый поток шрифта кладём без
    // фильтра, и сожмёт его общий проход — тем же `libdeflate` уровня 12.
    let fonts = crate::ops::fontsubset::subset_fonts(&mut doc);
    if fonts.fonts > 0 {
        notes.push(format!(
            "Шрифтов урезано: {} (программы похудели на {} КБ)",
            fonts.fonts,
            fonts.saved / 1024
        ));
    }

    // Структурный проход: выбрасываем недостижимые объекты, схлопываем
    // одинаковые потоки и сжимаем потоки.
    pdfdoc::delete_empty_streams(&mut doc);
    pdfdoc::prune_unreferenced(&mut doc);
    let deduped = dedupe_streams(&mut doc);
    if deduped > 0 {
        notes.push(format!("Одинаковых потоков схлопнуто: {deduped}"));
    }
    doc.renumber_objects();
    doc.compress();

    // Дальше — два прохода, которые `lopdf` не умеет.
    //
    // Первый: потоки, что уже сжаты, он не трогает, а картинки-сканы — это и
    // есть основной вес в документе. Пережимаем их `libdeflater` уровня 12.
    let repacked_streams = deflate_streams(&mut doc);
    if repacked_streams > 0 {
        notes.push(format!("Потоков пережато заново: {repacked_streams}"));
    }

    // Второй: JPEG-картинки, которые мы не пережали (в режиме без потерь —
    // все), перепаковываем без потерь. Коэффициенты DCT те же, меняются
    // только таблицы Хаффмана.
    let repacked_jpegs = repack_jpegs(&mut doc, &rewritten);
    if repacked_jpegs > 0 {
        notes.push(format!("Картинок перепаковано без потерь: {repacked_jpegs}"));
    }

    doc.change_producer("marinPDF");

    // Метаданные снимаем **после** `change_producer`: он сам создаёт `/Info`
    // с Producer, и снятый раньше он вернулся бы. А снятые объекты остаются
    // в документе сиротами — писатель lopdf выкладывает все объекты,
    // достижимые или нет, — поэтому после снятия недостижимое выбрасываем
    // ещё раз. Иначе в файл уедут и `/Info` с автором, и потоки XMP.
    if options.strip_metadata {
        notes.extend(crate::ops::privacy::strip_metadata(&mut doc));
        pdfdoc::prune_unreferenced(&mut doc);
        doc.renumber_objects();
    }

    // Современный формат записи: объекты пакуются в общие потоки, таблица
    // ссылок тоже сжимается. На документах с тысячами мелких объектов это даёт
    // ещё 10–25 % сверх сжатия содержимого. Писатель общий с остальными
    // операциями — [`pdfdoc::write_document`].
    //
    // Запись через временный файл: если сжатие оборвётся на середине, у
    // человека останется прежний файл, а не обрезанный.
    watch.check()?;
    progress::writing();
    pdfdoc::write_document(&mut doc, output)?;

    let compressed_size = util::file_size(output);
    let page_count = pdfdoc::page_count(&doc);

    let mut outcome = OpOutcome::single(output, page_count, timer.ms());
    for note in notes {
        outcome = outcome.note(note);
    }

    Ok(CompressReport {
        outcome,
        original_size,
        compressed_size,
        ratio: if compressed_size == 0 {
            1.0
        } else {
            original_size as f32 / compressed_size as f32
        },
        images_processed,
        images_skipped,
        images_bilevel,
    })
}

// ---------------------------------------------------------------------------
// Дубликаты потоков
// ---------------------------------------------------------------------------

/// Канонические байты объекта: одинаковые по смыслу словари дают одинаковый
/// результат независимо от порядка ключей.
fn canonical_of(object: &Object, out: &mut Vec<u8>) {
    match object {
        Object::Null => out.push(b'0'),
        Object::Boolean(value) => {
            out.push(b'B');
            out.push(u8::from(*value));
        }
        Object::Integer(value) => {
            out.push(b'I');
            out.extend_from_slice(&value.to_le_bytes());
        }
        Object::Real(value) => {
            out.push(b'R');
            out.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        Object::Name(name) => {
            out.push(b'N');
            out.extend_from_slice(name);
            out.push(0);
        }
        Object::String(bytes, format) => {
            out.push(b'S');
            out.push(match format {
                lopdf::StringFormat::Literal => b'L',
                _ => b'H',
            });
            out.extend_from_slice(bytes);
            out.push(0);
        }
        Object::Array(items) => {
            out.push(b'[');
            for item in items {
                canonical_of(item, out);
            }
            out.push(b']');
        }
        Object::Dictionary(dict) => {
            out.push(b'<');
            let mut keys: Vec<&Vec<u8>> = dict.iter().map(|(key, _)| key).collect();
            keys.sort();
            for key in keys {
                out.extend_from_slice(key);
                out.push(0);
                if let Ok(value) = dict.get(key) {
                    canonical_of(value, out);
                }
            }
            out.push(b'>');
        }
        Object::Stream(stream) => {
            out.push(b's');
            canonical_of(&Object::Dictionary(stream.dict.clone()), out);
            out.extend_from_slice(&stream.content);
        }
        Object::Reference(id) => {
            out.push(b'X');
            out.extend_from_slice(&id.0.to_le_bytes());
            out.extend_from_slice(&id.1.to_le_bytes());
        }
    }
}

/// Схлопывает побайтно одинаковые потоки: оставляет один экземпляр, а ссылки
/// переписывает на него.
///
/// Страницы-дубликаты, одинаковые шрифты и повторяющиеся картинки встречаются
/// в документах постоянно, и каждый такой поток лежит в файле второй раз.
/// Сравниваются и содержимое, и словарь потока: два потока с одинаковыми
/// байтами, но разными `/SMask` или `/DecodeParms` — разные картинки.
fn dedupe_streams(doc: &mut Document) -> usize {
    let mut first: HashMap<[u8; 32], ObjectId> = HashMap::new();
    let mut remap: HashMap<ObjectId, ObjectId> = HashMap::new();

    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(stream) = doc.objects.get(&id).and_then(|object| object.as_stream().ok()) else {
            continue;
        };
        // Служебные потоки писателя трогать нельзя: их собирает он сам.
        let kind = stream
            .dict
            .get(b"Type")
            .ok()
            .and_then(|object| object.as_name().ok());
        if matches!(kind, Some(b"XRef") | Some(b"ObjStm")) {
            continue;
        }
        let mut dict = stream.dict.clone();
        // `/Length` производный от содержимого — в сравнении он лишний.
        dict.remove(b"Length");

        let mut canonical = Vec::new();
        canonical_of(&Object::Dictionary(dict), &mut canonical);
        let mut hasher = Sha256::new();
        hasher.update(&canonical);
        hasher.update(&stream.content);
        let digest = hasher.finalize();
        let mut key = [0u8; 32];
        key.copy_from_slice(&digest);

        match first.get(&key) {
            Some(keep) => {
                remap.insert(id, *keep);
            }
            None => {
                first.insert(key, id);
            }
        }
    }

    if remap.is_empty() {
        return 0;
    }
    for object in doc.objects.values_mut() {
        remap_references(object, &remap);
    }
    for (_, value) in doc.trailer.iter_mut() {
        remap_references(value, &remap);
    }
    for id in remap.keys() {
        doc.objects.remove(id);
    }
    remap.len()
}

fn remap_references(object: &mut Object, remap: &HashMap<ObjectId, ObjectId>) {
    match object {
        Object::Reference(id) => {
            if let Some(keep) = remap.get(id) {
                *id = *keep;
            }
        }
        Object::Array(items) => {
            for item in items {
                remap_references(item, remap);
            }
        }
        Object::Dictionary(dict) => {
            for (_, value) in dict.iter_mut() {
                remap_references(value, remap);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter_mut() {
                remap_references(value, remap);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Сжатие до целевого размера
// ---------------------------------------------------------------------------

/// Ступени агрессивности: `(разрешение картинок, качество JPEG)`.
///
/// Размер результата убывает с ростом номера ступени — на этом держится
/// бинарный поиск. Последняя ступень — самый жёсткий режим, который ещё
/// оставляет текст читаемым.
const TARGET_STEPS: [(u32, u8); 12] = [
    (300, 90),
    (250, 85),
    (200, 80),
    (150, 75),
    (150, 60),
    (120, 55),
    (100, 50),
    (96, 40),
    (72, 35),
    (72, 30),
    (72, 27),
    (72, 25),
];

/// Запас, чтобы результат не оказался «впритык» к цели: файл на самой границе
/// после пересылки и перекодирования почтой снова вырастет.
const TARGET_MARGIN: f64 = 0.98;

/// Двенадцать ступеней бинарный поиск перебирает за четыре замера.
const MAX_PROBES: u32 = 4;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCompressOptions {
    /// Целевой размер результата в байтах.
    pub target_bytes: u64,
    #[serde(default)]
    pub grayscale: bool,
    #[serde(default)]
    pub jbig2: bool,
    #[serde(default = "default_true")]
    pub strip_metadata: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCompressReport {
    pub outcome: OpOutcome,
    pub original_size: u64,
    pub compressed_size: u64,
    pub ratio: f32,
    pub target_bytes: u64,
    /// Уложились ли в цель. `false` — достигнут минимум: меньше нельзя без
    /// потери текста.
    pub target_reached: bool,
    /// Сколько ступеней пришлось измерить.
    pub steps_tried: u32,
    /// Подобранное разрешение картинок; `null` — сжатие без потерь.
    pub dpi: Option<u32>,
    pub jpeg_quality: Option<u8>,
    /// Хватило ли сжатия без потерь.
    pub lossless: bool,
}

/// Сжимает документ так, чтобы результат влез в заданный размер.
///
/// Сначала пробуется сжатие без потерь: если оно уже укладывается в цель,
/// картинки не трогаются вовсе. Иначе по ступеням агрессивности идёт бинарный
/// поиск — по замерам настоящего файла, а не по оценке: размер зависит от
/// содержимого страниц, и угадать его заранее нельзя.
///
/// Каждая ступень — полноценный проход сжатия, поэтому на большом документе
/// операция занимает минуты. Это честная цена точного попадания в размер.
pub fn compress_to_target_size(
    source: &SourceRef,
    options: &TargetCompressOptions,
    output: &Path,
) -> AppResult<TargetCompressReport> {
    compress_to_target_size_watched(source, options, output, &crate::ops::cancel::Watch::quiet())
}

/// [`compress_to_target_size`] с отменой: флаг проверяется перед каждым замером.
///
/// Каждая ступень — полноценный проход сжатия, поэтому остановка между
/// замерами экономит минуты. Временный каталог убирается в любом случае, а
/// итоговый файл появляется только после последней проверки.
pub fn compress_to_target_size_watched(
    source: &SourceRef,
    options: &TargetCompressOptions,
    output: &Path,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<TargetCompressReport> {
    let timer = Timer::start();
    watch.check()?;
    if options.target_bytes == 0 {
        return Err(AppError::msg("Целевой размер должен быть больше нуля"));
    }
    let original_size = util::file_size(&source.as_path());
    let scratch = util::scratch_dir("target-size")?;
    let result = search_target(source, options, output, original_size, &scratch, &timer, watch);
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// Минимальная ступень, на которой размер не превышает порог.
///
/// Бинарный поиск по возрастающей агрессивности: ступень `n + 1` сжимает не
/// слабее ступени `n`. Замеров не больше `MAX_PROBES` — двенадцать ступеней
/// так перебираются за четыре шага; если ответ не успели измерить, его
/// измеряет вызывающий.
fn find_step(
    steps: usize,
    threshold: u64,
    measure: &mut dyn FnMut(usize) -> AppResult<u64>,
) -> AppResult<(usize, u32)> {
    let mut low = 0usize;
    let mut high = steps - 1;
    let mut tried = 0u32;
    while low < high && tried < MAX_PROBES {
        let middle = (low + high) / 2;
        let size = measure(middle)?;
        tried += 1;
        if size <= threshold {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    Ok((low, tried))
}

/// Одна ступень: сжать в отдельный файл и вернуть его вместе с отчётом.
fn probe_target(
    source: &SourceRef,
    options: &TargetCompressOptions,
    scratch: &Path,
    index: usize,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<(PathBuf, CompressReport)> {
    watch.check()?;
    let (dpi, quality) = TARGET_STEPS[index];
    let path = scratch.join(format!("step-{index}.pdf"));
    let settings = CompressOptions {
        level: CompressLevel::Balanced,
        target_dpi: Some(dpi),
        jpeg_quality: Some(quality),
        grayscale: options.grayscale,
        jbig2: options.jbig2,
        strip_metadata: options.strip_metadata,
        normalize_background: false,
        deskew: false,
    };
    let report = compress_watched(source, &settings, &path, watch)?;
    Ok((path, report))
}

#[allow(clippy::too_many_arguments)]
fn search_target(
    source: &SourceRef,
    options: &TargetCompressOptions,
    output: &Path,
    original_size: u64,
    scratch: &Path,
    timer: &Timer,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<TargetCompressReport> {
    watch.check()?;
    // Сначала без потерь: лишние объекты, пересжатие потоков, дубликаты.
    let lossless_path = scratch.join("lossless.pdf");
    let lossless = CompressOptions {
        level: CompressLevel::Lossless,
        strip_metadata: options.strip_metadata,
        ..CompressOptions::default()
    };
    let lossless_report = compress_watched(source, &lossless, &lossless_path, watch)?;
    if lossless_report.compressed_size <= options.target_bytes {
        util::copy_atomic(&lossless_path, output)?;
        return Ok(finish_target(
            output,
            original_size,
            options,
            lossless_report,
            true,
            true,
            1,
            None,
            timer,
        ));
    }

    let threshold = (options.target_bytes as f64 * TARGET_MARGIN) as u64;
    let mut reports: Vec<Option<CompressReport>> = vec![None; TARGET_STEPS.len()];
    let mut paths: Vec<Option<PathBuf>> = vec![None; TARGET_STEPS.len()];

    let (answer, probes) = find_step(TARGET_STEPS.len(), threshold, &mut |index| {
        let (path, report) = probe_target(source, options, scratch, index, watch)?;
        let size = report.compressed_size;
        paths[index] = Some(path);
        reports[index] = Some(report);
        Ok(size)
    })?;

    // Ответ — ступень `answer`. Если её не мерили (поиск упёрся в лимит
    // замеров), мерим один раз: без замера нельзя ни отдать файл, ни сказать
    // человеку правду о результате.
    let mut tried = probes;
    if reports[answer].is_none() {
        let (path, report) = probe_target(source, options, scratch, answer, watch)?;
        tried += 1;
        paths[answer] = Some(path);
        reports[answer] = Some(report);
    }

    let report = reports[answer].take().expect("ступень измерена");
    let winner = paths[answer].take().expect("файл ступени есть");
    watch.check()?;
    util::copy_atomic(&winner, output)?;
    let reached = report.compressed_size <= options.target_bytes;
    let (dpi, quality) = TARGET_STEPS[answer];
    Ok(finish_target(
        output,
        original_size,
        options,
        report,
        reached,
        false,
        tried,
        Some((dpi, quality)),
        timer,
    ))
}

#[allow(clippy::too_many_arguments)]
fn finish_target(
    output: &Path,
    original_size: u64,
    options: &TargetCompressOptions,
    report: CompressReport,
    reached: bool,
    lossless: bool,
    tried: u32,
    step: Option<(u32, u8)>,
    timer: &Timer,
) -> TargetCompressReport {
    let compressed_size = util::file_size(output);
    let mut outcome = OpOutcome::single(output, report.outcome.page_count, timer.ms());
    for note in report.outcome.notes {
        outcome = outcome.note(note);
    }
    outcome = match step {
        Some((dpi, quality)) if reached => {
            outcome.note(format!("Подобрана ступень: {dpi} dpi, качество JPEG {quality}"))
        }
        Some((dpi, quality)) => outcome.note(format!(
            "Минимально достижимый размер без потери текста — {:.2} МБ (ступень {dpi} dpi, качество JPEG {quality})",
            compressed_size as f64 / 1024.0 / 1024.0
        )),
        None => outcome.note("Сжатие без потерь уже уложилось в целевой размер"),
    };

    TargetCompressReport {
        outcome,
        original_size,
        compressed_size,
        ratio: if compressed_size == 0 {
            1.0
        } else {
            original_size as f32 / compressed_size as f32
        },
        target_bytes: options.target_bytes,
        target_reached: reached,
        steps_tried: tried,
        dpi: step.map(|(dpi, _)| dpi),
        jpeg_quality: step.map(|(_, quality)| quality),
        lossless,
    }
}

#[cfg(test)]
mod target_size_tests {
    use super::*;

    /// Ступени идут по возрастающей агрессивности, а размер — по убыванию.
    #[test]
    fn the_search_picks_the_gentlest_step_that_fits() {
        // Размер ступени n: 1000 − 100n. Под порог 550 подходят ступени с пяти.
        let (answer, probes) =
            find_step(12, 550, &mut |index| Ok(1000 - 100 * index as u64)).expect("поиск");
        assert_eq!(answer, 5);
        assert!(probes <= MAX_PROBES, "замеров больше четырёх");
    }

    #[test]
    fn an_unreachable_target_falls_back_to_the_last_step() {
        // Самая жёсткая ступень даёт 450 — меньше порога 10 не бывает.
        let (answer, _) =
            find_step(12, 10, &mut |index| Ok(1000 - 50 * index as u64)).expect("поиск");
        assert_eq!(answer, TARGET_STEPS.len() - 1);
    }

    #[test]
    fn a_generous_target_keeps_the_first_step() {
        let (answer, probes) =
            find_step(12, 5000, &mut |index| Ok(1000 - 100 * index as u64)).expect("поиск");
        assert_eq!(answer, 0);
        assert_eq!(probes, MAX_PROBES);
    }

    #[test]
    fn identical_streams_are_collapsed() {
        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let first = doc.add_object(lopdf::Stream::new(
            lopdf::dictionary! {},
            "BT /F1 12 Tf (одно и то же) Tj ET".as_bytes().to_vec(),
        ));
        let second = doc.add_object(lopdf::Stream::new(
            lopdf::dictionary! {},
            "BT /F1 12 Tf (одно и то же) Tj ET".as_bytes().to_vec(),
        ));
        let other = doc.add_object(lopdf::Stream::new(
            lopdf::dictionary! {},
            "BT /F1 12 Tf (другое) Tj ET".as_bytes().to_vec(),
        ));
        let mut kids = Vec::new();
        for contents in [first, second, other] {
            kids.push(doc.add_object(lopdf::dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
                "Contents" => contents,
            }));
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(lopdf::dictionary! {
                "Type" => "Pages",
                "Kids" => kids.iter().map(|id| Object::Reference(*id)).collect::<Vec<Object>>(),
                "Count" => 3,
            }),
        );
        let catalog = doc.add_object(lopdf::dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);

        assert_eq!(dedupe_streams(&mut doc), 1, "дубликат не схлопнут");
        assert!(doc.objects.get(&second).is_none(), "копия потока осталась");
        assert!(doc.objects.get(&other).is_some(), "разный поток удалён");

        // Вторая страница теперь рисует первый поток.
        let page_ids = pdfdoc::page_ids(&doc);
        let contents = doc
            .get_dictionary(page_ids[1])
            .expect("вторая страница")
            .get(b"Contents")
            .expect("содержимое")
            .as_reference()
            .expect("ссылка");
        assert_eq!(contents, first, "ссылка не переписана");
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ShrinkSettings {
    pub(crate) target_dpi: u32,
    pub(crate) quality: u8,
    pub(crate) grayscale: bool,
    /// Монохромные страницы упаковывать в JBIG2.
    pub(crate) jbig2: bool,
    /// Прогрессивная развёртка JPEG. Компактнее на 5–6 %, но читается тяжелее.
    pub(crate) progressive: bool,
    /// Выровнять бумагу к белому на страницах-сканах.
    pub(crate) normalize_background: bool,
    /// Выправить перекос страницы-скана.
    pub(crate) deskew: bool,
}

/// Насыщенность, за которой цвет считается видимым: 32 — это уже цвет, а не
/// шум развёртки.
const COLOUR_SPREAD: i32 = 32;

/// Светлого цвета на странице больше — заливка выцветает, а буквы заголовка
/// в один бите выдалбятся в контур. Пять промилле — это зелёный номер
/// страницы в углу и пара точек; бирюзовый заголовок даёт больше.
const LIGHT_COLOUR_LIMIT: u64 = 5;

/// Тёмного цвета больше — страница цветная по сути: оттенок сменился бы на
/// чёрный, но края плашек и букв поехали бы.
const DARK_COLOUR_LIMIT: u64 = 50;

/// Полутонов на странице больше трети — значит это не текст, а снимок.
const MIDTONE_LIMIT: u64 = 30;

/// Тёмного на странице больше трети — это тоже снимок.
const DARK_LIMIT: u64 = 35;

/// Уровни страницы: где бумага, где чернила и где между ними порог.
struct Tones {
    ink: u8,
    paper: u8,
    threshold: u8,
}

// ---------------------------------------------------------------------------
// Пережим потоков и перепаковка картинок
// ---------------------------------------------------------------------------

/// Пережимает потоки через `libdeflater`.
///
/// Формат тот же, что и `/FlateDecode` (zlib), но уровень 12 жмёт на 5–9 %
/// лучше `flate2` и работает не медленнее. `lopdf` сжимает только потоки без
/// фильтра и уже сжатые не трогает, поэтому картинки-сканы (а это и есть
/// основной вес в документе) оставались на прежнем уровне.
///
/// **Работа идёт по потокам.** Уровень 12 на гигабайне картинок — это минуты
/// одного ядра; на скане в 200 страниц «без потерь» ждал бы человек несколько
/// минут. Потоки друг от друга не зависят, поэтому сжатие каждого идёт в своём
/// потоке, а в документ результаты попадают по очереди.
///
/// Возвращает, сколько потоков стало меньше.
fn deflate_streams(doc: &mut Document) -> usize {
    // Зашифрованный документ не трогаем: содержимое потоков ещё зашифровано,
    // и сжатие слоём поверх шифра испортило бы файл.
    if doc.encryption_state.is_some() {
        return 0;
    }

    // Шаг первый — план: по документу решаем, что с каждым потоком, и
    // разворачиваем ссылки на `/DecodeParms`. Это дешёво и по одному потоку.
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    let plans: Vec<(ObjectId, DeflateKind, Option<Object>)> = ids
        .iter()
        .filter_map(|id| {
            let Some(Object::Stream(stream)) = doc.objects.get(id) else {
                return None;
            };
            let kind = deflate_kind(doc, stream)?;
            let params = predictor_params(doc, stream, kind.parms_index());
            Some((*id, kind, params))
        })
        .collect();
    if plans.is_empty() {
        return 0;
    }

    // Шаг второй — работа: сжатие каждого потока ни от кого не зависит.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads((num_cpus().saturating_sub(1)).max(1))
        .build();
    let results: Vec<Option<(Vec<u8>, Object, Option<Object>)>> = match pool {
        Ok(pool) => pool.install(|| {
            plans
                .par_iter()
                .map(|(id, kind, params)| {
                    let Some(Object::Stream(stream)) = doc.objects.get(id) else {
                        return None;
                    };
                    deflate_content(stream, kind, params.clone())
                })
                .collect()
        }),
        // Пул не собрался — жмём по одному, лишь бы не отказывать.
        Err(_) => plans
            .iter()
            .map(|(id, kind, params)| {
                let Some(Object::Stream(stream)) = doc.objects.get(id) else {
                    return None;
                };
                deflate_content(stream, kind, params.clone())
            })
            .collect(),
    };

    // Шаг третий — запись: содержимое меняем уже после того, как все потоки
    // посчитаны, иначе документ пришлось бы делить между потоками.
    let mut smaller = 0;
    for ((id, _, _), result) in plans.iter().zip(results) {
        let Some((content, filter, params)) = result else {
            continue;
        };
        let Some(Object::Stream(stream)) = doc.objects.get_mut(id) else {
            continue;
        };
        stream.set_content(content);
        stream.dict.set("Filter", filter);
        match params {
            Some(params) => stream.dict.set("DecodeParms", params),
            None => {
                let _ = stream.dict.remove(b"DecodeParms");
            }
        }
        smaller += 1;
    }
    smaller
}

/// Сколько ядер у машины.
fn num_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

/// Что с потоком надо сделать: вид сжатия и параметры нового потока.
enum DeflateKind {
    /// Поток без фильтра: сжать как есть.
    Plain,
    /// `/FlateDecode`: распаковать и сжать заново.
    Flate,
    /// Обёртка над сжатым: ASCII85 или ASCIIHex, а под ней — Flate.
    Wrapped { hex: bool },
    /// Поток сжат чем-то одним: LZW, ASCII85, ASCIIHex, RunLength.
    Single { filter: OneFilter, early_change: bool },
}

/// Фильтр, который надо снять, прежде чем сжать.
#[derive(Clone, Copy)]
enum OneFilter {
    Lzw,
    Ascii85,
    AsciiHex,
    RunLength,
}

impl DeflateKind {
    /// Индекс фильтра, к которому относится `/DecodeParms`.
    ///
    /// `None` — фильтра нет вовсе: параметры к потоку без фильтра не
    /// относятся, и переносить их нельзя, иначе предиктор применился бы к
    /// сжатым байтам.
    fn parms_index(&self) -> Option<usize> {
        match self {
            DeflateKind::Plain => None,
            DeflateKind::Flate | DeflateKind::Single { .. } => Some(0),
            DeflateKind::Wrapped { .. } => Some(1),
        }
    }
}

/// Разбирает поток и решает, как его сжать.
fn deflate_kind(doc: &Document, stream: &Stream) -> Option<DeflateKind> {
    let filters = match stream.dict.get(b"Filter") {
        // Фильтра нет: `lopdf` такой поток уже сжал, а мы пережмём ещё раз.
        Err(_) => return Some(DeflateKind::Plain),
        Ok(_) => match stream.filters() {
            Ok(filters) => filters,
            // Фильтр есть, но он не имя и не список имён: брать нечего.
            Err(_) => return None,
        },
    };
    match filters.as_slice() {
        [] => Some(DeflateKind::Plain),
        [filter] if filter == b"FlateDecode" => Some(DeflateKind::Flate),
        [first, second] if second == b"FlateDecode" => {
            // Обёртка над сжатым: ASCII85 или ASCIIHex. В PDF такие цепочки
            // встречаются у бинарных потоков.
            if first == b"ASCII85Decode" {
                Some(DeflateKind::Wrapped { hex: false })
            } else if first == b"ASCIIHexDecode" {
                Some(DeflateKind::Wrapped { hex: true })
            } else {
                None
            }
        }
        [filter] => {
            // Поток сжат чем-то одним: LZW, ASCII85, ASCIIHex, RunLength.
            // Переводим в Flate — он умеет всё, что умеют они, и жмёт лучше.
            let filter = if *filter == b"LZWDecode" {
                OneFilter::Lzw
            } else if *filter == b"ASCII85Decode" {
                OneFilter::Ascii85
            } else if *filter == b"ASCIIHexDecode" {
                OneFilter::AsciiHex
            } else if *filter == b"RunLengthDecode" {
                OneFilter::RunLength
            } else {
                return None;
            };
            Some(DeflateKind::Single {
                filter,
                early_change: lzw_early_change(doc, stream),
            })
        }
        _ => None,
    }
}

/// Сжимает поток по готовому плану: план смотрит на документ, работа — на
/// байты.
///
/// `None` — поток трогать нельзя: он не наш формат, или новый вариант не
/// меньше прежнего. Предиктор PNG при этом не снимается: он применяется
/// читателем **после** распаковки, поэтому сжатые байты можно пережать как
/// есть, а `/DecodeParms` с `/Predictor` сохранить.
fn deflate_content(
    stream: &Stream,
    kind: &DeflateKind,
    params: Option<Object>,
) -> Option<(Vec<u8>, Object, Option<Object>)> {
    let current = stream.content.len();
    let packed = match kind {
        DeflateKind::Plain => deflate_bytes(&stream.content)?,
        DeflateKind::Flate => deflate_bytes(&inflate_bytes(&stream.content)?)?,
        DeflateKind::Wrapped { hex } => {
            let raw = if *hex {
                decode_ascii_hex(&stream.content)?
            } else {
                decode_ascii85(&stream.content)?
            };
            deflate_bytes(&inflate_bytes(&raw)?)?
        }
        DeflateKind::Single { filter, early_change } => {
            let plain = match filter {
                OneFilter::Lzw => decode_lzw(&stream.content, *early_change)?,
                OneFilter::Ascii85 => decode_ascii85(&stream.content)?,
                OneFilter::AsciiHex => decode_ascii_hex(&stream.content)?,
                OneFilter::RunLength => decode_run_length(&stream.content)?,
            };
            deflate_bytes(&plain)?
        }
    };
    if packed.len() >= current {
        return None;
    }
    Some((packed, Object::Name(b"FlateDecode".to_vec()), params))
}

/// Сжимает один поток через `libdeflater` — план и работа вместе.
#[cfg(test)]
fn deflate_stream(
    doc: &Document,
    stream: &Stream,
) -> Option<(Vec<u8>, Object, Option<Object>)> {
    let kind = deflate_kind(doc, stream)?;
    let params = predictor_params(doc, stream, kind.parms_index());
    deflate_content(stream, &kind, params)
}

/// `/DecodeParms` для нового потока: только то, что относится к предиктору.
///
/// `/Predictor`, `/Colors`, `/BitsPerComponent` и `/Columns` применяются
/// читателем после распаковки — им ничего не мешает. А `/EarlyChange` и
/// прочие ключи прежнего фильтра к Flate отношения не имеют, и в новом
/// потоке их быть не должно.
///
/// **Ссылку надо развернуть.** Сканеры кладут предиктор не прямо в словарь
/// картинки, а отдельным объектом: `/DecodeParms 7 0 R`. Такой словарь без
/// разворота выглядит незнакомым, и предиктор вместе с ключом `/DecodeParms`
/// молча пропадает — а данные остаются предсказанными. Читатель тогда
/// показывает вместо картинки мусор, и это самый неприятный вид поломки:
/// файл открывается, но страницы «в полях».
fn predictor_params(
    doc: &Document,
    stream: &Stream,
    filter_index: Option<usize>,
) -> Option<Object> {
    // Фильтра нет — параметры к потоку не относятся. Переносить их нельзя:
    // предиктор применился бы к сжатым байтам.
    let index = filter_index?;
    let raw = stream.dict.get(b"DecodeParms").ok()?;
    let params = resolve_chain(doc, raw);
    let dictionary = match params {
        Object::Dictionary(dictionary) => dictionary.clone(),
        Object::Array(items) => {
            let item = items.get(index)?;
            match resolve_chain(doc, item) {
                Object::Dictionary(dictionary) => dictionary.clone(),
                _ => return None,
            }
        }
        _ => return None,
    };
    let mut kept = Dictionary::new();
    for key in [
        &b"Predictor"[..],
        &b"Colors"[..],
        &b"BitsPerComponent"[..],
        &b"Columns"[..],
    ] {
        if let Ok(value) = dictionary.get(key) {
            kept.set(key, value.clone());
        }
    }
    if kept.is_empty() {
        return None;
    }
    // Если в словаре не было ничего, кроме ключей предиктора, ссылку можно
    // оставить: так общий словарь на несколько картинок остаётся общим, а
    // лишних объектов в файле не появляется.
    if dictionary.len() == kept.len() {
        return Some(raw.clone());
    }
    Some(Object::Dictionary(kept))
}

/// Разворачивает цепочку ссылок: `/DecodeParms 7 0 R`, а `7 0 R` — тоже
/// ссылка. Одного прохода [`resolve`] тут мало.
fn resolve_chain<'a>(doc: &'a Document, mut object: &'a Object) -> &'a Object {
    for _ in 0..8 {
        match object {
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(next) => object = next,
                Err(_) => return &Object::Null,
            },
            other => return other,
        }
    }
    &Object::Null
}

/// `/EarlyChange` для LZW: в PDF он по умолчанию равен единице.
fn lzw_early_change(doc: &Document, stream: &Stream) -> bool {
    let params = match stream.dict.get(b"DecodeParms").ok() {
        Some(raw) => resolve_chain(doc, raw),
        None => return true,
    };
    let params = match params {
        Object::Dictionary(dictionary) => dictionary,
        _ => return true,
    };
    !matches!(
        params.get(b"EarlyChange").ok().and_then(|v| v.as_i64().ok()),
        Some(0)
    )
}

/// Упаковывает байты `libdeflater` в zlib-формат (его и ждёт `/FlateDecode`).
pub(crate) fn deflate_bytes(data: &[u8]) -> Option<Vec<u8>> {
    let mut compressor = libdeflater::Compressor::new(CompressionLvl::new(12).ok()?);
    let mut packed = vec![0u8; data.len() + data.len() / 100 + 64];
    let written = compressor.zlib_compress(data, &mut packed).ok()?;
    packed.truncate(written);
    Some(packed)
}

/// Распаковывает zlib-поток. Запасной путь — без заголовка zlib.
fn inflate_bytes(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    if flate2::read::ZlibDecoder::new(data).read_to_end(&mut out).is_ok() {
        return Some(out);
    }
    if data.len() > 2 {
        let mut out = Vec::new();
        if flate2::read::DeflateDecoder::new(&data[2..])
            .read_to_end(&mut out)
            .is_ok()
        {
            return Some(out);
        }
    }
    None
}

/// ASCIIHexDecode: шестнадцатеричные цифры до `>`.
fn decode_ascii_hex(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high: Option<u8> = None;
    for byte in data {
        if *byte == b'>' {
            break;
        }
        if byte.is_ascii_whitespace() {
            continue;
        }
        let digit = (*byte as char).to_digit(16)? as u8;
        match high {
            None => high = Some(digit),
            Some(first) => {
                out.push(first * 16 + digit);
                high = None;
            }
        }
    }
    if high.is_some() {
        // Нечётное число цифр: последняя дополняется нулём.
        out.push(high.unwrap() * 16);
    }
    Some(out)
}

/// ASCII85Decode: основание 85, конец — `~>`.
fn decode_ascii85(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 4 / 5);
    let mut group = [0u32; 5];
    let mut count = 0usize;
    for byte in data {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if *byte == b'~' {
            break;
        }
        if *byte == b'z' && count == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if !(b'!'..=b'u').contains(byte) {
            return None;
        }
        group[count] = (*byte - b'!') as u32;
        count += 1;
        if count == 5 {
            let mut value = 0u32;
            for digit in group {
                value = value
                    .checked_mul(85)?
                    .checked_add(digit)?;
            }
            out.extend_from_slice(&value.to_be_bytes());
            count = 0;
        }
    }
    if count > 0 {
        if count == 1 {
            return None;
        }
        let mut padded = group;
        for slot in padded.iter_mut().skip(count) {
            *slot = 84;
        }
        let mut value = 0u32;
        for digit in padded {
            value = value
                .checked_mul(85)?
                .checked_add(digit)?;
        }
        let bytes = value.to_be_bytes();
        out.extend_from_slice(&bytes[..count - 1]);
    }
    Some(out)
}

/// RunLengthDecode: счётчик до 127 — повтор, от 129 — копирование, 128 — конец.
fn decode_run_length(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len() * 2);
    let mut index = 0usize;
    while index < data.len() {
        let counter = data[index];
        index += 1;
        if counter == 128 {
            break;
        }
        if counter < 128 {
            let length = counter as usize + 1;
            let end = index.checked_add(length)?;
            out.extend_from_slice(data.get(index..end)?);
            index = end;
        } else {
            let byte = *data.get(index)?;
            index += 1;
            out.extend(std::iter::repeat_n(byte, 257 - counter as usize));
        }
    }
    Some(out)
}

/// LZWDecode по PDF (32000-1, 7.4.4).
fn decode_lzw(data: &[u8], early_change: bool) -> Option<Vec<u8>> {
    let mut dictionary: Vec<Vec<u8>> = (0..256).map(|value| vec![value as u8]).collect();
    let mut out: Vec<u8> = Vec::with_capacity(data.len() * 2);
    let mut width = 9u32;
    let mut previous: Option<usize> = None;
    let mut bit = 0usize;
    let total = data.len() * 8;
    while bit + width as usize <= total {
        let mut code = 0u32;
        for offset in 0..width as usize {
            let position = bit + offset;
            let value = (data[position / 8] >> (7 - position % 8)) & 1;
            code = (code << 1) | value as u32;
        }
        bit += width as usize;
        match code {
            256 => {
                // Сброс словаря.
                dictionary.truncate(256);
                width = 9;
                previous = None;
                continue;
            }
            257 => break,
            _ => {}
        }
        let index = code as usize;
        let entry: Vec<u8> = if index < dictionary.len() {
            dictionary[index].clone()
        } else {
            let previous = previous?;
            let mut entry = dictionary[previous].clone();
            let first = *dictionary[previous].first()?;
            entry.push(first);
            entry
        };
        out.extend_from_slice(&entry);
        if let Some(previous) = previous {
            let mut next = dictionary[previous].clone();
            next.push(*entry.first()?);
            dictionary.push(next);
            let limit = if early_change {
                (1u32 << width) - 1
            } else {
                1u32 << width
            };
            if dictionary.len() as u32 >= limit && width < 12 {
                width += 1;
            }
        }
        previous = Some(if index < dictionary.len() {
            index
        } else {
            dictionary.len() - 1
        });
    }
    Some(out)
}

/// Перепаковывает JPEG без потерь: коэффициенты DCT переносятся как есть,
/// меняются только таблицы Хаффмана. Это тот же приём, что `jpegtran
/// -optimize`, и он даёт ещё несколько процентов.
///
/// Возвращает `None`, если перепаковка не вышла меньше или пиксели после неё
/// хоть где-нибудь отличаются: картинку с изменёнными пикселями мы не имеем
/// права подменять «без потерь».
fn repack_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    // Кадр, который декодер читает мусором, перепаковывать нельзя: сверка
    // пикселей шла бы по искажённым данным, и «без потерь» перестало бы быть
    // без потерь. Такой остаётся байт в байт — см. `imaging::jpeg_misread_by_zune`.
    if imaging::jpeg_misread_by_zune(bytes) {
        return None;
    }
    let coefficients = oxideav_mjpeg::read_coefficients(bytes).ok()?;
    let mut best: Option<Vec<u8>> = None;
    for process in [JpegProcess::Sequential, JpegProcess::Progressive] {
        let mut options = EncodeOptions::default();
        options.process = process;
        options.tables = HuffmanTables::Optimal;
        let Ok(encoded) = oxideav_mjpeg::encode_coefficients(&coefficients, &options) else {
            continue;
        };
        if best.as_ref().is_none_or(|current| encoded.len() < current.len()) {
            best = Some(encoded);
        }
    }
    let best = best?;
    if best.len() >= bytes.len() {
        return None;
    }
    if !same_pixels(bytes, &best) {
        return None;
    }
    Some(best)
}

/// Декодирует обе картинки и сравнивает их попиксельно.
fn same_pixels(left: &[u8], right: &[u8]) -> bool {
    let (Ok(first), Ok(second)) = (
        imaging::decode_bytes(left),
        imaging::decode_bytes(right),
    ) else {
        return false;
    };
    first.to_rgb8().into_raw() == second.to_rgb8().into_raw()
}

/// Перепаковывает JPEG-картинки документа без потерь.
///
/// `skip` — те, что мы сами пережали: они уже собраны с оптимальными
/// таблицами, второй раз трогать их незачем.
///
/// Перепаковка идёт по потокам: JPEG читается до коэффициентов и собирается
/// заново, а картинки друг от друга не зависят.
fn repack_jpegs(doc: &mut Document, skip: &HashSet<ObjectId>) -> usize {
    let ids: Vec<ObjectId> = doc
        .objects
        .keys()
        .copied()
        .filter(|id| !skip.contains(id))
        .collect();
    if ids.is_empty() {
        return 0;
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads((num_cpus().saturating_sub(1)).max(1))
        .build();
    let results: Vec<Option<(ObjectId, Vec<u8>)>> = match pool {
        Ok(pool) => pool.install(|| {
            ids.par_iter()
                .map(|id| {
                    let Some(Object::Stream(stream)) = doc.objects.get(id) else {
                        return None;
                    };
                    if !is_jpeg_stream(stream) {
                        return None;
                    }
                    let packed = repack_jpeg(&stream.content)?;
                    Some((*id, packed))
                })
                .collect()
        }),
        // Пул не собрался — перепаковываем по одному, лишь бы не отказывать.
        Err(_) => ids
            .iter()
            .map(|id| {
                let Some(Object::Stream(stream)) = doc.objects.get(id) else {
                    return None;
                };
                if !is_jpeg_stream(stream) {
                    return None;
                }
                let packed = repack_jpeg(&stream.content)?;
                Some((*id, packed))
            })
            .collect(),
    };
    let mut repacked = 0;
    for entry in results {
        let Some((id, packed)) = entry else {
            continue;
        };
        let Some(Object::Stream(stream)) = doc.objects.get_mut(&id) else {
            continue;
        };
        stream.set_content(packed);
        repacked += 1;
    }
    repacked
}

/// Поток с картинкой в JPEG (`/Filter /DCTDecode`).
pub(crate) fn is_jpeg_stream(stream: &Stream) -> bool {
    let Ok(filters) = stream.filters() else {
        return false;
    };
    filters.len() == 1 && filters[0] == b"DCTDecode"
}

/// JPEG из растра: серый — одним каналом, прочий — тремя.
///
/// Кодировщик — `mozjpeg-rs`: чистый Rust, треллис-квантование и оптимальные
/// таблицы Хаффмана. Прежний `zune-jpeg` шёл со стандартными таблицами и без
/// треллиса, и на странице-скане давал на треть больше байт при том же
/// качестве.
///
/// `progressive` — прогрессивная развёртка. Она ещё на 5–6 % компактнее, но
/// в PDF смотреть тяжелее: изображение собирается по полосам, и декодер
/// отдаёт его не сразу. Поэтому для PDF/A и строгого вывода — `baseline`.
fn encode_jpeg(pixels: &DynamicImage, quality: u8, progressive: bool) -> AppResult<Vec<u8>> {
    let preset = if progressive {
        MozJpegPreset::ProgressiveBalanced
    } else {
        MozJpegPreset::BaselineBalanced
    };
    let encoder = MozJpegEncoder::new(preset).quality(quality.clamp(1, 100));
    let encoded = match pixels {
        DynamicImage::ImageLuma8(gray) => {
            encoder.encode_gray(gray.as_raw(), gray.width(), gray.height())
        }
        other => {
            let rgb = other.to_rgb8();
            encoder.encode_rgb(rgb.as_raw(), rgb.width(), rgb.height())
        }
    };
    encoded.map_err(|error| AppError::msg(format!("Не удалось закодировать JPEG: {error}")))
}

/// Что сделано с картинкой.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shrunk {
    /// Пережали в JPEG.
    Jpeg,
    /// Упаковали в JBIG2, один бит на пиксель.
    Jbig2,
}

/// Готовая пережатая картинка: что записать в документ.
pub(crate) struct Prepared {
    /// Заменили картинку на JPEG или на JBIG2.
    kind: Shrunk,
    /// Байты новой картинки.
    content: Vec<u8>,
    /// Размер новой картинки.
    width: u32,
    height: u32,
    /// Пространство отсчётов: серое или прежнее.
    space: Object,
    /// Маска прозрачности, если она была.
    smask: Option<ObjectId>,
    /// Маска пустая: её вырезают, а не масштабируют.
    mask_dropped: bool,
    /// Бумагу выровняли к белому.
    normalized: bool,
    /// Перекос выправили.
    deskewed: bool,
}

/// Что вышло из подготовки картинки.
pub(crate) enum Outcome {
    /// Картинку надо пережать.
    Ready(Prepared),
    /// Картинку не трогаем: пережатие не дало выигрыша либо картинку не
    /// удаётся разобрать.
    Untouched,
    /// Картинка уже сжата не хуже, чем просит режим. Повторное сжатие её
    /// только испортит, поэтому она уходит в lossless-перепаковку: там
    /// меняются лишь таблицы Хаффмана, а пиксели остаются те же.
    AlreadyCompressed,
}

/// Готовит пережим картинки: читает её, считает новый размер и кодирует.
///
/// Документ здесь только **читается** — весь тяжёлый труд (разбор растра,
/// масштабирование, кодирование JPEG и JBIG2) приходится на эту фазу, и она
/// идёт по потокам: картинки друг от друга не зависят, а кодирование — это
/// половина времени всей операции.
fn shrink_prepare(
    doc: &Document,
    id: ObjectId,
    size: DrawnSize,
    is_scan: bool,
    can_deskew: bool,
    settings: ShrinkSettings,
) -> AppResult<Outcome> {
    let Ok(stream) = doc.get_object(id).and_then(|object| object.as_stream()) else {
        return Ok(Outcome::Untouched);
    };
    // Защита от двойного сжатия — до разбора растра: разбирать картинку,
    // которую пережимать не придётся, незачем.
    //
    // Но если человек просил выправить скан, защита молчит: картинка всё
    // равно изменится, и пережать её придётся. Отказ был бы молчаливым
    // игнорированием просьбы.
    let fix_requested = is_scan
        && (settings.normalize_background || (settings.deskew && can_deskew));
    if !fix_requested {
        if let Some(outcome) = skip_double_compression(stream, size, settings) {
            return Ok(outcome);
        }
    }
    let original_len = stream.content.len();
    let Some(decoded) = decode_image(doc, &stream) else {
        return Ok(Outcome::Untouched);
    };

    // Бумага и перекос — только у сканов. Бумагу можно выправить и поверх
    // текстового слоя: она никуда не двигается. А поворот сдвинул бы картинку,
    // а буквы оставил на месте — такое не делают.
    let mut pixels = decoded.pixels;
    let mut normalized = false;
    let mut deskewed = false;
    if is_scan {
        if settings.normalize_background {
            if let Some(fixed) = crate::ops::scanfix::normalize_background(&pixels) {
                pixels = fixed;
                normalized = true;
            }
        }
        if settings.deskew && can_deskew {
            let (fixed, angle) = crate::ops::scanfix::deskew(&pixels);
            if angle != 0.0 {
                pixels = fixed;
                deskewed = true;
            }
        }
    }

    let (px_w, px_h) = (pixels.width(), pixels.height());
    // Мельче десятой дюйма размер ненадёжен — вырожденная матрица, скрытая
    // отрисовка. Берём десятую, чтобы не свести картинку к точке.
    let drawn_width_in = (size.width_pt / 72.0).max(0.1);
    let current_dpi = px_w as f32 / drawn_width_in;

    let scale = if current_dpi > settings.target_dpi as f32 {
        settings.target_dpi as f32 / current_dpi
    } else {
        1.0
    };

    let new_w = ((px_w as f32 * scale).round() as u32).max(1);
    let new_h = ((px_h as f32 * scale).round() as u32).max(1);

    // Годится ли страница под один бит — решаем по исходной картинке: там
    // виден и цвет, и структура. Дальше растр уходит в `working`, и там
    // половина сведений уже не видна.
    let gray = pixels.to_luma8();
    let tones = bilevel_tones(&gray);
    let one_bit = settings.jbig2
        && tones
            .as_ref()
            .is_some_and(|tones| fits_one_bit(&pixels, &gray, tones));

    // Маска прозрачности. Пустая — то есть такая, где альфа всюду 254–255, —
    // ничего не скрывает: её вырезают, а не масштабируют и тащат дальше.
    // Настоящую маску (с прозрачными местами) масштабируем вместе с картинкой.
    let smask = stream.dict.get(b"SMask").ok().and_then(|o| o.as_reference().ok());
    let mask_dropped = smask
        .map(|mask| mask_is_opaque(doc, mask))
        .unwrap_or(false);

    let mut working = if new_w < px_w || new_h < px_h {
        // Lanczos3 — лучший компромисс качества при уменьшении: без муара,
        // который даёт ближайший сосед, и без мыла билинейной фильтрации.
        pixels.resize_exact(new_w, new_h, image::imageops::FilterType::Lanczos3)
    } else {
        pixels
    };
    // Исходное пространство остаётся, пока отсчёты в нём: серое — серым,
    // `ICCBased` — с тем же профилем. Перевод в серое отсчёты меняет.
    let mut space = decoded.space;
    if settings.grayscale && !matches!(working, DynamicImage::ImageLuma8(_)) {
        working = DynamicImage::ImageLuma8(working.to_luma8());
        space = Some(Object::Name(b"DeviceGray".to_vec()));
    }
    let space = space.unwrap_or_else(|| Object::Name(b"DeviceRGB".to_vec()));

    // Кодируем в JPEG. Прозрачность в JPEG не влезает, поэтому картинки с
    // собственной маской пережимаем, но саму маску масштабируем отдельно.
    let buffer = encode_jpeg(&working, settings.quality, settings.progressive)?;

    // Монохромная страница — в JBIG2, один бит на пиксель. Кодируем оба
    // варианта и берём тот, что меньше: у снимка JBIG2 проиграет JPEG, и
    // страница иначе вышла бы нечитаемым шумом из чёрного и белого.
    let bilevel = if settings.jbig2 {
        tones
            .as_ref()
            .filter(|_| one_bit)
            .and_then(|tones| encode_jbig2_bilevel(&working, tones, new_w, new_h))
            .filter(|encoded| encoded.len() < buffer.len())
    } else {
        None
    };

    if bilevel.is_none() && buffer.len() >= original_len && new_w == px_w && new_h == px_h {
        // Пережатие не дало выигрыша — оставляем оригинал нетронутым.
        return Ok(Outcome::Untouched);
    }

    let (kind, content) = match bilevel {
        Some(encoded) => (Shrunk::Jbig2, encoded),
        None => (Shrunk::Jpeg, buffer),
    };
    Ok(Outcome::Ready(Prepared {
        kind,
        content,
        width: working.width(),
        height: working.height(),
        space,
        smask,
        mask_dropped,
        normalized,
        deskewed,
    }))
}

/// Защита от двойного сжатия.
///
/// Картинка, уже сжатая JPEG-ом с качеством 65, от повторного перекодирования
/// с качеством 82 лучше не станет — хуже. Поэтому, если исходное сжатие не
/// хуже просимого, картинку не пережимают вовсе: она уходит в
/// lossless-перепаковку, где меняются только таблицы Хаффмана.
///
/// Условия все нужны сразу:
/// * картинка — JPEG (иначе оценивать нечего);
/// * масштаб равен единице, то есть уменьшать нечего: уменьшенная картинка
///   и так потеряла часть деталей, и пережатие её осмысленно;
/// * режим не просит ни серого, ни JBIG2 — иначе человек просит изменить
///   картинку, и отказывать ему нельзя;
/// * оценка качества удалась: чужая таблица квантования означает, что
///   кодировщик был не наш, и гадать по ней нельзя.
pub(crate) fn skip_double_compression(
    stream: &Stream,
    size: DrawnSize,
    settings: ShrinkSettings,
) -> Option<Outcome> {
    if settings.grayscale || settings.jbig2 {
        return None;
    }
    if !is_jpeg_stream(stream) {
        return None;
    }
    // Ширина в пикселях — из словаря: разбирать растр ради этой проверки
    // незачем.
    let width = stream.dict.get(b"Width").ok()?.as_i64().ok()? as f32;
    if width <= 0.0 {
        return None;
    }
    let drawn_width_in = (size.width_pt / 72.0).max(0.1);
    let current_dpi = width / drawn_width_in;
    if current_dpi > settings.target_dpi as f32 {
        // Картинку уменьшают — пережатие тут нужно.
        return None;
    }
    let quality = jpegsource::estimate_quality(&stream.content)?;
    if quality > settings.quality {
        // Исходник лучше просимого: пережатие может улучшить.
        return None;
    }
    Some(Outcome::AlreadyCompressed)
}

/// Записывает готовую картинку в документ.
fn shrink_apply(
    doc: &mut Document,
    id: ObjectId,
    prepared: Prepared,
    unmeasured: &HashSet<ObjectId>,
) -> AppResult<()> {
    // Маска прозрачности должна получить те же пропорции. Маску, у которой
    // есть и неизмеренная отрисовка, не трогаем: размеры маски и картинки
    // совпадать не обязаны (32000-1, 11.6.5.3).
    if !prepared.mask_dropped {
        if let Some(mask_id) = prepared.smask.filter(|mask| !unmeasured.contains(mask)) {
            resize_mask(doc, mask_id, prepared.width, prepared.height)?;
        }
    }

    let is_jbig2 = prepared.kind == Shrunk::Jbig2;
    let target = doc.get_object_mut(id)?.as_stream_mut()?;
    target
        .dict
        .set("Width", Object::Integer(prepared.width as i64));
    target
        .dict
        .set("Height", Object::Integer(prepared.height as i64));
    if is_jbig2 {
        target
            .dict
            .set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
        target.dict.set("BitsPerComponent", Object::Integer(1));
        target.dict.set("Filter", Object::Name(b"JBIG2Decode".to_vec()));
        target.set_content(prepared.content);
    } else {
        target.dict.set("ColorSpace", prepared.space);
        target.dict.set("BitsPerComponent", Object::Integer(8));
        target.dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
        target.set_content(prepared.content);
    }
    target.dict.remove(b"DecodeParms");
    // `/Decode` уже применён к отсчётам.
    target.dict.remove(b"Decode");
    if prepared.mask_dropped {
        // Пустая маска: вырезаем её из картинки, объект осиротеет и уйдёт
        // при чистке недостижимого.
        target.dict.remove(b"SMask");
    }
    Ok(())
}

/// Монохромная страница в JBIG2: один бит на пиксель, generic region.
///
/// Кодируем только generic region, без словаря символов. Словарь в JBIG2
/// подменяет похожие начертания вместо отличающихся, и в медицинском
/// тексте «6» превращается в «8», а дозировка — в другую дозировку.
/// Generic region такого не умеет: он кодирует пиксели как есть, теряя
/// только полутона, которых на скане и так нет.
///
/// `working` — картинка нужного размера, из неё кодируем; `tones` — уровни
/// исходной страницы: порог между бумагой и чернилами оттуда, ведь по
/// уменьшенной картинке гистограмма другая.
///
/// `None` — кодирование не удалось.
fn encode_jbig2_bilevel(
    working: &DynamicImage,
    tones: &Tones,
    width: u32,
    height: u32,
) -> Option<Vec<u8>> {
    let gray = working.to_luma8();
    if gray.width() != width || gray.height() != height {
        return None;
    }
    let rows = bilevel_rows(&gray, tones.threshold);
    // Тёмного слишком много — это снимок, а не документ: битовая картинка
    // вышла бы нечитаемой, и сравнение с JPEG её бы не спасло.
    let dark: u64 = rows.iter().map(|byte| byte.count_ones() as u64).sum();
    let total = width as u64 * height as u64;
    if total > 0 && dark * 100 / total > DARK_LIMIT {
        return None;
    }
    let bitmap = jbig2_codec::Bilevel {
        width,
        height,
        rows: &rows,
    };
    jbig2_codec::encode_pdf_generic_verified(bitmap).ok()
}

/// Годится ли страница под один бит.
///
/// Текстовая страница — это бумага и чернила. Полутонов между ними почти
/// нет: фотография или мягкая заливка в один бит превратилась бы в кашу.
/// И содержательного цвета нет.
///
/// Светлый цвет выцветает: сплошная заливка становится белой, а буквы
/// заголовка — контуром. Поэтому он и отсекает страницу. Тёмный цвет просто
/// чернеет: структура цела, теряется только оттенок, и его допускаем.
///
/// Тень от чёрных чернил цветом не считается — она тёмная, глазом её не видно,
/// и в один бит ничего не меняет. Такой оттенок даёт любой цветной скан, и
/// из-за него текстовую страницу отбрасывать нельзя.
///
/// `gray` — яркость исходной картинки: по ней и меряется структура страницы.
fn fits_one_bit(pixels: &DynamicImage, gray: &image::GrayImage, tones: &Tones) -> bool {
    let total = gray.width() as u64 * gray.height() as u64;
    if total == 0 {
        return false;
    }
    // Полутонов — пикселей между чернилами и бумагой.
    let low = tones.ink as i32 + 32;
    let high = tones.paper as i32 - 32;
    let midtones = gray
        .iter()
        .filter(|value| {
            let value = **value as i32;
            value > low && value < high
        })
        .count() as u64;
    if midtones * 100 / total > MIDTONE_LIMIT {
        return false;
    }
    // Цвет: светлый выцветает и выдалбливается, тёмный просто чернеет.
    let rgb = pixels.to_rgb8();
    let luma = gray.as_raw();
    let mut light = 0u64;
    let mut dark = 0u64;
    for (index, pixel) in rgb.pixels().enumerate() {
        let spread = (pixel[0] as i32 - pixel[1] as i32)
            .abs()
            .max((pixel[0] as i32 - pixel[2] as i32).abs())
            .max((pixel[1] as i32 - pixel[2] as i32).abs());
        if spread <= COLOUR_SPREAD {
            continue;
        }
        if luma[index] > tones.threshold {
            light += 1;
        } else {
            dark += 1;
        }
    }
    light * 1000 / total <= LIGHT_COLOUR_LIMIT && dark * 1000 / total <= DARK_COLOUR_LIMIT
}

/// Уровни страницы: бумага, чернила и порог между ними.
///
/// Уровень чернил берём низким процентилем, а бумаги — высоким, и порог
/// ставим посередине: у скана с серой подложкой он сядет ниже, чем
/// фиксированные 128, а у блёклого — выше. Обе границы зажаты: слишком
/// низкий порог съел бы текст, слишком высокий — превратил бы его в заливку.
///
/// Контраста нет — страница не текстовая: в один бит её не пускаем.
fn bilevel_tones(gray: &image::GrayImage) -> Option<Tones> {
    let mut histogram = [0u32; 256];
    for value in gray.iter() {
        histogram[*value as usize] += 1;
    }
    let total = gray.width() as u64 * gray.height() as u64;
    if total == 0 {
        return None;
    }
    let percentile = |wanted: f64| -> u8 {
        let limit = (total as f64 * wanted) as u64;
        let mut seen = 0u64;
        for (value, count) in histogram.iter().enumerate() {
            seen += *count as u64;
            if seen >= limit {
                return value as u8;
            }
        }
        255
    };
    // Полпроцента снизу — самые тёмные крупинки чернил; иначе на странице,
    // где текста меньше процента, чернил не нашлось бы вовсе.
    let ink = percentile(0.005);
    let paper = percentile(0.95);
    if paper.saturating_sub(ink) < 32 {
        return None;
    }
    Some(Tones {
        ink,
        paper,
        threshold: ((ink as u16 + paper as u16) / 2).clamp(64, 200) as u8,
    })
}

/// Строки битовой картинки: 1 — чёрный, MSB-first, хвост строки нулями.
///
/// Единица — чёрный: так кодирует JBIG2, а фильтр `/JBIG2Decode` в PDF
/// инвертирует полярность сам.
fn bilevel_rows(gray: &image::GrayImage, threshold: u8) -> Vec<u8> {
    let width = gray.width() as usize;
    let stride = (width + 7) / 8;
    let mut rows = vec![0u8; stride * gray.height() as usize];
    let raw = gray.as_raw();
    for y in 0..gray.height() as usize {
        let base = y * stride;
        let line = &raw[y * width..(y + 1) * width];
        for (x, value) in line.iter().enumerate() {
            if *value < threshold {
                rows[base + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    rows
}

/// Маска прозрачности, которая нигде не прозрачна, — просто ballast.
///
/// Значение 254 — это 99,6 % непрозрачности; разница с белым не видна, а
/// поток в файле весит десятки килобайт на страницу.
fn mask_is_opaque(doc: &Document, mask_id: ObjectId) -> bool {
    let Ok(stream) = doc.get_object(mask_id).and_then(|object| object.as_stream()) else {
        return false;
    };
    let Some(decoded) = decode_image(doc, stream) else {
        return false;
    };
    match decoded.pixels {
        DynamicImage::ImageLuma8(gray) => gray.iter().all(|value| *value >= 254),
        _ => false,
    }
}

fn resize_mask(doc: &mut Document, mask_id: ObjectId, width: u32, height: u32) -> AppResult<()> {
    let stream = match doc.get_object(mask_id).and_then(|o| o.as_stream()) {
        Ok(s) => s.clone(),
        Err(_) => return Ok(()),
    };
    let Some(decoded) = decode_image(doc, &stream) else {
        return Ok(());
    };
    let resized = decoded
        .pixels
        .resize_exact(width, height, image::imageops::FilterType::Lanczos3)
        .to_luma8();

    let target = doc.get_object_mut(mask_id)?.as_stream_mut()?;
    target.dict.set("Width", Object::Integer(width as i64));
    target.dict.set("Height", Object::Integer(height as i64));
    target.dict.set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
    target.dict.set("BitsPerComponent", Object::Integer(8));
    target.dict.remove(b"Filter");
    target.dict.remove(b"DecodeParms");
    // `/Decode` уже применён к отсчётам.
    target.dict.remove(b"Decode");
    target.set_plain_content(resized.into_raw());
    let _ = target.compress();
    Ok(())
}

// ---------------------------------------------------------------------------
// Чистка без потери качества
// ---------------------------------------------------------------------------

/// Что и сколько убрала чистка.
#[derive(Debug, Clone, Default)]
pub struct CleanupReport {
    /// Убрано встроенных миниатюр страниц.
    pub thumbnails: u32,
    /// Убрано блоков `/PieceInfo`.
    pub piece_info: u32,
    /// Потоков перепаковано в Flate.
    pub repacked: u32,
    /// Сколько байт освободилось перепаковкой.
    pub saved_bytes: u64,
}

/// Чистит документ, не трогая содержимое страниц.
///
/// Три прохода, и все три — без потери качества:
///
/// 1. **Встроенные миниатюры** (`/Thumb`) — заранее отрисованные картинки
///    страниц. Ни один современный просмотрщик их не рисует, а весят они
///    иногда десятки килобайт на лист.
/// 2. **`/PieceInfo`** — внутренние структуры Word, Illustrator и других
///    программ. Для показа документа бесполезны, а иногда в них лежат
///    сведения об авторе.
/// 3. **Перепаковка потоков**: LZW, ASCII85, ASCIIHex и RunLength заменяются
///    на Flate. Содержимое при этом не меняется ни на байт — меняется только
///    упаковка, и распакованные данные остаются теми же.
///
/// `strip_private` отвечает за миниатюры и `/PieceInfo`: галочка «удалить
/// метаданные и миниатюры страниц» обещает именно это, и снятая галочка
/// обязана оставить миниатюры на месте. Перепаковка делается всегда: она
/// ничего не удаляет, а только меняет упаковку.
///
/// Потоки, которые не удалось распаковать или у которых есть предсказатель
/// (`/Predictor`), не трогаются: там перепаковка исказила бы содержимое.
pub fn cleanup(doc: &mut Document, strip_private: bool) -> CleanupReport {
    let mut report = CleanupReport::default();

    if strip_private {
        for page_id in pdfdoc::page_ids(doc) {
            if let Ok(dict) = doc.get_dictionary_mut(page_id) {
                if dict.remove(b"Thumb").is_some() {
                    report.thumbnails += 1;
                }
            }
        }

        // `/PieceInfo` встречается в каталоге, на страницах, в примечаниях и
        // в словарях ресурсов — снимаем отовсюду.
        let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
        for id in ids {
            let removed = match doc.get_object_mut(id) {
                Ok(Object::Dictionary(dict)) => dict.remove(b"PieceInfo").is_some(),
                Ok(Object::Stream(stream)) => stream.dict.remove(b"PieceInfo").is_some(),
                _ => false,
            };
            if removed {
                report.piece_info += 1;
            }
        }
    }

    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Ok(Object::Stream(stream)) = doc.get_object_mut(id) else {
            continue;
        };
        let saved = repack_stream(stream);
        if saved > 0 {
            report.repacked += 1;
            report.saved_bytes += saved;
        }
    }

    report
}

/// Перепаковывает поток в Flate, если это возможно и выгодно.
///
/// Возвращает, сколько байт освободилось; ноль — поток не тронут.
fn repack_stream(stream: &mut Stream) -> u64 {
    let Some(chain) = filter_chain(stream) else {
        return 0;
    };
    if chain.is_empty() {
        return 0;
    }
    // Предсказатель меняет смысл распакованных данных: после распаковки его
    // применяет сам lopdf. Трогать такие потоки нельзя.
    if has_predictor(stream) {
        return 0;
    }
    // Сжатые картинки (DCTDecode), факсы (CCITTFaxDecode) и JPEG-2000
    // распаковывать нечем: их и трогать нельзя.
    let known = chain.iter().all(|name| {
        matches!(
            name.as_slice(),
            b"FlateDecode"
                | b"LZWDecode"
                | b"ASCII85Decode"
                | b"ASCIIHexDecode"
                | b"RunLengthDecode"
        )
    });
    if !known {
        return 0;
    }

    let Some(decoded) = decode_chain(stream, &chain) else {
        return 0;
    };
    let Some(compressed) = deflate(&decoded) else {
        return 0;
    };
    // Если выигрыша нет — поток оставляем как есть: перепаковка не должна
    // увеличивать файл.
    if compressed.len() >= stream.content.len() {
        return 0;
    }

    let saved = (stream.content.len() - compressed.len()) as u64;
    stream.set_content(compressed);
    stream.dict.set("Filter", Object::Name(b"FlateDecode".to_vec()));
    stream.dict.remove(b"DecodeParms");
    saved
}

/// Цепочка фильтров потока: `/Filter` именем или списком.
fn filter_chain(stream: &Stream) -> Option<Vec<Vec<u8>>> {
    let filter = stream.dict.get(b"Filter").ok()?;
    match filter {
        Object::Name(name) => Some(vec![name.clone()]),
        Object::Array(items) => {
            let mut chain = Vec::with_capacity(items.len());
            for item in items {
                chain.push(item.as_name().ok()?.to_vec());
            }
            Some(chain)
        }
        _ => None,
    }
}

/// Есть ли в параметрах декодирования предсказатель.
///
/// Предсказатель меняет сами распакованные данные, поэтому потоки с ним
/// перепаковывать нельзя: после распаковки lopdf применяет предсказатель
/// сам, а мы тогда потеряли бы его параметры.
fn has_predictor(stream: &Stream) -> bool {
    let Ok(parms) = stream.dict.get(b"DecodeParms") else {
        return false;
    };
    let uses = |dict: &Dictionary| {
        dict.get(b"Predictor")
            .ok()
            .and_then(|value| value.as_i64().ok())
            .map(|predictor| predictor >= 10)
            .unwrap_or(false)
    };
    match parms {
        Object::Dictionary(dict) => uses(dict),
        Object::Array(items) => items
            .iter()
            .any(|item| matches!(item, Object::Dictionary(dict) if uses(dict))),
        _ => false,
    }
}

/// Распаковывает поток цепочкой фильтров.
fn decode_chain(stream: &Stream, chain: &[Vec<u8>]) -> Option<Vec<u8>> {
    // Цепочка целиком из фильтров, которые lopdf умеет, — доверяем ему.
    let lopdf_knows = chain.iter().all(|name| {
        matches!(
            name.as_slice(),
            b"FlateDecode" | b"LZWDecode" | b"ASCII85Decode"
        )
    });
    if lopdf_knows {
        return stream.decompressed_content().ok();
    }

    // Остальное разбираем сами: ASCIIHex и RunLength lopdf не знает, а LZW
    // доступен только внутри него.
    let mut data = stream.content.clone();
    for name in chain {
        data = match name.as_slice() {
            b"FlateDecode" => inflate(&data)?,
            b"LZWDecode" => return None,
            b"ASCII85Decode" => decode_ascii85(&data)?,
            b"ASCIIHexDecode" => decode_ascii_hex(&data)?,
            b"RunLengthDecode" => decode_run_length(&data)?,
            _ => return None,
        };
    }
    Some(data)
}
/// Сжимает данные zlib на максимуме.
fn deflate(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(data).ok()?;
    encoder.finish().ok()
}
// ---------------------------------------------------------------------------
// Восстановление
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepairReport {
    pub outcome: OpOutcome,
    /// Каким способом удалось спасти файл.
    pub strategy: String,
    pub recovered_pages: u32,
}

/// Пытается открыть и переписать повреждённый документ.
///
/// Порядок попыток — от самого бережного к самому агрессивному:
///
/// 1. **Снисходительный разбор lopdf.** Штатный режим уже прощает битую
///    таблицу ссылок и восстанавливает её сканированием объектов. Файл
///    переписывается целиком, поэтому «хвосты» инкрементальных правок и
///    рассогласованные смещения исчезают сами.
/// 2. **PDFium.** Движок Chrome умеет вытягивать документы, где сломан не
///    только xref, но и структура дерева страниц. Пересобираем через него.
///
/// Если не сработало ни то, ни другое — файл повреждён за пределами
/// восстановимого, и честнее сказать об этом, чем выдать пустышку.
pub fn repair(source: &SourceRef, output: &Path) -> AppResult<RepairReport> {
    let timer = Timer::start();
    let input = source.as_path();

    if let Ok(mut doc) = pdfdoc::load(&input, source.password()) {
        let pages = pdfdoc::page_count(&doc);
        if pages > 0 {
            pdfdoc::delete_empty_streams(&mut doc);
            doc.adjust_zero_pages();
            pdfdoc::save(&mut doc, output)?;
            return Ok(RepairReport {
                outcome: OpOutcome::single(output, pages, timer.ms()),
                strategy: "Пересборка структуры (lopdf)".into(),
                recovered_pages: pages,
            });
        }
    }

    // Запасной путь через PDFium.
    let doc = crate::pdfium_engine::open(&input, source.password())?;
    let pages = doc.pages().len() as u32;
    if pages == 0 {
        return Err(AppError::msg(
            "Не удалось восстановить: в файле не найдено ни одной страницы",
        ));
    }
    let protected_by_engine = crate::ops::save_pdfium(&doc, output)?;

    let mut outcome = OpOutcome::single(output, pages, timer.ms());
    if protected_by_engine {
        outcome = outcome.note(crate::ops::NOTE_PROTECTION_BY_ENGINE);
    }

    Ok(RepairReport {
        outcome,
        strategy: "Пересборка движком PDFium".into(),
        recovered_pages: pages,
    })
}

// ---------------------------------------------------------------------------
// Тесты
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    /// Картинка, у которой `/DecodeParms` — ссылка, а данные предсказаны.
    ///
    /// Так пишут многие сканеры: lopdf прямой словарь читает, ссылку
    /// пропускает, и без разворота предиктора на месте картинки оказывается
    /// мусор — а сжатие либо молча её пропускает, либо пишет шум.
    #[test]
    fn decodes_image_with_indirect_predictor() {
        let (width, height) = (64u32, 64u32);
        let mut pixels: Vec<u8> = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let value = ((x * 3 + y * 5) % 256) as u8;
                pixels.extend_from_slice(&[value, value, value]);
            }
        }
        // PNG-предсказание: в начале каждой строки байт фильтра, здесь — «как есть».
        let mut predicted: Vec<u8> = Vec::with_capacity(pixels.len() + height as usize);
        for y in 0..height {
            predicted.push(0u8);
            let from = (y * width * 3) as usize;
            let to = ((y + 1) * width * 3) as usize;
            predicted.extend_from_slice(&pixels[from..to]);
        }

        let mut doc = Document::with_version("1.6");
        let params_id = doc.add_object(dictionary! {
            "Predictor" => 15i64,
            "Columns" => width as i64,
            "Colors" => 3i64,
            "BitsPerComponent" => 8i64,
        });
        // `/Filter` ставит сам `compress`: со словарём он сжимать не станет.
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
                "DecodeParms" => params_id,
            },
            predicted,
        );
        stream.compress().expect("сжать поток");
        let stream_id = doc.add_object(stream);

        let object = doc.get_object(stream_id).expect("объект картинки");
        let source = object.as_stream().expect("поток картинки");
        let decoded = decode_image(&doc, source).expect("картинка декодировалась");

        let DynamicImage::ImageRgb8(rgb) = decoded.pixels else {
            panic!("ожидалась цветная картинка");
        };
        assert_eq!(rgb.width(), width);
        assert_eq!(rgb.height(), height);
        let raw = rgb.as_raw();
        assert_eq!(raw.len(), pixels.len(), "размер распакованных данных");
        for (index, (got, want)) in raw.iter().zip(pixels.iter()).enumerate() {
            assert_eq!(got, want, "пиксель {index} разошёлся");
        }
    }

    /// Картинка без `/DecodeParms` читается как есть.
    ///
    /// `/DecodeParms` есть не у всякой картинки: у многих его нет вовсе, и
    /// разворачивать там нечего. Раньше на этом месте возвращался отказ, и
    /// сжатие молча пропускало такую картинку.
    #[test]
    fn decodes_image_without_predictor_params() {
        let (width, height) = (32u32, 32u32);
        let pixels: Vec<u8> = (0..width * height * 3)
            .map(|index| (index % 251) as u8)
            .collect();

        let mut doc = Document::with_version("1.6");
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
            },
            pixels.clone(),
        );
        stream.compress().expect("сжать поток");
        let stream_id = doc.add_object(stream);

        let object = doc.get_object(stream_id).expect("объект картинки");
        let source = object.as_stream().expect("поток картинки");
        let decoded = decode_image(&doc, source).expect("картинка декодировалась");
        let DynamicImage::ImageRgb8(rgb) = decoded.pixels else {
            panic!("ожидалась цветная картинка");
        };
        assert_eq!(rgb.as_raw(), &pixels, "пиксели должны совпасть");
    }

    /// Кодирует картинку предиктором PNG — все пять фильтров по очереди.
    ///
    /// Фильтры идут строка за строкой: так страница делится на полосы, и
    /// ошибка в одном фильтре портит именно их.
    fn encode_png_predictor(pixels: &[u8], width: usize, height: usize, bpp: usize) -> Vec<u8> {
        let stride = width * bpp;
        let mut out = Vec::with_capacity((stride + 1) * height);
        for y in 0..height {
            let row = &pixels[y * stride..(y + 1) * stride];
            let previous: &[u8] = if y == 0 {
                &[]
            } else {
                &pixels[(y - 1) * stride..y * stride]
            };
            let filter = (y % 5) as u8;
            out.push(filter);
            for i in 0..stride {
                let left = if i >= bpp { row[i - bpp] } else { 0 };
                let above = previous.get(i).copied().unwrap_or(0);
                let upperleft = if i >= bpp {
                    previous.get(i - bpp).copied().unwrap_or(0)
                } else {
                    0
                };
                let prediction = match filter {
                    0 => 0,
                    1 => left,
                    2 => above,
                    3 => ((left as u16 + above as u16) / 2) as u8,
                    _ => paeth_predict(left, above, upperleft),
                };
                out.push(row[i].wrapping_sub(prediction));
            }
        }
        out
    }

    /// Предиктор PNG разворачивается верно — все пять фильтров.
    ///
    /// Фильтр Average коварнее прочих: lopdf считает его как `left + above/2`
    /// вместо `(left + above)/2`, и ошибка копится вдоль строки. Цветные
    /// плашки страницы после такого разбора превращаются в мусор, а в
    /// просмотрщике страница выглядит целой.
    #[test]
    fn decodes_image_with_every_png_filter() {
        let (width, height) = (17u32, 11u32);
        let pixels: Vec<u8> = (0..width * height * 3)
            .map(|index| ((index * 37) % 256) as u8)
            .collect();
        let predicted = encode_png_predictor(&pixels, width as usize, height as usize, 3);

        let mut doc = Document::with_version("1.6");
        let params_id = doc.add_object(dictionary! {
            "Predictor" => 15i64,
            "Columns" => width as i64,
            "Colors" => 3i64,
            "BitsPerComponent" => 8i64,
        });
        let mut stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
                "DecodeParms" => params_id,
            },
            predicted,
        );
        stream.compress().expect("сжать поток");
        let stream_id = doc.add_object(stream);

        let object = doc.get_object(stream_id).expect("объект картинки");
        let source = object.as_stream().expect("поток картинки");
        let decoded = decode_image(&doc, source).expect("картинка декодировалась");
        let DynamicImage::ImageRgb8(rgb) = decoded.pixels else {
            panic!("ожидалась цветная картинка");
        };
        assert_eq!(rgb.as_raw(), &pixels, "пиксели должны совпасть");
    }

    /// Лист с текстом: бумага светлая, штрих тёмный.
    fn text_sheet() -> image::GrayImage {
        let mut gray = image::GrayImage::new(64, 64);
        for pixel in gray.pixels_mut() {
            pixel[0] = 250;
        }
        for y in 16..24 {
            for x in 16..24 {
                gray.put_pixel(x, y, image::Luma([10]));
            }
        }
        gray
    }

    /// Тот же лист, но в цвете: тёмно-синие чернила на белой бумаге.
    ///
    /// Так выглядит любой цветной скан: сам оттенок чернил ничего не значит,
    /// глазом его не видно, и в один бит страница не теряет ничего.
    fn tinted_sheet() -> image::RgbImage {
        let mut rgb = image::RgbImage::new(64, 64);
        for pixel in rgb.pixels_mut() {
            *pixel = image::Rgb([255, 255, 255]);
        }
        for y in 16..24 {
            for x in 16..24 {
                rgb.put_pixel(x, y, image::Rgb([0, 15, 20]));
            }
        }
        rgb
    }

    /// Страница в один бит идёт только когда это текст: два тона, полутонов
    /// почти нет и содержательного цвета нет.
    #[test]
    fn jbig2_takes_monochrome_sheets_only() {
        let gray = text_sheet();
        let mono = DynamicImage::ImageLuma8(gray.clone());
        let tones = bilevel_tones(&gray).expect("уровни должны найтись");
        assert!(
            (100..=200).contains(&tones.threshold),
            "порог {} вне ожидаемого",
            tones.threshold
        );
        assert!(fits_one_bit(&mono, &gray, &tones), "текст идёт в один бит");

        let rows = bilevel_rows(&gray, tones.threshold);
        assert_eq!(
            rows[16 * 8 + 2] & 0x80,
            0x80,
            "тёмный штрих должен стать единицей"
        );
        assert_eq!(rows[0] & 0x80, 0, "бумага должна стать нулём");

        let encoded = jbig2_codec::encode_pdf_generic_verified(jbig2_codec::Bilevel {
            width: 64,
            height: 64,
            rows: &rows,
        })
        .expect("закодировать JBIG2");
        let decoded = jbig2_codec::decode_pdf_generic(
            &encoded,
            jbig2_codec::DecodeLimits::default(),
        )
        .expect("раскодировать JBIG2");
        assert_eq!(decoded.width, 64);
        assert_eq!(decoded.height, 64);
        assert_eq!(decoded.rows, rows, "биты должны совпасть пиксель в пиксель");

        // Монохромный лист кодер берёт.
        let encoded =
            encode_jbig2_bilevel(&mono, &tones, 64, 64).expect("JBIG2 монохромного листа");
        assert!(!encoded.is_empty());

        // Оттенок чернил — не цвет: такой лист в один бит тоже годится.
        let tinted = DynamicImage::ImageRgb8(tinted_sheet());
        let tinted_gray = tinted.to_luma8();
        let tinted_tones = bilevel_tones(&tinted_gray).expect("уровни оттенка");
        assert!(
            fits_one_bit(&tinted, &tinted_gray, &tinted_tones),
            "оттенок чернил не должен мешать"
        );

        // Цветная страница в JBIG2 не идёт: цвет там превратился бы в оттенки.
        let mut rgb = image::RgbImage::new(64, 64);
        for pixel in rgb.pixels_mut() {
            *pixel = image::Rgb([255, 255, 255]);
        }
        for y in 8..20 {
            for x in 0..64 {
                rgb.put_pixel(x, y, image::Rgb([200, 30, 30]));
            }
        }
        let colour = DynamicImage::ImageRgb8(rgb);
        let colour_gray = colour.to_luma8();
        let colour_tones = bilevel_tones(&colour_gray).expect("уровни цвета");
        assert!(
            !fits_one_bit(&colour, &colour_gray, &colour_tones),
            "красная полоса в один бит не идёт"
        );
    }

    // -----------------------------------------------------------------
    // Кодировщики: mozjpeg-rs, libdeflater, перепаковка JPEG
    // -----------------------------------------------------------------

    /// Лист-скан: белый фон, тёмные штрихи «текста» и цветная плашка.
    fn sheet_with_colour(width: u32, height: u32) -> DynamicImage {
        let mut rgb = image::RgbImage::new(width, height);
        for pixel in rgb.pixels_mut() {
            *pixel = image::Rgb([252, 252, 250]);
        }
        for y in 10..height.saturating_sub(10) {
            for x in 10..width.saturating_sub(10) {
                if (x / 9) % 4 == 0 {
                    continue;
                }
                let band = y / 24;
                let colour = if band % 3 == 0 {
                    image::Rgb([16, 140, 130])
                } else {
                    image::Rgb([30, 30, 34])
                };
                rgb.put_pixel(x, y, colour);
            }
        }
        DynamicImage::ImageRgb8(rgb)
    }

    #[test]
    fn mozjpeg_encodes_a_readable_jpeg_and_beats_zune() {
        let sheet = sheet_with_colour(320, 240);
        let encoded = encode_jpeg(&sheet, 82, true).expect("закодировать JPEG");
        assert!(
            encoded.starts_with(&[0xFF, 0xD8]),
            "должен быть маркер начала JPEG"
        );

        let decoded =
            image::load_from_memory_with_format(&encoded, image::ImageFormat::Jpeg).expect("прочесть");
        assert_eq!(decoded.width(), 320);
        assert_eq!(decoded.height(), 240);

        // Тот же кадр прежним кодировщиком: `mozjpeg-rs` должен быть меньше.
        let mut previous = Vec::new();
        {
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::Cursor::new(&mut previous),
                82,
            );
            let rgb = sheet.to_rgb8();
            encoder
                .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                .expect("закодировать прежним кодером");
        }
        assert!(
            encoded.len() < previous.len(),
            "mozjpeg-rs должен быть меньше zune-jpeg: {} против {}",
            encoded.len(),
            previous.len()
        );
    }

    #[test]
    fn libdeflate_roundtrips_byte_for_byte_and_beats_flate2() {
        // Данные как в потоке содержимого: текст с повторами.
        let mut data: Vec<u8> = Vec::new();
        for index in 0..20_000 {
            data.extend_from_slice(
                format!("строка {index} — текст, который чем-то сжимается\n").as_bytes(),
            );
        }
        let packed = deflate_bytes(&data).expect("упаковать");
        let restored = inflate_bytes(&packed).expect("распаковать");
        assert_eq!(restored, data, "байты должны вернуться один в один");

        let previous = {
            let mut encoder = flate2::write::ZlibEncoder::new(
                Vec::new(),
                flate2::Compression::new(9),
            );
            use std::io::Write;
            encoder.write_all(&data).expect("записать");
            encoder.finish().expect("закрыть")
        };
        assert!(
            packed.len() <= previous.len(),
            "libdeflate не должен быть больше flate2: {} против {}",
            packed.len(),
            previous.len()
        );
    }

    #[test]
    fn deflated_stream_keeps_the_predictor_and_the_bytes() {
        // Поток с предиктором PNG: после пережима предиктор должен остаться
        // в `/DecodeParms`, а данные — те же самые.
        let predicted: Vec<u8> = (0..1000).map(|index| (index % 97) as u8).collect();
        let mut compressor = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        {
            use std::io::Write;
            compressor.write_all(&predicted).expect("записать");
        }
        let mut compressed = compressor.finish().expect("закрыть");
        compressed.push(0); // хвост, чтобы libdeflate было что сжать
        let stream = Stream::new(
            dictionary! {
                "Filter" => "FlateDecode",
                "DecodeParms" => dictionary! {
                    "Predictor" => 15i64,
                    "Columns" => 10i64,
                    "Colors" => 1i64,
                    "BitsPerComponent" => 8i64,
                },
            },
            compressed,
        );

        let doc = Document::with_version("1.7");
        let (content, filter, params) = deflate_stream(&doc, &stream).expect("поток должен пережаться");
        assert_eq!(
            filter.as_name().ok(),
            Some(&b"FlateDecode"[..]),
            "фильтром должен стать FlateDecode"
        );
        let params = params.expect("параметры предиктора должны остаться");
        let params = params.as_dict().expect("словарь параметров");
        assert_eq!(
            params.get(b"Predictor").ok().and_then(|v| v.as_i64().ok()),
            Some(15),
            "предиктор должен сохраниться"
        );
        assert_eq!(
            inflate_bytes(&content).expect("распаковать"),
            predicted,
            "данные после распаковки должны совпасть"
        );
    }

    /// Предиктор в `/DecodeParms` по **ссылке** должен пережить пережим.
    ///
    /// Сканеры кладут предиктор не прямо в словарь картинки, а отдельным
    /// объектом: `/DecodeParms 7 0 R`. Такую ссылку надо развернуть, иначе
    /// ключ `/DecodeParms` молча пропадает, а данные остаются предсказанными:
    /// файл открывается, но страницы «в полях». Ровно это и случилось с
    /// `taktika_terapevta.pdf` — все 182 картинки держат предиктор по ссылке.
    #[test]
    fn deflate_keeps_an_indirect_predictor() {
        let (width, height) = (64u32, 64u32);
        // Данные с предиктором: в начале каждой строки байт фильтра.
        let predicted: Vec<u8> = (0..height)
            .flat_map(|y| {
                std::iter::once(0u8).chain(
                    (0..width * 3).map(move |x| ((x / 3 + y * 7) % 251) as u8),
                )
            })
            .collect();
        let mut compressor = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        {
            use std::io::Write;
            compressor.write_all(&predicted).expect("записать");
        }
        let mut compressed = compressor.finish().expect("закрыть");
        // Балласт в хвосте: `inflate` его не видит, а для сравнения размеров
        // он гарантирует, что пережим выгоден и поток будет переписан.
        compressed.extend_from_slice(&[0u8; 4096]);

        let mut doc = Document::with_version("1.7");
        let params_id = doc.add_object(dictionary! {
            "Predictor" => 15i64,
            "Columns" => (width * 3) as i64,
            "Colors" => 3i64,
            "BitsPerComponent" => 8i64,
        });
        let stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
                "Filter" => "FlateDecode",
                "DecodeParms" => params_id,
            },
            compressed,
        );
        let stream_id = doc.add_object(stream);

        let rewritten = deflate_streams(&mut doc);
        assert_eq!(rewritten, 1, "поток должен был пережаться");

        let object = doc.get_object(stream_id).expect("объект картинки");
        let stream = object.as_stream().expect("поток картинки");
        let raw_params = stream.dict.get(b"DecodeParms").expect("предиктор должен остаться");
        let params = resolve_chain(&doc, raw_params);
        let params = params.as_dict().expect("словарь предиктора");
        assert_eq!(
            params.get(b"Predictor").ok().and_then(|v| v.as_i64().ok()),
            Some(15),
            "предиктор должен сохраниться"
        );
        assert_eq!(
            params.get(b"Columns").ok().and_then(|v| v.as_i64().ok()),
            Some((width * 3) as i64),
            "число столбцов должно сохраниться"
        );
        assert_eq!(
            inflate_bytes(&stream.content).expect("распаковать"),
            predicted,
            "данные после распаковки должны совпасть"
        );
    }

    #[test]
    fn lossless_repack_keeps_every_pixel() {
        let sheet = sheet_with_colour(256, 192);
        let mut original = Vec::new();
        {
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::Cursor::new(&mut original),
                90,
            );
            let rgb = sheet.to_rgb8();
            encoder
                .encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
                .expect("закодировать");
        }

        let packed = repack_jpeg(&original).expect("перепаковать без потерь");
        assert!(
            packed.len() <= original.len(),
            "перепаковка не должна раздувать файл: {} против {}",
            packed.len(),
            original.len()
        );
        assert!(
            same_pixels(&original, &packed),
            "пиксели должны совпасть один в один"
        );
    }

    #[test]
    fn ascii85_and_run_length_are_decoded_back() {
        // «Hello World!» → основание 85: 87cURD]i,"Ebo80
        assert_eq!(
            decode_ascii85(b"87cURD]i,\"Ebo80~>").expect("ascii85"),
            b"Hello World!".to_vec()
        );
        // RunLength: два байта «ab» и повтор «c» три раза.
        let mut run = vec![1u8, b'a', b'b'];
        run.push(254);
        run.push(b'c');
        run.push(128);
        assert_eq!(
            decode_run_length(&run).expect("run length"),
            b"abccc".to_vec()
        );
        // ASCIIHex: «41 42 43» → «ABC».
        assert_eq!(
            decode_ascii_hex(b"414243>").expect("asciihex"),
            b"ABC".to_vec()
        );
    }

    // -----------------------------------------------------------------
    // Защита от двойного сжатия
    // -----------------------------------------------------------------

    /// Документ с одной картинкой-JPEG заданного качества.
    ///
    /// Кодировщик — из крейта `image`: он пишет стандартную таблицу IJG, а
    /// по ней качество исходника и оценивается. Наш собственный кодировщик
    /// пишет другую таблицу, и оценки бы не вышло.
    fn jpeg_document(quality: u8, width: u32, height: u32) -> (Document, ObjectId) {
        let sheet = sheet_with_colour(width, height);
        let rgb = sheet.to_rgb8();
        let mut encoded = Vec::new();
        {
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::Cursor::new(&mut encoded),
                quality,
            );
            encoder
                .encode(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    image::ExtendedColorType::Rgb8,
                )
                .expect("закодировать JPEG");
        }
        let mut doc = Document::with_version("1.7");
        let id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => width as i64,
                "Height" => height as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
                "Filter" => "DCTDecode",
            },
            encoded,
        ));
        (doc, id)
    }

    /// Настройки сжатия для проверок.
    fn settings(quality: u8) -> ShrinkSettings {
        ShrinkSettings {
            target_dpi: 200,
            quality,
            grayscale: false,
            jbig2: false,
            progressive: true,
            normalize_background: false,
            deskew: false,
        }
    }

    /// Картинка, сжатая не хуже просимого, повторно не пережимается.
    ///
    /// Исходник сделан с качеством 60, а просят 82: перекодирование только
    /// испортило бы картинку и, скорее всего, даже раздула файл. Такая
    /// картинка уходит в lossless-перепаковку, где меняются лишь таблицы
    /// Хаффмана.
    #[test]
    fn исходный_jpeg_не_пережимается_повторно() {
        let (doc, id) = jpeg_document(60, 320, 240);
        // Картинка нарисована в натуральную величину: уменьшать нечего.
        let size = DrawnSize {
            width_pt: 320.0,
            height_pt: 240.0,
        };
        let outcome = shrink_prepare(&doc, id, size, false, false, settings(82)).expect("подготовка");
        assert!(
            matches!(outcome, Outcome::AlreadyCompressed),
            "исходник не хуже просимого — пережимать нельзя"
        );
    }

    /// Картинка, сжатая лучше просимого, пережимается.
    ///
    /// Обратный случай: исходник сделан с качеством 95, просят 82 — пережатие
    /// тут уместно.
    #[test]
    fn лучший_исходник_пережимается() {
        let (doc, id) = jpeg_document(95, 320, 240);
        let size = DrawnSize {
            width_pt: 320.0,
            height_pt: 240.0,
        };
        let outcome = shrink_prepare(&doc, id, size, false, false, settings(82)).expect("подготовка");
        assert!(
            !matches!(outcome, Outcome::AlreadyCompressed),
            "исходник лучше просимого — пережать можно"
        );
    }

    /// Чужая таблица квантования — безопасный откат: картинку пережимают
    /// обычным порядком, потому что оценить её качество нечем.
    #[test]
    fn чужая_таблица_квантования_не_мешает_пережатию() {
        let (mut doc, id) = jpeg_document(60, 320, 240);
        let mut bytes = doc
            .get_object(id)
            .ok()
            .and_then(|object| object.as_stream().ok())
            .map(|stream| stream.content.clone())
            .expect("поток картинки");
        let at = bytes
            .windows(2)
            .position(|pair| pair == [0xFF, 0xDB])
            .expect("сегмент DQT");
        for index in 0..64 {
            bytes[at + 5 + index] = (index as u8).wrapping_mul(3).wrapping_add(1);
        }
        if let Ok(Object::Stream(stream)) = doc.get_object_mut(id) {
            stream.set_content(bytes);
        }
        let size = DrawnSize {
            width_pt: 320.0,
            height_pt: 240.0,
        };
        let outcome = shrink_prepare(&doc, id, size, false, false, settings(82)).expect("подготовка");
        assert!(
            !matches!(outcome, Outcome::AlreadyCompressed),
            "нестандартная таблица — оценки нет, пережимаем как обычно"
        );
    }

    // -----------------------------------------------------------------
    // Фон и перекос
    // -----------------------------------------------------------------

    /// Скан на серо-жёлтой бумаге: фон выравнивается к белому, а страница
    /// после этого проходит в один бит на пиксель.
    #[test]
    fn серый_фон_скана_становится_белым() {
        let (width, height) = (320u32, 240u32);
        let mut rgb = image::RgbImage::new(width, height);
        // Бумага с лёгким градиентом — как на настоящем скане.
        for y in 0..height {
            for x in 0..width {
                let base = 170 + ((x / 8 + y / 8) % 30) as u8;
                rgb.put_pixel(
                    x,
                    y,
                    image::Rgb([base, base.saturating_sub(6), base.saturating_sub(24)]),
                );
            }
        }
        // Чёрные строки текста.
        for y in 40..200 {
            for x in 30..290 {
                if (x / 7 + y / 3) % 5 == 0 {
                    rgb.put_pixel(x, y, image::Rgb([20, 20, 20]));
                }
            }
        }
        let image = DynamicImage::ImageRgb8(rgb);
        let normalized =
            crate::ops::scanfix::normalize_background(&image).expect("фон должен выровняться");
        let gray = normalized.to_luma8();
        // Бумага стала белой.
        let corner = gray.get_pixel(4, 4)[0];
        assert!(corner >= 245, "бумага должна стать белой, а стала {corner}");
        // Чернила остались чёрными.
        let darkest = gray.iter().copied().min().unwrap_or(255);
        assert!(
            darkest < 90,
            "чернила должны остаться чёрными, а стали {darkest}"
        );
        // И такая страница идёт в JBIG2.
        let tones = bilevel_tones(&gray).expect("уровни должны найтись");
        assert!(
            fits_one_bit(&normalized, &gray, &tones),
            "нормализованный скан должен проходить в один бит"
        );
    }

    /// Страница с картинкой во весь лист и без текста — скан.
    ///
    /// Сканом считается только картинка, занявшая весь лист: картинка в рамке
    /// посреди страницы — это иллюстрация, а не снимок.
    fn scan_page(with_text: bool) -> (Document, ObjectId) {
        let sheet = sheet_with_colour(64, 64);
        let encoded = encode_jpeg(&sheet, 80, false).expect("закодировать");
        let mut doc = Document::with_version("1.7");
        let image_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => 64i64,
                "Height" => 64i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8i64,
                "Filter" => "DCTDecode",
            },
            encoded,
        ));
        let mut content: Vec<u8> = Vec::new();
        content.extend_from_slice(b"q 595 0 0 842 0 0 cm /Im1 Do Q\n");
        if with_text {
            content.extend_from_slice(b"BT /F1 12 Tf 10 10 Td (x) Tj ET\n");
        }
        let content_id = doc.add_object(Stream::new(dictionary! {}, content));
        let resources_id = doc.add_object(dictionary! {
            "XObject" => dictionary! {
                "Im1" => Object::Reference(image_id),
            },
        });
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ],
            "Resources" => Object::Reference(resources_id),
            "Contents" => Object::Reference(content_id),
        });
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![Object::Reference(page)],
            "Count" => 1,
        });
        if let Ok(Object::Dictionary(page_dict)) = doc.get_object_mut(page) {
            page_dict.set("Parent", Object::Reference(pages));
        }
        // Корень документа — каталог: без него дерево страниц не ищется.
        let catalog = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(pages),
        });
        doc.trailer.set("Root", Object::Reference(catalog));
        (doc, image_id)
    }

    #[test]
    fn картинка_во_весь_лист_без_текста_считается_сканом() {
        let (doc, image_id) = scan_page(false);
        let usage = measure_images(&doc, &crate::ops::cancel::Watch::quiet()).expect("обход");
        assert!(
            usage.is_scan(image_id),
            "картинка во весь лист без текста — скан"
        );
    }

    #[test]
    fn страница_с_текстом_сканом_считается_но_поворачивать_её_нельзя() {
        let (doc, image_id) = scan_page(true);
        let usage = measure_images(&doc, &crate::ops::cancel::Watch::quiet()).expect("обход");
        assert!(
            usage.is_scan(image_id),
            "картинка во весь лист — скан, бумагу у него выправить можно"
        );
        assert!(
            !usage.can_deskew(image_id),
            "с текстовым слоем поворачивать нельзя: сдвинулась бы картинка"
        );
    }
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

    /// Остановленное сжатие: ошибка отмены и ни одного выходного файла.
    #[test]
    fn остановленное_сжатие_не_оставляет_файла() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-compress");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output = dir.join("сжато.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);

        let error = compress_watched(&source_of(&source), &CompressOptions::default(), &output, &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, crate::error::AppError::Cancelled));
        assert!(!output.exists(), "остановленная операция оставила файл");
    }

    /// Остановленное сжатие до размера: ошибка отмены и ни одного выходного
    /// файла — ни итогового, ни промежуточного.
    #[test]
    fn остановленное_сжатие_до_размера_не_оставляет_файла() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-target");
        let source = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output = dir.join("сжато.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);
        let options: TargetCompressOptions =
            serde_json::from_str(r#"{"targetBytes":1024}"#).expect("параметры");

        let error = compress_to_target_size_watched(&source_of(&source), &options, &output, &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, crate::error::AppError::Cancelled));
        assert!(!output.exists(), "остановленная операция оставила файл");
    }

    use std::collections::HashMap;

    /// Записывает код в поток битов: старшие биты — первыми.
    fn записать_код(код: u32, ширина: u32, биты: &mut Vec<u8>) {
        for i in (0..ширина).rev() {
            биты.push(((код >> i) & 1) as u8);
        }
    }

    /// Кодирование LZW — только для проверки.
    ///
    /// Вариант PDF: без кода сброса в начале, EarlyChange, ширина кода
    /// растёт на бит раньше обычного.
    fn кодировать_lzw(данные: &[u8]) -> Vec<u8> {
        let mut таблица: HashMap<Vec<u8>, u32> = HashMap::new();
        for код in 0u32..256 {
            таблица.insert(vec![код as u8], код);
        }
        let mut следующий = 258u32;
        let mut ширина = 9u32;
        let mut биты: Vec<u8> = Vec::new();

        let mut текущий: Vec<u8> = Vec::new();
        for байт in данные {
            let mut проба = текущий.clone();
            проба.push(*байт);
            if таблица.contains_key(&проба) {
                текущий = проба;
                continue;
            }
            let код = таблица[&текущий];
            записать_код(код, ширина, &mut биты);
            таблица.insert(проба, следующий);
            следующий += 1;
            // EarlyChange: ширина растёт, когда следующий код стал бы 511.
            if следующий > 511 {
                ширина += 1;
            }
            текущий = vec![*байт];
        }
        if !текущий.is_empty() {
            let код = таблица[&текущий];
            записать_код(код, ширина, &mut биты);
        }
        // Код конца данных.
        записать_код(257, ширина, &mut биты);

        let mut out = Vec::with_capacity(биты.len() / 8 + 1);
        for chunk in биты.chunks(8) {
            let mut byte = 0u8;
            for (i, bit) in chunk.iter().enumerate() {
                byte |= bit << (7 - i);
            }
            out.push(byte);
        }
        out
    }

    /// Кодирование RunLength — только для проверки.
    ///
    /// Куски по 128 байт: одинаковые — повтором, остальные — дословно.
    fn кодировать_run_length(данные: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut начало = 0usize;
        while начало < данные.len() {
            let конец = (начало + 128).min(данные.len());
            let кусок = &данные[начало..конец];
            let одинаковые = кусок.len() >= 2 && кусок.windows(2).all(|пара| пара[0] == пара[1]);
            if одинаковые {
                out.push((257 - кусок.len()) as u8);
                out.push(кусок[0]);
            } else {
                out.push(кусок.len() as u8 - 1);
                out.extend_from_slice(кусок);
            }
            начало = конец;
        }
        out.push(128);
        out
    }

    /// Кодирование ASCIIHex — только для проверки.
    fn кодировать_ascii_hex(данные: &[u8]) -> Vec<u8> {
        let mut out = String::with_capacity(данные.len() * 2 + 1);
        for byte in данные {
            out.push_str(&format!("{byte:02X}"));
        }
        out.push('>');
        out.into_bytes()
    }

    /// Поток с заданным фильтром и содержимым.
    fn поток(фильтр: &[u8], содержимое: Vec<u8>) -> Stream {
        let mut dict = Dictionary::new();
        dict.set("Filter", Object::Name(фильтр.to_vec()));
        Stream::new(dict, содержимое)
    }

    /// Миниатюры и приватные данные программ убираются: для показа
    /// документа они бесполезны, а места занимают много.
    #[test]
    fn чистка_убирает_миниатюры_и_piece_info() {
        let mut doc = Document::with_version("1.7");
        let миниатюра = doc.add_object(Stream::new(dictionary! {}, b"thumb".to_vec()));
        let лист = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 400.into(), 500.into()],
            "Thumb" => Object::Reference(миниатюра),
            "PieceInfo" => dictionary! { "Private" => 1 },
        });
        let узел = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => 1,
            "Kids" => vec![Object::Reference(лист)],
        });
        doc.get_dictionary_mut(лист)
            .unwrap()
            .set("Parent", Object::Reference(узел));
        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
            "PieceInfo" => dictionary! { "App" => "Word" },
        });
        doc.trailer.set("Root", Object::Reference(каталог));

        let отчёт = cleanup(&mut doc, true);

        assert_eq!(отчёт.thumbnails, 1, "миниатюра должна быть убрана");
        assert_eq!(отчёт.piece_info, 2, "/PieceInfo должен быть убран везде");
        assert!(!doc.get_dictionary(лист).unwrap().has(b"Thumb"));
        assert!(!doc.get_dictionary(лист).unwrap().has(b"PieceInfo"));
        assert!(!doc.catalog().unwrap().has(b"PieceInfo"));
    }

    /// Снятая галочка «удалить метаданные и миниатюры страниц» обязана
    /// оставить миниатюры на месте: обещание в интерфейсе должно совпадать
    /// с результатом.
    #[test]
    fn чистка_без_флага_оставляет_миниатюры() {
        let mut doc = Document::with_version("1.7");
        let миниатюра = doc.add_object(Stream::new(dictionary! {}, b"thumb".to_vec()));
        let лист = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 400.into(), 500.into()],
            "Thumb" => Object::Reference(миниатюра),
            "PieceInfo" => dictionary! { "Private" => 1 },
        });
        let узел = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => 1,
            "Kids" => vec![Object::Reference(лист)],
        });
        doc.get_dictionary_mut(лист)
            .unwrap()
            .set("Parent", Object::Reference(узел));
        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
        });
        doc.trailer.set("Root", Object::Reference(каталог));

        let отчёт = cleanup(&mut doc, false);

        assert_eq!(отчёт.thumbnails, 0);
        assert_eq!(отчёт.piece_info, 0);
        assert!(doc.get_dictionary(лист).unwrap().has(b"Thumb"));
        assert!(doc.get_dictionary(лист).unwrap().has(b"PieceInfo"));
    }

    /// Перепаковка не должна менять содержимое потока ни на байт: меняется
    /// только упаковка.
    #[test]
    fn перепаковка_сохраняет_содержимое() {
        // Полезная нагрузка: длинная повторяющаяся строка. Flate жмёт её в
        // разы сильнее, чем LZW, ASCIIHex и RunLength, — иначе перепаковка
        // была бы невыгодной и не делалась бы вовсе.
        let полезная_нагрузка: Vec<u8> = "abc".repeat(1000).into_bytes();

        let случаи: Vec<(&[u8], Vec<u8>)> = vec![
            (b"LZWDecode", кодировать_lzw(&полезная_нагрузка)),
            (b"ASCIIHexDecode", кодировать_ascii_hex(&полезная_нагрузка)),
            (b"RunLengthDecode", кодировать_run_length(&полезная_нагрузка)),
        ];

        for (фильтр, содержимое) in случаи {
            let mut doc = Document::with_version("1.7");
            let id = doc.add_object(поток(фильтр, содержимое));

            let отчёт = cleanup(&mut doc, true);
            assert_eq!(отчёт.repacked, 1, "{фильтр:?}: поток должен быть перепакован");

            let stream = doc.get_object(id).unwrap().as_stream().unwrap().clone();
            assert_eq!(
                stream.dict.get(b"Filter").unwrap().as_name().unwrap(),
                b"FlateDecode",
                "{фильтр:?}: должен остаться Flate"
            );
            assert_eq!(
                stream.decompressed_content().unwrap(),
                полезная_нагрузка,
                "{фильтр:?}: содержимое не должно измениться"
            );
        }
    }

    /// Поток с предсказателем трогать нельзя: после распаковки предсказатель
    /// применяет сам lopdf, и потеря его параметров исказила бы содержимое.
    #[test]
    fn перепаковка_не_трогает_предсказатель() {
        let mut doc = Document::with_version("1.7");
        let полезная_нагрузка = vec![b'A'; 1000];
        let mut dict = dictionary! { "Filter" => "FlateDecode" };
        dict.set(
            "DecodeParms",
            Object::Dictionary(dictionary! {
                "Predictor" => Object::Integer(12),
                "Columns" => Object::Integer(5),
            }),
        );
        let сжатый = deflate(&полезная_нагрузка).expect("сжать");
        let id = doc.add_object(Stream::new(dict, сжатый));

        let отчёт = cleanup(&mut doc, true);

        assert_eq!(отчёт.repacked, 0, "поток с предсказателем трогать нельзя");
        let stream = doc.get_object(id).unwrap().as_stream().unwrap();
        assert!(stream.dict.has(b"DecodeParms"), "параметры должны остаться");
    }

    /// Сжатая картинка (DCTDecode) не распаковывается и потому не трогается.
    #[test]
    fn перепаковка_не_трогает_картинки() {
        let mut doc = Document::with_version("1.7");
        let id = doc.add_object(поток(b"DCTDecode", vec![0xFF, 0xD8, 0xFF, 0xE0]));

        let отчёт = cleanup(&mut doc, true);

        assert_eq!(отчёт.repacked, 0, "JPEG трогать нельзя");
        let stream = doc.get_object(id).unwrap().as_stream().unwrap();
        assert_eq!(
            stream.dict.get(b"Filter").unwrap().as_name().unwrap(),
            b"DCTDecode"
        );
    }
}
