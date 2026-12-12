//! Распознавание текста PP-OCR на ONNX: детектор строк DB и распознаватель
//! CRNN с головой CTC.
//!
//! Второй движок распознавания рядом с системным ([`crate::winocr`]). Зачем он
//! нужен при уже работающем: системный движок не сообщает уверенность и
//! требует языкового пакета Windows, а PP-OCR качается один раз, работает на
//! любой машине и отвечает за каждое слово вероятностью.
//!
//! ## Конвейер
//!
//! 1. [`det`] — страница целиком → карта вероятностей → боксы строк.
//! 2. [`order`] — порядок чтения: колонки не читаются вперемешку.
//! 3. [`rec`] — каждая строка вырезается прямо в высоту входа, строки
//!    собираются в пачки по ширине.
//! 4. [`ctc`] — выход распознавателя → текст, уверенность и место каждого
//!    слова вдоль строки.
//!
//! На выходе — те же [`RawWord`], что у системного движка: всё, что дальше
//! (невидимый текстовый слой, растяжение `Tz`, обратный поворот после
//! выправления наклона), не знает, какой движок работал.
//!
//! ## Какие модели
//!
//! Выбирает каталог: скачанный детектор и скачанный распознаватель нужного
//! языка, рекомендованные первыми. Детектор языконезависим и один на всех;
//! распознаватель — по языку. Кириллический распознаватель PP-OCRv5 читает и
//! латиницу, поэтому для русских документов английский не нужен вовсе.

pub mod ctc;
pub mod det;
pub mod order;
pub mod rec;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use image::DynamicImage;
use ort::session::Session;
use ort::value::Tensor;

use crate::ai::catalog::{self, Capability, CatalogEntry};
use crate::ai::contract::{Contract, DetContract, RecContract, Role};
use crate::error::{AppError, AppResult};
use crate::winocr::RawWord;

/// Строки с меньшей средней уверенностью выбрасываются.
///
/// Порог PaddleOCR (`drop_score`). Ниже половины — это почти всегда не текст,
/// а рамка таблицы, штрих подписи или узор фона, прочитанные как «|||» и «—».
/// В невидимом слое такие строки ничего не дают поиску и мешают копированию.
const DROP_SCORE: f32 = 0.5;

/// Строк в одной пачке распознавателя.
///
/// Пачка из шести — как у PaddleOCR. Больше — и одна длинная строка
/// заставляет добивать до своей ширины все остальные; меньше — растут
/// накладные расходы на вызов.
const BATCH: usize = 6;

/// Готовые к работе модели: детектор и распознаватель.
pub struct Models {
    pub detector: CatalogEntry,
    pub recognizer: CatalogEntry,
}

/// Язык, на котором распознаватель умеет работать, — двухбуквенный код.
fn normalized(language: Option<&str>) -> Option<String> {
    language
        .map(crate::nmt::normalize_language)
        .filter(|tag| !tag.is_empty() && tag != "auto")
}

/// Подбирает модели под язык.
///
/// `None` или `auto` означает «русский, если он есть»: русскоязычные документы
/// — основной сценарий приложения, и так же поступает системный движок.
pub fn models_for(language: Option<&str>) -> AppResult<Models> {
    let detector = catalog::installed(Capability::Ocr, |entry| matches!(entry.contract, Contract::PpocrDet(_)))
        .into_iter()
        .next()
        .ok_or_else(|| {
            AppError::ToolMissing(
                "детектор строк PP-OCR. Загрузите его на экране «Модели и службы ИИ», \
                 вкладка «Распознавание» — около 5 МБ."
                    .into(),
            )
        })?;

    let recognizers = catalog::installed(Capability::Ocr, |entry| matches!(entry.contract, Contract::PpocrRec(_)));
    let wanted = normalized(language).unwrap_or_else(|| "ru".to_string());
    let recognizer = recognizers
        .iter()
        .find(|entry| entry.languages.contains(&wanted))
        .or_else(|| {
            // Язык не задан явно — годится любой скачанный распознаватель.
            normalized(language).is_none().then(|| recognizers.first()).flatten()
        })
        .cloned()
        .ok_or_else(|| {
            AppError::ToolMissing(format!(
                "распознаватель PP-OCR для языка «{wanted}». Загрузите его на экране \
                 «Модели и службы ИИ», вкладка «Распознавание» — около 8 МБ."
            ))
        })?;
    Ok(Models { detector, recognizer })
}

/// Готов ли движок распознавать этот язык прямо сейчас.
pub fn is_ready(language: Option<&str>) -> bool {
    models_for(language).is_ok()
}

