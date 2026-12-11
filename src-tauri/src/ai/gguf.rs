//! Разбор заголовка `.gguf` — ровно настолько, чтобы описать модель и понять,
//! пойдёт ли она на этой машине.
//!
//! Исполнять GGUF мы не умеем и не собираемся: в зависимостях `ort`, а движок
//! llama.cpp потянул бы CMake, компилятор C++ и сотни мегабайт ради формата,
//! который у пользователя уже обслуживает Ollama или LM Studio. Файл, на
//! который он указал, мы **описываем** и отправляем считать во внешний
//! рантайм.
//!
//! Но описать надо честно, а не по имени файла: в имени бывает что угодно, а в
//! заголовке лежат и архитектура, и квантование, и число слоёв, и длина
//! контекста — то есть всё, из чего складывается требование к памяти.
//!
//! ## Почему свой разбор, а не крейт
//!
//! Готовые есть (`gguf-rs`, `gguf-llms`, `inspector-gguf`), но все молодые, и
//! каждый тянет вместе с заголовком инференс-обвес, который нам не нужен.
//! Сам заголовок — тринадцать типов значений и два цикла; это меньше работы,
//! чем уже проделана в разборе DIB для TWAIN.
//!
//! ## Заголовку нельзя доверять
//!
//! Все длины приходят из файла и все ограничены сверху. Испорченный или
//! подделанный заголовок иначе превращается в попытку выделить терабайт или в
//! бесконечный цикл — ровно те же грабли, что были с размерами в DIB.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ai::hardware::ModelNeeds;
use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Итог разбора
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GgufSummary {
    pub architecture: String,
    pub name: Option<String>,
    /// Число параметров. В метаданных его нет — считаем по описателям
    /// тензоров, перемножая размерности. Это единственная точная величина,
    /// остальные модель сообщает о себе сама.
    pub parameters: u64,
    pub quantization: String,
    pub block_count: u32,
    pub embedding_length: u32,
    pub head_count: u32,
    pub head_count_kv: u32,
    /// Предельная длина контекста, объявленная моделью.
    pub context_length: u32,
    pub file_bytes: u64,
}

/// Длина контекста, по которой судим о памяти.
///
/// Считать по объявленному пределу нельзя: у современных моделей это 128 тысяч
/// токенов, и кэш ключей-значений на них перевешивает сами веса в разы. Так
/// никто не запускает — рантаймы берут несколько тысяч по умолчанию, и человек
/// увидел бы красный значок на модели, которая на его машине работает
/// прекрасно.
const JUDGED_CONTEXT: u32 = 4096;

impl GgufSummary {
    /// Во что модель обойдётся по памяти.
    ///
    /// Раскладка взята у llama.cpp и Ollama: веса плюс кэш ключей-значений
    /// плюс накладные. Кэш линеен по длине контекста и потому считается по
    /// [`JUDGED_CONTEXT`], а не по пределу модели.
    pub fn needs(&self) -> ModelNeeds {
        let context = self.context_length.min(JUDGED_CONTEXT).max(512) as u64;
        let heads = self.head_count.max(1) as u64;
        let head_dim = (self.embedding_length as u64) / heads;
        let kv_heads = self.head_count_kv.max(1) as u64;

        // Два тензора (ключи и значения) на слой, по два байта на число:
        // кэш держат в половинной точности даже тогда, когда веса квантованы
        // сильнее.
        let kv = 2 * self.block_count as u64 * kv_heads * head_dim * context * 2;

        // Накладные: буферы вычислений, таблица токенов, выравнивание. Восьмая
        // часть весов — оценка сверху по наблюдениям llama.cpp, и завышать её
        // здесь правильнее, чем занижать: цена ошибки в одну сторону — лишняя
        // жёлтая метка, в другую — подкачка на живой работе.
        let overhead = self.file_bytes / 8;
        let total = self.file_bytes + kv + overhead;

        ModelNeeds {
            ram: total,
            // Модель просится на ускоритель целиком: частичная выгрузка слоёв
            // — дело рантайма, и предсказать её долю мы не можем.
            vram: total,
        }
    }

