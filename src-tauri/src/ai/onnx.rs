//! Общая обвязка над `ort`: поднятие сессии и сверка контракта модели.
//!
//! Появилась, когда потребителей ONNX стало двое — перевод и поиск границ.
//! Пока он был один, обвязка жила внутри `nmt`; со вторым она разъехалась бы
//! на первой же правке, как это уже случалось с путём к папке моделей.
//!
//! ## Почему контракт сверяется, а не предполагается
//!
//! Файл модели попадает к нам двумя путями: скачанный каталогом и указанный
//! человеком вручную. Второй путь означает, что указать могут **что угодно** —
//! соседнюю модель, обрубок загрузки, переименованный архив.
//!
//! Но и первый не даёт гарантии. У DocCornerNet карточка модели называет вход
//! `image`, а в самом файле он называется `input` — строки `image` там нет
//! вовсе. Если бы имя было зашито в код, отказ пришёл бы в тот момент, когда
//! человек нажал «Найти границы», и выглядел бы как поломка сканера.
//!
//! Поэтому имена берутся у самой сессии, а формы проверяются до первого
//! запуска: непохожая модель обязана отлетать с внятным объяснением, а не
//! возвращать правдоподобные числа не о том.
//!
//! ## Где считаем
//!
//! Провайдеров исполнения два: процессор и DirectML — видеокарта через
//! DirectX 12. Выбор — не украшение, а вопрос «кому выгоднее»: наши модели
//! мелкие (DocCornerNet — 1,8 МБ, PP-OCR — до 8 МБ), и пересылка весов на
//! видеокарту и обратно съедает выигрыш целиком. Поэтому по умолчанию —
//! процессор, а на ускоритель уходят только крупные модели перевода (M2M100 —
//! 632 МБ, NLLB — 895 МБ), да и то лишь по «Авто».
//!
//! Провайдер DirectML необязателен: `DirectML.dll` может не оказаться,
//! драйвер может не встать, граф может не поддерживаться. Во всех этих
//! случаях считаем на процессоре, и человек об этом не узнаёт — он ничего
//! не просил про видеокарту. Причина отката уходит в журнал.

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::ValueType;

use super::ExecutionProvider;
use crate::error::{AppError, AppResult};

/// Вход или выход модели: имя, объявленная форма и тип элемента.
///
/// Размерность, которую модель оставила свободной, приходит как `-1`.
#[derive(Debug, Clone)]
pub struct Port {
    pub name: String,
    pub shape: Vec<i64>,
    /// Тип элемента, как его объявил сам файл: `Int64`, `Bool`, `Float32`…
    ///
    /// Нужен не для красоты: у `use_cache_branch` в одном экспорте это
    /// целое, в другом — булево, и подставить не то — значит получить отказ
    /// движка вместо перевода.
    pub dtype: String,
}

/// Порог, с которого модели выгодно считать на видеокарте.
///
/// Четверть гигабайта — это ровно многоязычные переводчики: кодировщик
/// M2M100 весит 287 МБ, NLLB — 419 МБ. Всё, что меньше (DocCornerNet —
/// 1,8 МБ, U-2-Net — 4,6 МБ, PP-DocLayout — 4,9 МБ, PP-OCR — до 8 МБ, пары
/// Opus-MT — около 80 МБ), на ускоритель не идёт: пересылка весов туда и
/// обратно съедает выигрыш целиком, а на документ таких моделей несколько.
const ACCELERATOR_MIN_BYTES: u64 = 256 * 1024 * 1024;

/// Стандартное обозначение оси партии в ONNX.
///
/// По обозначению, а не по имени: `AddFreeDimensionOverride` умеет только
/// имена и обозначения, и ни то, ни другое не придумаешь, не заглянув в файл
/// модели. Обозначение у оси партии одно на весь ONNX, а у модели, где его
/// нет, подстановка просто ничего не делает.
const BATCH_DENOTATION: &str = "batch_size";

/// Сколько входов ещё можно проверить пробным прогоном.
///
/// Больше — уже не «проверка», а запуск модели вхолостую: у декодера
/// перевода входов десятки (прошлое для каждого слоя), и строить их ради
/// проверки дороже, чем она стоит.
const MAX_PROBE_INPUTS: usize = 4;