/// Языки скачанных распознавателей — если есть детектор.
pub fn languages() -> Vec<String> {
    let has_detector = !catalog::installed(Capability::Ocr, |entry| matches!(entry.contract, Contract::PpocrDet(_)))
        .is_empty();
    if !has_detector {
        return Vec::new();
    }
    let mut out: Vec<String> = catalog::installed(Capability::Ocr, |entry| matches!(entry.contract, Contract::PpocrRec(_)))
        .into_iter()
        .flat_map(|entry| entry.languages)
        .collect();
    out.sort();
    out.dedup();
    out
}

// ---------------------------------------------------------------------------
// Сессии и словари
// ---------------------------------------------------------------------------

/// Поднятая модель: сессия и, у распознавателя, сверенный словарь.
struct Loaded {
    session: Session,
    dict: Option<Arc<ctc::Dict>>,
    /// Высота строки, которую ждёт распознаватель.
    height: u32,
}

/// Модели живут до конца сеанса: подъём стоит дороже страницы, а
/// распознают обычно документ целиком.
fn cache() -> &'static Mutex<HashMap<String, Loaded>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Loaded>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Снимает модель с памяти — при её удалении.
pub fn unload(id: &str) {
    if let Ok(mut map) = cache().lock() {
        map.remove(id);
    }
}

fn runtime(model: &str) -> impl Fn(ort::Error) -> AppError + '_ {
    move |error| AppError::msg(format!("{model}: сбой вычисления — {error}"))
}

fn model_path(entry: &CatalogEntry) -> AppResult<std::path::PathBuf> {
    entry
        .file(Role::Model)
        .ok_or_else(|| AppError::msg(format!("{}: в записи каталога нет файла модели", entry.title)))
}

/// Поднимает детектор и сверяет контракт: один вход `[N, 3, H, W]`.
fn load_detector(entry: &CatalogEntry) -> AppResult<Loaded> {
    let session = crate::ai::onnx::session(&model_path(entry)?)?;
    let input = crate::ai::onnx::single_input(&session, &entry.title)?;
    crate::ai::onnx::expect_shape(&input, &[-1, 3, -1, -1], &entry.title)?;
    if crate::ai::onnx::outputs(&session).is_empty() {
        return Err(AppError::msg(format!("{}: у модели нет выходов", entry.title)));
    }
    Ok(Loaded {
        session,
        dict: None,
        height: 0,
    })
}

/// Поднимает распознаватель, берёт высоту строки из самого файла и сверяет
/// словарь с числом классов.
fn load_recognizer(entry: &CatalogEntry, contract: &RecContract) -> AppResult<Loaded> {
    let model = entry.title.as_str();
    let session = crate::ai::onnx::session(&model_path(entry)?)?;
    let input = crate::ai::onnx::single_input(&session, model)?;
    crate::ai::onnx::expect_shape(&input, &[-1, 3, -1, -1], model)?;

    // Высота из графа главнее каталога и описания в репозитории: у
    // восточнославянской модели описание обещает 32, а решает файл.
    let height = match input.shape.get(2) {
        Some(declared) if *declared > 0 => *declared as u32,
        _ => contract.height,
    };

    let outputs = crate::ai::onnx::outputs(&session);
    let output = outputs
        .first()
        .ok_or_else(|| AppError::msg(format!("{model}: у модели нет выходов")))?;
    let classes = match output.shape.as_slice() {
        [_, _, classes] if *classes > 0 => *classes as usize,
        other => {
            return Err(AppError::msg(format!(
                "{model}: выход имеет форму {other:?}, а ожидалась [N, T, классы]. \
                 Похоже, это не распознаватель PP-OCR."
            )))
        }
    };

    let dict_path = entry
        .file(Role::Dict)
        .ok_or_else(|| AppError::msg(format!("{model}: в записи каталога нет словаря")))?;
    let text = std::fs::read_to_string(&dict_path)
        .map_err(|error| AppError::msg(format!("{model}: словарь не читается — {error}")))?;
    let dict = ctc::Dict::parse(&text).fit_to(classes, model)?;

    Ok(Loaded {
        session,
        dict: Some(Arc::new(dict)),
        height,
    })
}

// ---------------------------------------------------------------------------
// Распознавание
// ---------------------------------------------------------------------------

/// Слово с уверенностью — то, что отдаёт движок наружу.
pub type Word = RawWord;

/// Распознаёт страницу.
pub fn recognize(image: &DynamicImage, language: Option<&str>) -> AppResult<Vec<Word>> {
    recognize_with(&models_for(language)?, image)
}