    /// Подпись под названием в списке: «llama · Q4_K_M · 7,2 млрд · 32 слоя».
    pub fn caption(&self) -> String {
        let billions = self.parameters as f64 / 1_000_000_000.0;
        let size = if billions >= 1.0 {
            format!("{billions:.1} млрд").replace('.', ",")
        } else {
            format!("{:.0} млн", self.parameters as f64 / 1_000_000.0)
        };
        format!(
            "{} · {} · {size} параметров · {} слоёв",
            self.architecture, self.quantization, self.block_count
        )
    }
}

// ---------------------------------------------------------------------------
// Разбор
// ---------------------------------------------------------------------------

const MAGIC: u32 = 0x4655_4747; // «GGUF» в порядке от младшего байта

/// Потолки на всё, что приходит из файла.
///
/// Без них испорченный заголовок читается как требование выделить терабайт.
const MAX_STRING: u64 = 64 * 1024;
const MAX_ITEMS: u64 = 1 << 24;

pub fn read(path: &Path) -> AppResult<GgufSummary> {
    let file_bytes = std::fs::metadata(path)?.len();
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(1 << 20, file);

    let magic = u32(&mut reader)?;
    if magic != MAGIC {
        return Err(AppError::msg(
            "Это не файл GGUF: в начале нет метки формата. Выберите файл \
             модели с расширением .gguf.",
        ));
    }

    let version = u32(&mut reader)?;
    if !(2..=3).contains(&version) {
        return Err(AppError::msg(format!(
            "Версия формата GGUF {version} не поддерживается — нужна 2 или 3. \
             Первая версия давно вышла из обихода, а более новой на момент \
             написания не существует."
        )));
    }

    let tensor_count = capped(u64(&mut reader)?, MAX_ITEMS, "число тензоров")?;
    let kv_count = capped(u64(&mut reader)?, MAX_ITEMS, "число полей заголовка")?;

    let mut meta: HashMap<String, Value> = HashMap::new();
    for _ in 0..kv_count {
        let key = string(&mut reader)?;
        let value = value(&mut reader, 0)?;
        meta.insert(key, value);
    }

    let architecture = meta
        .get("general.architecture")
        .and_then(Value::as_string)
        .unwrap_or("unknown")
        .to_string();

    // Ключи, зависящие от архитектуры, так и называются: `llama.block_count`,
    // `qwen2.block_count` и так далее. Общего имени у них нет.
    let key = |suffix: &str| format!("{architecture}.{suffix}");
    let number = |name: String| meta.get(&name).and_then(Value::as_u32);

    let block_count = number(key("block_count")).unwrap_or(0);
    let embedding_length = number(key("embedding_length")).unwrap_or(0);
    let head_count = number(key("attention.head_count")).unwrap_or(0);
    // Без группировки запросов число «голов» ключей совпадает с общим.
    let head_count_kv = number(key("attention.head_count_kv")).unwrap_or(head_count);
    let context_length = number(key("context_length")).unwrap_or(2048);

    let (parameters, dominant) = tensors(&mut reader, tensor_count)?;

    let quantization = meta
        .get("general.file_type")
        .and_then(Value::as_u32)
        .and_then(file_type_name)
        .unwrap_or(dominant)
        .to_string();

    Ok(GgufSummary {
        architecture,
        name: meta
            .get("general.name")
            .and_then(Value::as_string)
            .map(str::to_string),
        parameters,
        quantization,
        block_count,
        embedding_length,
        head_count,
        head_count_kv,
        context_length,
        file_bytes,
    })
}

/// Проходит описатели тензоров: считает параметры и самый частый тип.
///
/// Данные тензоров не читаются — только их описания, а это десятки байтов на
/// каждый. Файл в четыре гигабайта разбирается за миллисекунды.
fn tensors(reader: &mut impl Read, count: u64) -> AppResult<(u64, &'static str)> {
    let mut parameters: u64 = 0;
    let mut by_type: HashMap<u32, u64> = HashMap::new();

    for _ in 0..count {
        let _name = string(reader)?;
        let dimensions = capped(u32(reader)? as u64, 8, "размерность тензора")?;
        let mut elements: u64 = 1;
        for _ in 0..dimensions {
            elements = elements.saturating_mul(u64(reader)?);
        }
        let kind = u32(reader)?;
        let _offset = u64(reader)?;

        parameters = parameters.saturating_add(elements);
        *by_type.entry(kind).or_default() += elements;
    }

    // Самый частый тип по числу чисел, а не по числу тензоров: мелких
    // тензоров в полной точности в модели всегда хватает, и по их количеству
    // квантованная модель выглядела бы как F32.
    let dominant = by_type
        .into_iter()
        .max_by_key(|(_, weight)| *weight)
        .map(|(kind, _)| tensor_type_name(kind))
        .unwrap_or("неизвестно");

    Ok((parameters, dominant))
}

