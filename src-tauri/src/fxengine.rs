//! Локальный перевод движком Firefox Translations.
//!
//! ## Что это
//!
//! Тот же движок, что в браузере Firefox: модель int8 в родном формате — веса
//! `model.<пара>.intgemm.alphas.bin` и словарь `vocab.<пара>.spm`. Ни ONNX,
//! ни внешних программ: чистый Rust, поэтому перевод не зависит ни от
//! `onnxruntime`, ни от того, установлен ли в системе Python.
//!
//! ## Зачем он нам, когда уже есть Opus-MT
//!
//! Две причины, и обе измерены на машине пользователя.
//!
//! **Скорость.** Модель вдвое меньше (31 МБ против 110 МБ) и работает вчетверо
//! быстрее: 1391 мс на абзац против 3933 мс у Opus-MT в ONNX. Вдобавок пачка
//! идёт по потокам — восемь абзацев за 851 мс вместо 3933 мс на первый.
//!
//! **Предсказуемость.** Здесь пачка — это восемь независимых переводов, взятых
//! по одному в несколько потоков. Перевод абзаца не зависит от соседей по
//! пачке. У пути на ONNX это не так, и на то есть измеренная причина: у
//! квантованных моделей шкала квантования считается по всей пачке, и
//! дополненные строки меняют квант для соседних (см. `nmt`).
//!
//! ## Где лежат модели
//!
//! `%APPDATA%\marinPDF\models\firefox\<пара>\`. Файлы приходят из каталога
//! моделей, как и остальные: запись `translate/firefox-<пара>` в
//! `ai/catalog.json`.
//!
//! ## Чего здесь нет
//!
//! Собственного HTTP-клиента крейта мы не включаем: модели качает наш
//! менеджер моделей, а движку они достаются уже на диске.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use fxtranslate::engine::Engine;
use fxtranslate::segment::{self, BasicSegmenter, Segmenter, Span, MAX_SOURCE_TOKENS};

use crate::ai::catalog;
use crate::ai::contract::Role;
use crate::ai::engine_cache::{EngineCache, Shared};
use crate::error::{AppError, AppResult};

/// Идентификатор записи каталога для пары.
fn entry_id(source: &str, target: &str) -> String {
    format!("translate/firefox-{source}-{target}")
}

/// Файлы модели по ролям: веса, словарь и лексикон.
///
/// Лексикон (`lex.*.bin`) — список частых слов, им движок сужает выдачу при
/// разборе. Он не обязателен: без него движок работает, просто чуть больше
/// думает.
fn files(source: &str, target: &str) -> AppResult<(PathBuf, PathBuf, Option<PathBuf>)> {
    let id = entry_id(source, target);
    let entry = catalog::find(&id).ok_or_else(|| {
        AppError::ToolMissing(format!(
            "модель Firefox Translations для пары {source}→{target}. \
             Скачайте её в «Модели и службы ИИ»."
        ))
    })?;
    let weights = entry.file(Role::Model).ok_or_else(|| {
        AppError::msg(format!("В модели {id} нет файла с весами"))
    })?;
    let vocab = entry.file(Role::Tokenizer).ok_or_else(|| {
        AppError::msg(format!("В модели {id} нет словаря"))
    })?;
    let lexicon = entry.file(Role::Dict);
    Ok((weights, vocab, lexicon))
}

/// Готова ли пара: файлы модели на месте.
pub fn is_ready(source: &str, target: &str) -> bool {
    match files(source, target) {
        Ok((weights, vocab, _)) => weights.is_file() && vocab.is_file(),
        Err(_) => false,
    }
}

/// Поднятые движки живут до конца сеанса: модель на диске читается отображением
/// в память, и второй раз читать её незачем.
///
/// Но кэш умеет движок отпускать: модель убрали с диска — веса освободились.
/// Раньше кэш держал движок через `Box::leak`, и снять его было нельзя.
fn cache() -> &'static EngineCache<Engine> {
    static CACHE: OnceLock<EngineCache<Engine>> = OnceLock::new();
    CACHE.get_or_init(EngineCache::new)
}

/// Движок для пары — поднятый или только что поднятый.
fn engine_for(source: &str, target: &str) -> AppResult<Shared<Engine>> {
    let key = format!("{source}-{target}");
    if let Some(engine) = cache().get(&key) {
        return Ok(engine);
    }
    let engine = Arc::new(Mutex::new(load(source, target)?));
    cache().put(key, engine.clone());
    Ok(engine)
}