/// Распознаёт страницу заданной парой моделей.
///
/// Отдельно от [`recognize`] ради проверки: подбор по языку берёт первый
/// подходящий распознаватель, и кириллический, читающий латиницу, заслоняет
/// английский — без этой функции английский нельзя было бы прогнать вовсе.
pub fn recognize_with(models: &Models, image: &DynamicImage) -> AppResult<Vec<Word>> {
    let Contract::PpocrDet(det_contract) = &models.detector.contract else {
        unreachable!("детектор отобран по контракту");
    };
    let Contract::PpocrRec(rec_contract) = &models.recognizer.contract else {
        unreachable!("распознаватель отобран по контракту");
    };

    let mut map = cache()
        .lock()
        .map_err(|_| AppError::msg("Движок PP-OCR занят другим потоком"))?;
    if !map.contains_key(&models.detector.id) {
        let loaded = load_detector(&models.detector)?;
        map.insert(models.detector.id.clone(), loaded);
    }
    if !map.contains_key(&models.recognizer.id) {
        let loaded = load_recognizer(&models.recognizer, rec_contract)?;
        map.insert(models.recognizer.id.clone(), loaded);
    }

    let boxes = {
        let detector = map.get_mut(&models.detector.id).expect("детектор только что поднят");
        detect(&mut detector.session, image, det_contract, &models.detector.title)?
    };
    if boxes.is_empty() {
        return Ok(Vec::new());
    }

    let recognizer = map.get_mut(&models.recognizer.id).expect("распознаватель только что поднят");
    let dict = recognizer.dict.clone().expect("у распознавателя словарь есть всегда");
    let height = recognizer.height;
    read_lines(
        &mut recognizer.session,
        image,
        &boxes,
        &dict,
        height,
        rec_contract,
        &models.recognizer.title,
    )
}

/// Боксы строк страницы.
fn detect(
    session: &mut Session,
    image: &DynamicImage,
    contract: &DetContract,
    model: &str,
) -> AppResult<Vec<det::TextBox>> {
    let input = crate::ai::onnx::single_input(session, model)?.name;
    let output = crate::ai::onnx::outputs(session)
        .first()
        .map(|port| port.name.clone())
        .expect("выходы проверены при подъёме");

    let prepared = det::prepare(image, contract);
    let tensor = Tensor::from_array((prepared.shape.clone(), prepared.data.clone())).map_err(runtime(model))?;
    let outputs = session
        .run(ort::inputs![input.as_str() => tensor])
        .map_err(runtime(model))?;
    let (shape, values) = outputs[output.as_str()]
        .try_extract_tensor::<f32>()
        .map_err(runtime(model))?;
    let dims: Vec<i64> = shape.iter().copied().collect();
    let (height, width) = match dims.as_slice() {
        [1, 1, h, w] | [1, h, w] => (*h as u32, *w as u32),
        other => {
            return Err(AppError::msg(format!(
                "{model}: карта имеет форму {other:?}, а ожидалась [1, 1, H, W]"
            )))
        }
    };

    // Сигмоида в графе есть не у всех экспортов — см. `scan::neural`: логит
    // отличается от вероятности диапазоном, и зашить догадку нельзя.
    let mut probabilities = values.to_vec();
    if probabilities.iter().any(|v| *v < -1e-3 || *v > 1.0 + 1e-3) {
        for value in probabilities.iter_mut() {
            *value = 1.0 / (1.0 + (-*value).exp());
        }
    }
    Ok(det::boxes(
        &probabilities,
        width,
        height,
        &prepared,
        (image.width(), image.height()),
        contract,
    ))
}

