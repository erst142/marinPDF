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

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::ValueType;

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

/// Поднимает сессию для файла модели.
pub fn session(path: &Path) -> AppResult<Session> {
    // Потоки ограничены сверху восемью намеренно: модели у нас мелкие, а на
    // машине с двумя десятками ядер накладные расходы на раздачу работы
    // съедают выигрыш целиком.
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);
    session_with_threads(path, threads)
}

/// Поднимает сессию с заданным числом потоков.
///
/// Число потоков — не украшение, а часть арифметики модели: у декодера
/// перевода работа на шаг — один токен, и раздача её восьми потокам обходится
/// дороже самой работы. Такие сессии поднимают с одним потоком.
pub fn session_with_threads(path: &Path, threads: usize) -> AppResult<Session> {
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