// ---------------------------------------------------------------------------
// Значения заголовка
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Value {
    Number(f64),
    Text(String),
    // Читается, но пока не спрашивается ни одним полем: в заголовке булевыми
    // приходят признаки токенизатора вроде `add_bos_token`. Выбрасывать тип
    // нельзя — байт всё равно надо снять, иначе разбор собьётся с позиции.
    #[allow(dead_code)]
    Bool(bool),
    /// Содержимое массивов нам не нужно ни разу — важно лишь пройти его
    /// целиком, чтобы не сбиться с позиции. Токенизатор бывает на полмиллиона
    /// строк, и держать его в памяти незачем.
    Skipped,
}

impl Value {
    fn as_string(&self) -> Option<&str> {
        match self {
            Value::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }

    fn as_u32(&self) -> Option<u32> {
        match self {
            Value::Number(value) if *value >= 0.0 && *value <= u32::MAX as f64 => {
                Some(*value as u32)
            }
            _ => None,
        }
    }
}

fn value(reader: &mut (impl Read + Seek), depth: u32) -> AppResult<Value> {
    // Массив массивов форматом не запрещён; глубина ограничивается, чтобы
    // подделанный файл не увёл разбор в рекурсию.
    if depth > 2 {
        return Err(AppError::msg("Заголовок GGUF вложен слишком глубоко"));
    }

    let kind = u32(reader)?;
    Ok(match kind {
        0 => Value::Number(read_exact::<1>(reader)?[0] as f64),
        1 => Value::Number(read_exact::<1>(reader)?[0] as i8 as f64),
        2 => Value::Number(u16::from_le_bytes(read_exact(reader)?) as f64),
        3 => Value::Number(i16::from_le_bytes(read_exact(reader)?) as f64),
        4 => Value::Number(u32(reader)? as f64),
        5 => Value::Number(i32::from_le_bytes(read_exact(reader)?) as f64),
        6 => Value::Number(f32::from_le_bytes(read_exact(reader)?) as f64),
        7 => Value::Bool(read_exact::<1>(reader)?[0] != 0),
        8 => Value::Text(string(reader)?),
        9 => {
            let item = u32(reader)?;
            let length = capped(u64(reader)?, MAX_ITEMS, "длина массива")?;
            skip_array(reader, item, length, depth)?;
            Value::Skipped
        }
        10 => Value::Number(u64(reader)? as f64),
        11 => Value::Number(i64::from_le_bytes(read_exact(reader)?) as f64),
        12 => Value::Number(f64::from_le_bytes(read_exact(reader)?)),
        other => {
            return Err(AppError::msg(format!(
                "Неизвестный тип значения {other} в заголовке GGUF"
            )))
        }
    })
}

/// Пропускает массив, не собирая его в память.
///
/// У чисел размер известен заранее — можно перепрыгнуть весь массив одним
/// `seek`. У строк приходится идти по одной: длина у каждой своя.
fn skip_array(
    reader: &mut (impl Read + Seek),
    item: u32,
    length: u64,
    depth: u32,
) -> AppResult<()> {
    let width = match item {
        0 | 1 | 7 => 1u64,
        2 | 3 => 2,
        4 | 5 | 6 => 4,
        10 | 11 | 12 => 8,
        8 => {
            for _ in 0..length {
                string(reader)?;
            }
            return Ok(());
        }
        9 => {
            for _ in 0..length {
                value(reader, depth + 1)?;
            }
            return Ok(());
        }
        other => {
            return Err(AppError::msg(format!(
                "Неизвестный тип элемента массива {other} в заголовке GGUF"
            )))
        }
    };
    reader.seek(SeekFrom::Current((length * width) as i64))?;
    Ok(())
}

fn string(reader: &mut impl Read) -> AppResult<String> {
    let length = capped(u64(reader)?, MAX_STRING, "длина строки")?;
    let mut buffer = vec![0u8; length as usize];
    reader.read_exact(&mut buffer)?;
    // Именно `lossy`: в чужих файлах встречаются битые последовательности, и
    // ронять из-за них разбор всей модели не стоит.
    Ok(String::from_utf8_lossy(&buffer).into_owned())
}

fn read_exact<const N: usize>(reader: &mut impl Read) -> AppResult<[u8; N]> {
    let mut buffer = [0u8; N];
    reader.read_exact(&mut buffer)?;
    Ok(buffer)
}

fn u32(reader: &mut impl Read) -> AppResult<u32> {
    Ok(u32::from_le_bytes(read_exact(reader)?))
}

fn u64(reader: &mut impl Read) -> AppResult<u64> {
    Ok(u64::from_le_bytes(read_exact(reader)?))
}

fn capped(value: u64, limit: u64, what: &str) -> AppResult<u64> {
    if value > limit {
        return Err(AppError::msg(format!(
            "Заголовок GGUF повреждён: {what} — {value}, предел {limit}"
        )));
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// Имена типов
// ---------------------------------------------------------------------------

/// Тип тензора GGML — как его называет сам llama.cpp.
fn tensor_type_name(kind: u32) -> &'static str {
    match kind {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        6 => "Q5_0",
        7 => "Q5_1",
        8 => "Q8_0",
        9 => "Q8_1",
        10 => "Q2_K",
        11 => "Q3_K",
        12 => "Q4_K",
        13 => "Q5_K",
        14 => "Q6_K",
        15 => "Q8_K",
        16 => "IQ2_XXS",
        17 => "IQ2_XS",
        18 => "IQ3_XXS",
        19 => "IQ1_S",
        20 => "IQ4_NL",
        21 => "IQ3_S",
        22 => "IQ2_S",
        23 => "IQ4_XS",
        29 => "IQ1_M",
        30 => "BF16",
        _ => "неизвестно",
    }
}

/// `general.file_type` — то, что люди видят в имени файла: `Q4_K_M` и прочее.
///
/// Отличается от типа тензоров: внутри «Q4_K_M» часть слоёв лежит в Q6_K, и по
/// преобладающему типу получилось бы «Q4_K» — верно, но не то имя, которое
/// человек искал при загрузке.
fn file_type_name(kind: u32) -> Option<&'static str> {
    Some(match kind {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Собирает заголовок GGUF по частям — настоящая модель для этого не
    /// нужна, а данные тензоров разбор и не читает.
    struct Builder {
        bytes: Vec<u8>,
    }

    impl Builder {
        fn new(kv: u64, tensors: u64) -> Builder {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&MAGIC.to_le_bytes());
            bytes.extend_from_slice(&3u32.to_le_bytes());
            bytes.extend_from_slice(&tensors.to_le_bytes());
            bytes.extend_from_slice(&kv.to_le_bytes());
            Builder { bytes }
        }

        fn text(&mut self, value: &str) -> &mut Builder {
            self.bytes
                .extend_from_slice(&(value.len() as u64).to_le_bytes());
            self.bytes.extend_from_slice(value.as_bytes());
            self
        }

        fn string_field(&mut self, key: &str, value: &str) -> &mut Builder {
            self.text(key);
            self.bytes.extend_from_slice(&8u32.to_le_bytes());
            self.text(value)
        }

        fn number_field(&mut self, key: &str, value: u32) -> &mut Builder {
            self.text(key);
            self.bytes.extend_from_slice(&4u32.to_le_bytes());
            self.bytes.extend_from_slice(&value.to_le_bytes());
            self
        }

        /// Массив строк — так в настоящем файле лежит словарь токенизатора.
        fn string_array_field(&mut self, key: &str, values: &[&str]) -> &mut Builder {
            self.text(key);
            self.bytes.extend_from_slice(&9u32.to_le_bytes());
            self.bytes.extend_from_slice(&8u32.to_le_bytes());
            self.bytes
                .extend_from_slice(&(values.len() as u64).to_le_bytes());
            for value in values {
                self.text(value);
            }
            self
        }

        fn tensor(&mut self, name: &str, dims: &[u64], kind: u32) -> &mut Builder {
            self.text(name);
            self.bytes
                .extend_from_slice(&(dims.len() as u32).to_le_bytes());
            for dim in dims {
                self.bytes.extend_from_slice(&dim.to_le_bytes());
            }
            self.bytes.extend_from_slice(&kind.to_le_bytes());
            self.bytes.extend_from_slice(&0u64.to_le_bytes());
            self
        }

        fn write(&self, name: &str) -> std::path::PathBuf {
            let path = std::env::temp_dir().join(name);
            let mut file = File::create(&path).unwrap();
            file.write_all(&self.bytes).unwrap();
            path
        }
    }

    #[test]
    fn a_header_is_read_whole() {
        let mut builder = Builder::new(7, 2);
        builder
            .string_field("general.architecture", "llama")
            .string_field("general.name", "Тестовая модель")
            .number_field("llama.block_count", 32)
            .number_field("llama.embedding_length", 4096)
            .number_field("llama.attention.head_count", 32)
            .number_field("general.file_type", 15)
            // Словарь посреди заголовка — проверка, что массив пропускается
            // ровно и не сбивает позицию для описателей тензоров следом.
            .string_array_field("tokenizer.ggml.tokens", &["a", "bb", "ccc"])
            .tensor("token_embd.weight", &[4096, 32000], 12)
            .tensor("output_norm.weight", &[4096], 0);

        let path = builder.write("marinpdf-gguf-test.gguf");
        let summary = read(&path).expect("заголовок должен разобраться");
        std::fs::remove_file(&path).ok();

        assert_eq!(summary.architecture, "llama");
        assert_eq!(summary.name.as_deref(), Some("Тестовая модель"));
        assert_eq!(summary.block_count, 32);
        assert_eq!(summary.embedding_length, 4096);
        assert_eq!(summary.head_count, 32);
        // Не объявлено — значит группировки запросов нет, и берём общее число.
        assert_eq!(summary.head_count_kv, 32);
        assert_eq!(summary.quantization, "Q4_K_M");
        assert_eq!(summary.parameters, 4096 * 32000 + 4096);
    }

    #[test]
    fn a_foreign_file_is_refused_by_the_mark() {
        let path = std::env::temp_dir().join("marinpdf-gguf-not.gguf");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n and then some").unwrap();
        let error = read(&path).unwrap_err().to_string();
        std::fs::remove_file(&path).ok();
        assert!(error.contains("не файл GGUF"), "{error}");
    }

    #[test]
    fn a_lying_length_does_not_become_an_allocation() {
        // Длина строки в заголовке — восемь байтов из файла. Без потолка
        // испорченный заголовок просит выделить эксабайт.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes());
        bytes.extend_from_slice(&u64::MAX.to_le_bytes());

        let path = std::env::temp_dir().join("marinpdf-gguf-lying.gguf");
        std::fs::write(&path, &bytes).unwrap();
        let error = read(&path).unwrap_err().to_string();
        std::fs::remove_file(&path).ok();
        assert!(error.contains("повреждён"), "{error}");
    }

    #[test]
    fn memory_grows_with_the_layers() {
        let small = GgufSummary {
            architecture: "llama".into(),
            name: None,
            parameters: 1_000_000_000,
            quantization: "Q4_K_M".into(),
            block_count: 16,
            embedding_length: 2048,
            head_count: 16,
            head_count_kv: 16,
            context_length: 8192,
            file_bytes: 700 * 1024 * 1024,
        };
        let mut big = small.clone();
        big.block_count = 64;

        assert!(big.needs().ram > small.needs().ram);
        // Веса одни и те же, значит разница — ровно кэш ключей и значений.
        assert!(big.needs().ram - small.needs().ram > 0);
    }

    #[test]
    fn a_huge_declared_context_does_not_paint_the_model_red() {
        // Модель на 128 тысяч токенов при честном счёте по пределу потребовала
        // бы десятки гигабайт только под кэш. Так её никто не запускает.
        let model = GgufSummary {
            architecture: "qwen2".into(),
            name: None,
            parameters: 7_000_000_000,
            quantization: "Q4_K_M".into(),
            block_count: 28,
            embedding_length: 3584,
            head_count: 28,
            head_count_kv: 4,
            context_length: 131_072,
            file_bytes: 4_500_000_000,
        };
        let needs = model.needs();
        assert!(
            needs.ram < 6 * 1024 * 1024 * 1024,
            "оценка {} байт — считали по объявленному пределу контекста",
            needs.ram
        );
    }
}