/// Читает строки и превращает их в слова в координатах страницы.
fn read_lines(
    session: &mut Session,
    image: &DynamicImage,
    boxes: &[det::TextBox],
    dict: &ctc::Dict,
    height: u32,
    contract: &RecContract,
    model: &str,
) -> AppResult<Vec<Word>> {
    // Порядок чтения — до распознавания: номер строки нужен словам, а
    // сортировать слова после — значит терять связь с колонками.
    let bounds: Vec<order::Bounds> = boxes
        .iter()
        .map(|b| {
            let xs = b.corners.iter().map(|c| c.0);
            let ys = b.corners.iter().map(|c| c.1);
            order::Bounds {
                left: xs.clone().fold(f32::MAX, f32::min),
                right: xs.fold(f32::MIN, f32::max),
                top: ys.clone().fold(f32::MAX, f32::min),
                bottom: ys.fold(f32::MIN, f32::max),
            }
        })
        .collect();
    let reading = order::reading_order(&bounds);

    let page = rec::page_rgb(image);
    let mut lines: Vec<(u32, rec::Line)> = reading
        .iter()
        .filter_map(|&(index, line)| {
            rec::crop(&page, boxes[index].corners, height, contract.max_width).map(|cut| (line, cut))
        })
        .collect();
    drop(page);

    // Пачки собираются по ширине: соседи в пачке почти одной длины, и
    // добивать почти нечего. Место в чтении сохраняем отдельно.
    let mut by_width: Vec<usize> = (0..lines.len()).collect();
    by_width.sort_by_key(|&i| lines[i].1.image.width());

    let input = crate::ai::onnx::single_input(session, model)?.name;
    let output = crate::ai::onnx::outputs(session)
        .first()
        .map(|port| port.name.clone())
        .expect("выходы проверены при подъёме");

    let mut readings: Vec<Option<ctc::Reading>> = vec![None; lines.len()];
    let mut padded_widths = vec![0u32; lines.len()];
    for chunk in by_width.chunks(BATCH) {
        let batch: Vec<&rec::Line> = chunk.iter().map(|&i| &lines[i].1).collect();
        let (shape, data, width) = rec::batch(&batch, height);
        let tensor = Tensor::from_array((shape, data)).map_err(runtime(model))?;
        let outputs = session
            .run(ort::inputs![input.as_str() => tensor])
            .map_err(runtime(model))?;
        let (shape, values) = outputs[output.as_str()]
            .try_extract_tensor::<f32>()
            .map_err(runtime(model))?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        let [n, frames, classes] = dims.as_slice() else {
            return Err(AppError::msg(format!("{model}: выход имеет форму {dims:?}")));
        };
        let (n, frames, classes) = (*n as usize, *frames as usize, *classes as usize);
        if n != chunk.len() {
            return Err(AppError::msg(format!(
                "{model}: на {} строк пришло {n} ответов",
                chunk.len()
            )));
        }
        let mut values = values.to_vec();
        ctc::softmax_if_needed(&mut values, classes);
        for (k, &i) in chunk.iter().enumerate() {
            let row = &values[k * frames * classes..(k + 1) * frames * classes];
            readings[i] = Some(ctc::greedy(row, frames, classes, dict));
            padded_widths[i] = width;
        }
    }

    let mut words = Vec::new();
    for (i, (line, cut)) in lines.drain(..).enumerate() {
        let Some(reading) = readings[i].take() else { continue };
        if reading.confidence < DROP_SCORE || reading.text.trim().is_empty() {
            continue;
        }
        let content = cut.image.width() as f32;
        for span in ctc::words(&reading, content, padded_widths[i] as f32, dict.has_space()) {
            let corners = [
                rec::point_on(&cut.corners, span.start, 0.0),
                rec::point_on(&cut.corners, span.end, 0.0),
                rec::point_on(&cut.corners, span.end, 1.0),
                rec::point_on(&cut.corners, span.start, 1.0),
            ];
            let left = corners.iter().map(|c| c.0).fold(f32::MAX, f32::min);
            let right = corners.iter().map(|c| c.0).fold(f32::MIN, f32::max);
            let top = corners.iter().map(|c| c.1).fold(f32::MAX, f32::min);
            let bottom = corners.iter().map(|c| c.1).fold(f32::MIN, f32::max);
            words.push(RawWord {
                text: span.text,
                left,
                top,
                width: (right - left).max(1.0),
                height: (bottom - top).max(1.0),
                line,
                confidence: Some(span.confidence),
            });
        }
    }
    // Слова идут в порядке чтения: строки по номеру, внутри строки — как
    // вырезаны. Пачки перемешали их по ширине, и порядок восстанавливается
    // здесь, а не надеждой на устойчивость сортировки выше.
    words.sort_by(|a, b| {
        a.line
            .cmp(&b.line)
            .then(a.left.partial_cmp(&b.left).unwrap_or(std::cmp::Ordering::Equal))
    });
    Ok(words)
}

/// Сколько строк текста видит детектор на странице.
///
/// `None` — детектор не установлен: спрашивать нечем.
///
/// Нужен для проверки рамки: если внутри рамки строк нет, то рамка поставлена
/// не по листу, а по чему-то другому.
pub fn count_lines(image: &DynamicImage) -> Option<usize> {
    if !crate::ai::enabled() {
        return None;
    }
    let entry = catalog::installed(Capability::Ocr, |entry| {
        matches!(entry.contract, Contract::PpocrDet(_))
    })
    .into_iter()
    .next()?;
    let Contract::PpocrDet(contract) = &entry.contract else {
        return None;
    };
    let mut map = cache().lock().ok()?;
    if !map.contains_key(&entry.id) {
        let loaded = load_detector(&entry).ok()?;
        map.insert(entry.id.clone(), loaded);
    }
    let detector = map.get_mut(&entry.id)?;
    let boxes = detect(&mut detector.session, image, contract, &entry.title).ok()?;
    Some(boxes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_detector_is_named_in_words_the_window_understands() {
        // На машине, где модели скачаны, проверять нечего.
        if is_ready(Some("ru")) {
            return;
        }
        let error = models_for(Some("ru")).err().expect("без моделей — отказ").to_string();
        assert!(error.contains("Модели и службы ИИ"), "{error}");
    }

    #[test]
    fn auto_means_russian_first() {
        assert_eq!(normalized(Some("auto")), None);
        assert_eq!(normalized(Some("ru-RU")).as_deref(), Some("ru"));
        assert_eq!(normalized(None), None);
    }
}