/// Поднимает движок по файлам модели.
fn load(source: &str, target: &str) -> AppResult<Engine> {
    let (weights, vocab, lexicon) = files(source, target)?;
    if !weights.is_file() || !vocab.is_file() {
        return Err(AppError::ToolMissing(format!(
            "модель Firefox Translations для пары {source}→{target}. \
             Скачайте её в «Модели и службы ИИ»."
        )));
    }
    // Словарь у этих пар один на обе стороны: он покрывает и язык оригинала,
    // и язык перевода. Оба пути движка указываем на один файл.
    //
    // Веса читаются отображением в память: тридцать мегабайт модели не надо
    // держать в куче, а на «Убрать» файл можно стирать — движок всё равно
    // работает, пока файл на месте.
    let engine = match Engine::load_mmapped(&weights, &vocab, &vocab) {
        Ok(engine) => engine,
        Err(_) => Engine::load(&weights, &vocab, &vocab)
            .map_err(|error| AppError::msg(format!("Движок перевода не поднялся: {error}")))?,
    };
    let engine = match lexicon {
        Some(path) => match std::fs::read(&path) {
            Ok(bytes) if valid_shortlist(&bytes) => engine.with_shortlist_bytes(&bytes),
            Ok(_) => {
                // Файл не похож на шортлист: движок читает его без проверок и
                // падает на обрезанном файле. Без шортлиста перевод чуть
                // грубее, зато перевод есть.
                log::warn!(
                    "Файл шортлиста {} не похож на шортлист, перевод пойдёт без него",
                    path.display()
                );
                engine
            }
            Err(error) => {
                log::warn!(
                    "Лексикон {} не прочитан ({error}), перевод пойдёт без него",
                    path.display()
                );
                engine
            }
        },
        None => engine,
    };
    // Потоки: перевод идёт по ядрам, и на машине с восемью логическими ядрами
    // пачка из шестнадцати абзацев укладывается в те же полторы секунды.
    Ok(engine.with_threads(0))
}

/// Переводит абзац.
///
/// Длинный текст режется на предложения: модель не помнит больше ста
/// токенов, а обрыв на середине фразы хуже, чем две отдельные фразы.
pub fn translate(text: &str, source: &str, target: &str) -> AppResult<String> {
    let engine = engine_for(source, target)?;
    let engine = engine
        .lock()
        .map_err(|_| AppError::msg("Движок перевода занят другим потоком"))?;
    Ok(engine.translate_long(text))
}

/// Переводит абзацы пачкой.
///
/// Пача у этого движка — независимые переводы, разложенные по потокам:
/// соседи по пачке на перевод абзаца не влияют, и результат сходится с
/// переводом по одному — до знака.
///
/// Чтобы сходимость была настоящей, а не «почти», пачка режет текст теми же
/// предложениями, что и перевод по одному, и переводит предложения теми же
/// двумя путями: короткое предложение — целиком, длинное (в окно модели не
/// влезает) — отдельно, с переносом по кускам. Иначе длинное предложение в
/// пачке обрезалось бы, а по одному переносилось, и переводы разошлись бы.
pub fn translate_batch(texts: &[String], source: &str, target: &str) -> AppResult<Vec<String>> {
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let engine = engine_for(source, target)?;
    let engine = engine
        .lock()
        .map_err(|_| AppError::msg("Движок перевода занят другим потоком"))?;

    // План: у каждого текста — предложения и номера мест, куда их перевод.
    let mut plans: Vec<Plan> = Vec::with_capacity(texts.len());
    let mut flat: Vec<&str> = Vec::new();
    for text in texts {
        let spans = BasicSegmenter.sentences(text);
        let mut slots = Vec::with_capacity(spans.len());
        for span in &spans {
            let sentence = span.of(text);
            if fits(&engine, sentence) {
                slots.push(flat.len());
                flat.push(sentence);
            } else {
                // Предложение не влезает в окно модели: переводим отдельно,
                // с переносом по кускам, — так же, как это делает перевод по
                // одному.
                slots.push(usize::MAX);
            }
        }
        plans.push(Plan { spans, slots });
    }

    let translated = engine.translate_batch(&flat);

    let mut out = Vec::with_capacity(texts.len());
    for (index, text) in texts.iter().enumerate() {
        let plan = &plans[index];
        let mut pieces: Vec<String> = Vec::with_capacity(plan.spans.len());
        for (number, slot) in plan.slots.iter().enumerate() {
            if *slot == usize::MAX {
                let sentence = plan.spans[number].of(text);
                pieces.push(engine.translate_long(sentence));
            } else {
                pieces.push(translated[*slot].clone());
            }
        }
        out.push(segment::reassemble(text, &plan.spans, &pieces));
    }
    Ok(out)
}