/// Поднимает сессию для файла модели.
///
/// Провайдер выбирается по обстоятельствам: мелкие модели считаются на
/// процессоре, крупные — на видеокарте, если она есть и если человек не
/// запретил. Явный выбор человека сильнее любого правила.
pub fn session(path: &Path) -> AppResult<Session> {
    // Потоки ограничены сверху восемью намеренно: модели у нас мелкие, а на
    // машине с двумя десятками ядер накладные расходы на раздачу работы
    // съедают выигрыш целиком.
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);
    session_with(path, threads, ExecutionProvider::Auto)
}

/// Поднимает сессию с заданным числом потоков.
///
/// Число потоков — не украшение, а часть арифметики модели: у декодера
/// перевода работа на шаг — один токен, и раздача её восьми потокам обходится
/// дороже самой работы. Такие сессии поднимают с одним потоком.
///
/// Провайдер здесь всегда процессор, и это не умолчание, а решение: за шаг
/// декодера считается один токен, и на видеокарте такой счёт проигрывает
/// процессору в разы — там всё решает задержка запуска ядра, а не работа.
pub fn session_with_threads(path: &Path, threads: usize) -> AppResult<Session> {
    session_with(path, threads, ExecutionProvider::Cpu)
}

/// Поднимает сессию, считая модель указанным способом.
///
/// `provider` — пожелание, а не приказ. Провайдер DirectML может не
/// зарегистрироваться (нет `DirectML.dll`, нет драйвера, сборка ONNX
/// Runtime без него), а граф может оказаться несовместимым. Во всех этих
/// случаях считаем на процессоре: приложение обязано работать и без
/// видеокарты, а человек об откате знать не должен — он ничего не просил
/// про видеокарту. Причина уходит в журнал, где она и нужна.
pub fn session_with(
    path: &Path,
    threads: usize,
    provider: ExecutionProvider,
) -> AppResult<Session> {
    match resolve_provider(path, provider) {
        ExecutionProvider::Cpu => session_cpu(path, threads),
        ExecutionProvider::DirectMl => match session_directml(path, threads) {
            Ok(session) => Ok(session),
            Err(reason) => {
                log::warn!(
                    "DirectML для {} не годится ({reason}) — считаем на процессоре",
                    path.display()
                );
                session_cpu(path, threads)
            }
        },
        // «Авто» `resolve_provider` разрешает сама.
        ExecutionProvider::Auto => session_cpu(path, threads),
    }
}

/// Какой провайдер получится на деле.
fn resolve_provider(path: &Path, requested: ExecutionProvider) -> ExecutionProvider {
    match requested {
        // Явное «процессор» — решение человека, его не перебивают.
        ExecutionProvider::Cpu => ExecutionProvider::Cpu,
        ExecutionProvider::DirectMl => ExecutionProvider::DirectMl,
        ExecutionProvider::Auto => match super::settings().execution_provider {
            ExecutionProvider::Cpu => ExecutionProvider::Cpu,
            ExecutionProvider::DirectMl => ExecutionProvider::DirectMl,
            // «Авто» и «авто»: на видеокарту уходят только крупные модели.
            ExecutionProvider::Auto if worth_accelerator(path) => ExecutionProvider::DirectMl,
            ExecutionProvider::Auto => ExecutionProvider::Cpu,
        },
    }
}

/// Выгодно ли этой модели видеокарта.
fn worth_accelerator(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.len() >= ACCELERATOR_MIN_BYTES)
        .unwrap_or(false)
}

/// Сессия на процессоре — на всё, что умеет считать ONNX.
fn session_cpu(path: &Path, threads: usize) -> AppResult<Session> {
    // Цепочку `and_then` здесь не собрать: настройки построителя возвращают
    // свой тип ошибки (`Error<SessionBuilder>`), несовместимый с обычным
    // `ort::Error`. Поэтому шаги идут по одному.
    let describe = |message: String| {
        AppError::msg(format!(
            "Не удалось загрузить модель {}: {message}",
            path.display()
        ))
    };

    let builder = Session::builder(environment()?)
        .map_err(|e| describe(e.to_string()))?;
    let mut builder = builder
        .with_intra_threads(threads)
        .map_err(|e| describe(e.to_string()))?;
    builder
        .commit_from_file(path)
        .map_err(|e| describe(e.to_string()))
}

/// Сессия на видеокарте через DirectML.
///
/// Отказ здесь — не ошибка приложения, а повод считать на процессоре.
/// Поэтому он возвращается строкой, а не `AppError`: вызывающий решит сам,
/// и решит одинаково — посчитать на процессоре.
fn session_directml(path: &Path, threads: usize) -> Result<Session, String> {
    // Сборка ONNX Runtime может быть вовсе без DirectML: тогда провайдера
    // в ней нет, и спрашивать у неё бессмысленно.
    if ort::ep::directml::api().is_none() {
        return Err("в этой сборке ONNX Runtime нет DirectML".into());
    }

    let builder = Session::builder(environment().map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let builder = builder
        .with_intra_threads(threads)
        .map_err(|e| e.to_string())?;

    // `error_on_failure` — чтобы отказ провайдера дошёл до нас, а не был
    // проглотан внутри `ort`: молчаливый откат хорош для человека и плох
    // для разбора «почему так медленно».
    let dispatch = ort::ep::DirectML::default().build().error_on_failure();
    let builder = match builder.with_execution_providers([dispatch]) {
        Ok(builder) => builder,
        Err(error) => return Err(format!("провайдер не зарегистрировался: {error}")),
    };

    // Свободные оси. DirectML считает быстрее, когда размеры известны уже
    // при подъёме сессии, и для этого у него есть подстановка. Ось партии у
    // наших моделей всегда одна, а вот длина последовательности — нет: её
    // пришлось бы зафиксировать, а это изменило бы сам перевод.
    let mut builder = builder
        .with_dimension_override_by_denotation(BATCH_DENOTATION, 1)
        .unwrap_or_else(|error| {
            log::debug!("Ось партии у модели не переименована: {error}");
            error.recover()
        });

    let mut session = builder
        .commit_from_file(path)
        .map_err(|e| format!("сессия не поднялась: {e}"))?;
    probe(&mut session).map_err(|reason| format!("пробный прогон не удался: {reason}"))?;
    Ok(session)
}

/// Пробный прогон на нулях.
///
/// Нужен затем, что о несовместимом графе узнать иначе негде: при подъёме
/// сессии DirectML о таком графе не говорит ничего — несовместимый узел
/// просто остаётся на процессоре, а несовместимый целиком падает уже на
/// первом прогоне.
///
/// Проверяем не результат, а сам факт счёта: нули вместо данных для этого
/// годятся — модель посчитает мусор, но посчитает, и нам важно лишь, что
/// путь исполнения жив. Входы нечисловые проверку пропускают: строить ради
/// неё тензоры неизвестного типа дороже, чем она стоит.
fn probe(session: &mut Session) -> Result<(), String> {
    let ports = inputs(session);
    if ports.is_empty() || ports.len() > MAX_PROBE_INPUTS {
        return Ok(());
    }
    let mut values: Vec<(std::borrow::Cow<'static, str>, ort::session::SessionInputValue<'static>)> =
        Vec::with_capacity(ports.len());
    for port in &ports {
        let Some(tensor) = zeros(port) else {
            return Ok(());
        };
        values.push((std::borrow::Cow::Owned(port.name.clone()), tensor));
    }
    session.run(values).map(|_| ()).map_err(|e| e.to_string())
}

/// Нулевой тензор по объявленной форме входа.
///
/// `None` — если тип входа нечисловой: такой пробой пропускается целиком.
fn zeros(port: &Port) -> Option<ort::session::SessionInputValue<'static>> {
    // Свободная ось в пробе — единица: настоящие размеры придут при первом
    // настоящем прогоне, а для проверки «жив ли путь» хватит и единицы.
    let shape: Vec<i64> = port
        .shape
        .iter()
        .map(|dimension| if *dimension < 0 { 1 } else { *dimension })
        .collect();
    let count: usize = shape.iter().map(|dimension| *dimension as usize).product();

    let tensor = match port.dtype.as_str() {
        "Float32" => ort::value::Tensor::from_array((shape, vec![0f32; count]))
            .ok()
            .map(|tensor| tensor.upcast()),
        "Int64" => ort::value::Tensor::from_array((shape, vec![0i64; count]))
            .ok()
            .map(|tensor| tensor.upcast()),
        "Int32" => ort::value::Tensor::from_array((shape, vec![0i32; count]))
            .ok()
            .map(|tensor| tensor.upcast()),
        _ => None,
    }?;
    Some(ort::session::SessionInputValue::from(tensor))
}