/// План перевода одного текста: предложения и куда их перевод.
struct Plan {
    spans: Vec<Span>,
    /// Номер предложения в общем списке; `usize::MAX` — переведено отдельно.
    slots: Vec<usize>,
}

/// Влезает ли предложение в окно модели.
///
/// `src_ids` кладёт и конец строки, поэтому минус один.
fn fits(engine: &Engine, sentence: &str) -> bool {
    engine.src_ids(sentence).len().saturating_sub(1) <= MAX_SOURCE_TOKENS
}

/// Похож ли файл на шортлист.
///
/// Крейт читает такой файл без проверок и падает на обрезанном: заголовок
/// объявляет размеры двух таблиц, и если файла не хватает — это обрыв.
/// Проверяем размеры сами, до того как отдадим файл движку.
fn valid_shortlist(bytes: &[u8]) -> bool {
    const HEADER: usize = 6 * 8;
    if bytes.len() < HEADER {
        return false;
    }
    let word_to_offset_size = u64::from_le_bytes(
        bytes[4 * 8..5 * 8]
            .try_into()
            .expect("в заголовке шесть полей по восемь байт"),
    ) as usize;
    let short_lists_size = u64::from_le_bytes(
        bytes[5 * 8..6 * 8]
            .try_into()
            .expect("в заголовке шесть полей по восемь байт"),
    ) as usize;
    let words = word_to_offset_size.checked_mul(8);
    let lists = short_lists_size.checked_mul(4);
    match (words, lists) {
        (Some(words), Some(lists)) => HEADER
            .checked_add(words)
            .and_then(|need| need.checked_add(lists))
            .is_some_and(|need| need <= bytes.len()),
        _ => false,
    }
}

/// Снимает движок с пары — после того, как модель убрали с диска.
///
/// Движок держит веса отображением в память: убрали файл, а движок продолжает
/// переводить из памяти, и человек не увидит никакой разницы.
pub fn unload(source: &str, target: &str) {
    cache().remove(&format!("{source}-{target}"));
}

/// Снимает движок по идентификатору записи каталога:
/// `translate/firefox-en-ru` → пара `en-ru`.
pub fn unload_by_id(id: &str) {
    let Some(pair) = id.strip_prefix("translate/firefox-") else {
        return;
    };
    let Some((source, target)) = pair.split_once('-') else {
        return;
    };
    unload(source, target);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_pair_is_not_ready() {
        // Такой пары нет ни в каталоге, ни в моделях — готова она быть не может.
        assert!(!is_ready("xx", "yy"));
    }

    #[test]
    fn readiness_follows_the_files_on_disk() {
        // Проверять готовность по записи в каталоге нельзя: модель могли
        // удалить, а каталог о ней помнит. Источник истины — файлы.
        let Some(entry) = catalog::find("translate/firefox-en-ru") else {
            panic!("запись Firefox Translations обязана быть в каталоге");
        };
        let expected = entry
            .file(Role::Model)
            .is_some_and(|path| path.is_file())
            && entry
                .file(Role::Tokenizer)
                .is_some_and(|path| path.is_file());
        assert_eq!(is_ready("en", "ru"), expected);
    }

    #[test]
    fn the_entry_name_follows_the_pair() {
        assert_eq!(entry_id("en", "ru"), "translate/firefox-en-ru");
    }

    #[test]
    fn a_truncated_shortlist_is_refused_before_the_engine_sees_it() {
        // Движок читает такой файл без проверок и падает на обрезанном.
        assert!(!valid_shortlist(&[]));
        assert!(!valid_shortlist(&[0u8; 16]));
        // Заголовок говорит о двух таблицах, а файла не хватает.
        let mut bytes = vec![0u8; 6 * 8];
        bytes[4 * 8..5 * 8].copy_from_slice(&4u64.to_le_bytes());
        bytes[5 * 8..6 * 8].copy_from_slice(&4u64.to_le_bytes());
        assert!(!valid_shortlist(&bytes));
        // С таблицами — файл годится.
        let mut full = bytes.clone();
        full.extend(std::iter::repeat(0u8).take(4 * 8 + 4 * 4));
        assert!(valid_shortlist(&full));
    }
}