/// Среда ONNX Runtime — одна на процесс.
///
/// `ort` требует среду при создании сессии: в ней живёт состояние движка,
/// и сессия берёт его оттуда. Среда — обёртка над общим состоянием, поэтому
/// на каждую модель её не заводят: одна на процесс хватает, а лишние копии
/// счётчиков движка никому не нужны.
fn environment() -> AppResult<&'static Environment> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    let built = ENVIRONMENT.get_or_init(|| {
        ort::init()
            .build()
            .map_err(|e| format!("Не удалось поднять среду ONNX Runtime: {e}"))
    });
    match built {
        Ok(environment) => Ok(environment),
        Err(message) => Err(AppError::msg(message.clone())),
    }
}

/// Входы модели — имена и формы, как их объявил сам файл.
pub fn inputs(session: &Session) -> Vec<Port> {
    session.inputs().iter().map(port).collect()
}

/// Выходы модели.
pub fn outputs(session: &Session) -> Vec<Port> {
    session.outputs().iter().map(port).collect()
}

fn port(outlet: &ort::value::Outlet) -> Port {
    let (shape, dtype) = match outlet.dtype() {
        ValueType::Tensor { shape, ty, .. } => (shape.to_vec(), format!("{ty:?}")),
        // Не тензор — это уже не наш случай, но и падать тут не за что:
        // несовпадение формы поймает проверка, а сообщение она составит
        // понятнее, чем паника.
        _ => (Vec::new(), String::new()),
    };
    Port {
        name: outlet.name().to_string(),
        shape,
        dtype,
    }
}

/// Единственный вход модели.
///
/// Именно «единственный», а не «первый»: модель с двумя входами — это другая
/// модель, и подставлять ей картинку в первый попавшийся вход значит получить
/// правдоподобный мусор вместо отказа.
pub fn single_input(session: &Session, model: &str) -> AppResult<Port> {
    let mut found = inputs(session);
    if found.len() != 1 {
        return Err(AppError::msg(format!(
            "{model}: у модели {} входов вместо одного — это не та модель.",
            found.len()
        )));
    }
    Ok(found.remove(0))
}

/// Ищет выход по имени.
pub fn output(session: &Session, name: &str) -> Option<Port> {
    outputs(session).into_iter().find(|port| port.name == name)
}

/// Сверяет форму с ожидаемой. `-1` в образце означает «любая».
pub fn expect_shape(port: &Port, expected: &[i64], model: &str) -> AppResult<()> {
    let fits = port.shape.len() == expected.len()
        && port
            .shape
            .iter()
            .zip(expected)
            // Свободную размерность модели принимаем всегда: `-1` с её
            // стороны означает «подставь сколько нужно», и спорить с этим
            // нечем.
            .all(|(actual, want)| *want < 0 || *actual < 0 || actual == want);

    if fits {
        return Ok(());
    }

    Err(AppError::msg(format!(
        "{model}: у «{}» форма {:?}, а ожидалась {:?}. Похоже, это другая модель.",
        port.name, port.shape, expected
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Мини-модель, собранная прямо здесь -------------------------------
    //
    // Файла ONNX в проекте нет, а проверять сессию без модели нечем. Модель
    // собирается побайтно: protobuf — это просто поля с номерами, и для
    // «Identity с одним входом» этого достаточно.

    fn varint(mut value: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn tag(out: &mut Vec<u8>, number: u32, wire: u32) {
        varint(((number as u64) << 3) | wire as u64, out);
    }

    fn bytes_field(out: &mut Vec<u8>, number: u32, value: &[u8]) {
        tag(out, number, 2);
        varint(value.len() as u64, out);
        out.extend_from_slice(value);
    }

    fn varint_field(out: &mut Vec<u8>, number: u32, value: u64) {
        tag(out, number, 0);
        varint(value, out);
    }

    /// Ось формы: `None` — значение оси, `Some` — её имя.
    fn dimension(value: Option<i64>, name: Option<&str>) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some(value) = value {
            varint_field(&mut out, 1, value as u64);
        }
        if let Some(name) = name {
            bytes_field(&mut out, 2, name.as_bytes());
        }
        out
    }

    /// Тип тензора: float32 заданной формы.
    fn tensor_type(shape: Vec<Vec<u8>>) -> Vec<u8> {
        let mut dims = Vec::new();
        for dim in shape {
            bytes_field(&mut dims, 1, &dim);
        }
        let mut tensor = Vec::new();
        varint_field(&mut tensor, 1, 1); // FLOAT
        bytes_field(&mut tensor, 2, &dims);
        let mut ty = Vec::new();
        bytes_field(&mut ty, 1, &tensor);
        ty
    }

    fn value_info(name: &str, ty: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        bytes_field(&mut out, 1, name.as_bytes());
        bytes_field(&mut out, 2, ty);
        out
    }

    /// Модель с одним входом `x` формы `[batch, 3]`, где `batch` — свободная
    /// ось, и выходом `y` той же формы.
    fn tiny_model() -> Vec<u8> {
        let ty = tensor_type(vec![dimension(None, Some("batch")), dimension(Some(3), None)]);

        let mut node = Vec::new();
        bytes_field(&mut node, 1, b"x");
        bytes_field(&mut node, 2, b"y");
        bytes_field(&mut node, 3, b"id");
        bytes_field(&mut node, 4, b"Identity");

        let mut graph = Vec::new();
        bytes_field(&mut graph, 1, &node);
        bytes_field(&mut graph, 2, b"g");
        bytes_field(&mut graph, 11, &value_info("x", &ty));
        bytes_field(&mut graph, 12, &value_info("y", &ty));

        let mut opset = Vec::new();
        bytes_field(&mut opset, 1, b"");
        varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        varint_field(&mut model, 1, 8); // версия IR
        bytes_field(&mut model, 7, &graph);
        bytes_field(&mut model, 8, &opset);
        model
    }

    fn model_file(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("marinpdf-onnx-{name}.onnx"));
        std::fs::write(&path, tiny_model()).unwrap();
        path
    }

    #[test]
    fn a_session_comes_up_on_the_processor() {
        let path = model_file("cpu");
        let session = session_with(&path, 1, ExecutionProvider::Cpu).expect("сессия поднялась");
        let ports = inputs(&session);
        assert_eq!(ports.len(), 1);
        assert_eq!(ports[0].name, "x");
        // Свободная ось остаётся свободной: подстановка — дело провайдера,
        // а не самого файла модели.
        assert_eq!(ports[0].shape, vec![-1, 3]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn the_accelerator_never_breaks_the_model() {
        // Провайдера DirectML на машине может не оказаться — и не надо:
        // проверка в том, что сессия поднимается в любом случае, хоть на
        // видеокарте, хоть на процессоре.
        let path = model_file("dml");
        let session = session_with(&path, 1, ExecutionProvider::DirectMl)
            .expect("сессия поднялась — на видеокарте или на процессоре");
        assert_eq!(inputs(&session)[0].name, "x");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_missing_model_is_an_error_and_not_a_panic() {
        let path = std::env::temp_dir().join("marinpdf-onnx-нет-такой.onnx");
        let error = session_with(&path, 1, ExecutionProvider::DirectMl)
            .unwrap_err()
            .to_string();
        assert!(error.contains("Не удалось загрузить модель"), "{error}");
    }

    #[test]
    fn a_free_axis_can_be_pinned_by_name() {
        // Подстановка — ровно то, о чём предупреждает DirectML: ось партии
        // у модели свободная, и без подстановки провайдер считает вслепую.
        let path = model_file("override");
        let builder = Session::builder(environment().unwrap()).unwrap();
        let mut builder = builder.with_dimension_override("batch", 1).unwrap();
        let session = builder.commit_from_file(&path).unwrap();
        assert_eq!(inputs(&session)[0].shape, vec![1, 3]);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_small_model_stays_on_the_processor() {
        // Правило «авто»: на ускоритель идут только крупные модели. Мелкая
        // на процессоре — это не уступка, а штатный режим.
        assert!(!worth_accelerator(std::path::Path::new("marinpdf-мелкая.onnx")));
    }
}
