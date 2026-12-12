//! Поиск границ листа на снимке.
//!
//! ## Как это работает
//!
//! Задача — найти на фотографии четыре угла страницы. Разложение на шаги:
//!
//! 1. **Уменьшение.** Границы листа — крупная структура, и искать её на снимке
//!    в 12 мегапикселей бессмысленно: та же линия найдётся на копии в 800
//!    пикселей, только в двадцать раз быстрее. Заодно исчезает зернистость.
//! 2. **Размытие.** Текстура стола, волокна бумаги и шум матрицы дают ложные
//!    края; лёгкое размытие их убирает, а границу листа — нет, она контрастнее.
//! 3. **Детектор Кэнни.** Даёт тонкие связные контуры вместо жирных пятен.
//! 4. **Расширение.** Края почти всегда рвутся там, где лист сливается с фоном.
//!    Морфологическое расширение сшивает разрывы, иначе контур страницы
//!    развалится на четыре отдельных отрезка.
//! 5. **Поиск контуров и упрощение.** Каждый контур упрощается алгоритмом
//!    Рамера — Дугласа — Пекера. Контур настоящего листа сводится ровно к
//!    четырём вершинам; всё остальное отсеивается.
//! 6. **Отбор.** Из кандидатов берём самый крупный выпуклый четырёхугольник,
//!    занимающий заметную долю кадра.
//!
//! Если ничего не нашлось, честно возвращаем рамку во весь кадр и сообщаем об
//! этом: пусть пользователь поправит углы мышью, а не гадает, почему обрезалось
//! не то. Автоматика здесь помогает, но последнее слово за человеком.
//!
//! ## Белое на белом
//!
//! Белый лист на светлом столе отличается от него на десяток-другой уровней
//! яркости. После размытия внутри Кэнни такой перепад не проходит порог, и в
//! карте краёв от листа остаётся только текст. Поэтому, когда первый заход не
//! нашёл ничего достойного, идёт второй — по двум усиленным каналам
//! ([`faint_channels`]):
//!
//! * **выровненная яркость.** Гистограмма выравнивается: у стола и листа по
//!   огромной доле пикселей, и выравнивание разносит их по шкале далеко —
//!   десяток уровней становится сотней. Текста мало, его сжимает. Перед
//!   выравниванием снимок размывается, иначе шум стола разнесло бы так же;
//! * **отличие от фона по цвету.** Цвет фона берётся медианой по краю кадра,
//!   и каждый пиксель получает расстояние до него. Бумага почти всегда
//!   нейтральна, а стол — дерево, ткань, пластик — хоть немного окрашен:
//!   лист, равный столу по яркости, отличается от него оттенком.
//!
//! Кандидаты второго захода — те же контуры и прямые плюс сам лист как пятно
//! (порог Оцу по каналу), и отбор у них тот же, с той же оценкой и тем же
//! проходным баллом. Первый заход второй не трогает: на контрастном фоне
//! ответ остаётся прежним, до пикселя.

use image::{DynamicImage, GrayImage, RgbImage};
use imageproc::contours::find_contours;
use serde::Serialize;

use super::geometry::{downscale_gray, Point, Quad};
use crate::ai::catalog::CatalogEntry;
use crate::ai::contract::Contract;

/// Сторона уменьшенной копии, на которой ищем границы.
const WORKING_SIZE: u32 = 800;
/// Минимальная доля кадра, которую должен занимать лист.
const MIN_AREA_RATIO: f32 = 0.12;

/// Кто поставил рамку.
///
/// Поле не для красоты. До него «нашла математика по краю листа» и «обвела
/// тёмное пятно, потому что листа не видно» выглядели снаружи одинаково:
/// `detected: true` и приписка в `note`, которую интерфейс мог и не показать.
/// Когда рамка оказывается неверной, первым делом нужно знать, **кто**
/// ошибся, — иначе чинят не то место.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoundarySource {
    /// Края листа, найденные контурами и прямыми.
    Algorithmic,
    /// Нейросеть.
    Neural,
    /// Запасной путь: обвели то, что отличается от фона.
    ContentFallback,
    /// Не нашли ничего, рамка равна кадру.
    FullFrame,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundaryResult {
    /// Найденные (или предполагаемые) углы в координатах исходного снимка.
    pub quad: Quad,
    /// Границы найдены автоматически, а не подставлены рамкой кадра.
    pub detected: bool,
    /// Доля кадра, занятая листом, 0…1.
    pub area_ratio: f32,
    /// Насколько мы уверены в этой рамке, 0…1.
    ///
    /// У математики это оценка кандидата (см. [`score`]), у сети — её
    /// собственная вероятность «документ в кадре есть». Величины разной
    /// природы, и сравнивать их между собой нельзя; сравнивать с порогом
    /// своего движка — можно, для того поле и заведено.
    pub score: f32,
    /// Кто поставил рамку.
    pub source: BoundarySource,
    /// Пояснение для интерфейса, когда автоматика не справилась.
    pub note: Option<String>,
}

/// Чем искать границы.
///
/// Выбор за человеком: на контрастном фоне математика точнее и быстрее сети,
/// а на белом листе поверх белого стола она бессильна по самой постановке
/// задачи — там нечего и искать, кроме содержимого.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DetectMode {
    /// Сеть, а когда она не уверена или модели нет — математика.
    #[default]
    Auto,
    /// Только математика, без сети.
    BasicOnly,
    /// Только сеть.
    AiOnly,
}

/// Ниже этой оценки кандидат считается выдумкой, а не листом.
///
/// Порог подобран по синтетическим и настоящим снимкам: у настоящего листа
/// даже на пёстром фоне оценка держится выше 0,5, а у случайного
/// четырёхугольника, собранного по краям текстового блока, редко превышает
/// 0,35.
const MIN_SCORE: f32 = 0.45;

/// Ищет четыре угла листа.
///
/// Кандидаты собираются двумя независимыми способами и **оцениваются**, а не
/// сравниваются по площади. Прежняя версия брала самый крупный выпуклый
/// четырёхугольник, и это был систематический промах: детектор Кэнни на
/// документе усиливает текст и слабо проявляет край листа (наблюдение из
/// разбора Dropbox про их сканер), поэтому «самый крупный» регулярно
/// оказывался рамкой вокруг текстового блока или куском стола.
pub fn detect_boundaries(image: &DynamicImage) -> BoundaryResult {
    let working = working_of(image);
    let candidates = algorithmic_candidates(image, &working);
    finish_pick(choose(&candidates, &working, image), image, &working)
}

/// Всё, что нужно для оценки кандидатов: уменьшенная копия, её края, окно
/// поиска края и множитель обратного пересчёта в координаты исходника.
struct Working {
    /// Уменьшенная копия в оттенках серого.
    gray: GrayImage,
    /// Карта краёв уменьшенной копии.
    edges: GrayImage,
    /// Радиус окна поиска края, в пикселях уменьшенной копии.
    radius: i32,
    /// Во сколько раз копия меньше исходника.
    scale: f32,
}

/// Готовит уменьшенную копию и всё, что считается по ней.
fn working_of(image: &DynamicImage) -> Working {
    let gray = downscale_gray(&image.to_luma8(), WORKING_SIZE);
    // Коэффициент обратного пересчёта в координаты исходника.
    let scale = image.width() as f32 / gray.width().max(1) as f32;
    let edges = edge_map(&gray);
    // Окно поиска края соразмерно разрешению снимка.
    let radius = edge_radius(scale);
    Working {
        gray,
        edges,
        radius,
        scale,
    }
}

/// Рамка-кандидат: углы и две оценки.
#[derive(Clone)]
struct Candidate {
    /// Углы в координатах уменьшенной копии.
    quad: Quad,
    /// Общая оценка: одна мера для всех движков — насколько рамка лежит на
    /// настоящем краю листа.
    score: f32,
    /// Уверенность движка в своей рамке: у сети — её собственная вероятность,
    /// у математики — её оценка кандидата.
    confidence: f32,
    /// Кто предложил рамку.
    source: BoundarySource,
}

/// Кандидаты математики: контуры, прямые Хафа и запасной путь по содержимому.
fn algorithmic_candidates(image: &DynamicImage, working: &Working) -> Vec<Candidate> {
    let area = (working.gray.width() * working.gray.height()) as f32;
    let mut quads = find_quads(&working.gray);
    quads.extend(hough_quads(&working.gray, &working.edges));

    let mut candidates: Vec<Candidate> = quads
        .into_iter()
        .filter(|quad| quad.is_convex() && is_plausible_sheet(quad))
        .filter(|quad| quad.area() / area.max(1.0) >= MIN_AREA_RATIO)
        .map(|quad| {
            let value = score(&quad, &working.edges, &working.gray, working.radius);
            Candidate {
                confidence: value,
                score: value,
                quad,
                source: BoundarySource::Algorithmic,
            }
        })
        .filter(|candidate| candidate.score >= MIN_SCORE)
        .collect();

    // Второй заход — когда первый не справился или справился сомнительно.
    //
    // «Не справился» — это не только «никого выше проходного балла». На белом
    // столе край листа слаб, а края строк текста сильны, и рамка вокруг
    // текстового блока набирает проходной балл сама. Узнать её можно по
    // перепаду: у блока текста внутри **темнее**, чем снаружи, — снаружи поле
    // листа. Такой победитель, как и победитель с невысокой оценкой, второй
    // заход не отменяет, а лишь соревнуется с ним: побеждает большая оценка.
    let doubtful = match candidates
        .iter()
        .max_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal))
    {
        None => true,
        Some(best) => {
            best.score < CONFIDENT_SCORE
                || border_delta(&best.quad, &working.gray).is_none_or(|delta| delta < 0.0)
        }
    };
    if doubtful {
        if let Some((value, quad)) = faint_sheet(image, &working.gray, working.radius) {
            if quad.area() / area.max(1.0) >= MIN_AREA_RATIO {
                let candidate = Candidate {
                    confidence: value,
                    score: value,
                    quad,
                    source: BoundarySource::Algorithmic,
                };
                // Сравниваем собственные меры движков, а не общую.
                //
                // У усиленных каналов своя калибровка, и для слабого края
                // она честнее общей меры: общая мера занижает слабый край
                // намеренно (опора на края там мала), и рамка листа на
                // белом столе проиграла бы рамке вокруг текста, у которой
                // края настоящие, хоть и не те.
                if candidates
                    .iter()
                    .all(|existing| candidate.confidence > existing.confidence)
                {
                    candidates.push(candidate);
                }
            }
        }
    }

    // Подгонка сторон под настоящий край — до оценки, чтобы рамки сравнивались
    // уже уточнёнными.
    candidates
        .into_iter()
        .map(|mut candidate| {
            candidate.quad = refine_in(&working.gray, &candidate.quad);
            candidate.score = score(&candidate.quad, &working.edges, &working.gray, working.radius);
            candidate
        })
        .collect()
}

/// Рамки, предложенные сетями: все скачанные модели, а не только первая.
///
/// Вторая модель — не голосование, а ещё один претендент: регрессия углов
/// отвечает «где четыре угла», маска — «какие пиксели лист», и на разных
/// снимках лучше отвечает та или другая.
fn neural_candidates(image: &DynamicImage, working: &Working) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for entry in super::neural::installed_models() {
        let attempt = match &entry.contract {
            Contract::CornerRegression(_) => corner_boundaries(&entry, image, AUTO_NEURAL_CONFIDENCE),
            Contract::DocumentMask(_) => mask_boundaries(&entry, image),
            _ => continue,
        };
        let Ok(found) = attempt else { continue };
        // Рамка сети пришла в координатах исходника — переводим в уменьшенную
        // копию, где считается общая мера.
        let quad = found.quad.scaled(1.0 / working.scale);
        candidates.push(Candidate {
            score: score(&quad, &working.edges, &working.gray, working.radius),
            confidence: found.score,
            quad,
            source: BoundarySource::Neural,
        });
    }
    candidates
}

/// Запас, при котором рамки считаются равными.
///
/// Меньше этого различия общая мера — шум: обе рамки лежат на краю, и разница
/// в доли процента ничего не значит. Тогда решает проверка распознаванием.
const ENSEMBLE_MARGIN: f32 = 0.08;

/// Победитель ансамбля.
///
/// Сеть по умолчанию: замер на публичных наборах показал, что рамку сети
/// угадывают чаще математики (57 % против 37 % в прежнем «авто»), и это не
/// случайность: на белом столе край листа не виден вовсе, и математика
/// обводит текстовый блок, а сеть смотрит на страницу целиком.
///
/// Математика выигрывает в двух случаях. Первый — её рамка **заметно** лучше
/// по общей мере: мера одна для обоих движков, и рамка, лежащая на видимом
/// краю, честнее рамки, выведенной по содержимому. Второй — рамки равны, и
/// проверка распознаванием нашла внутри больше текста.
fn choose(
    candidates: &[Candidate],
    working: &Working,
    image: &DynamicImage,
) -> Option<Candidate> {
    // Лучший кандидат математики — по её собственной мере: внутри своего
    // движка решает именно она (см. [`algorithmic_candidates`]).
    //
    // Общая мера для белого листа на белом столе занижена намеренно: край
    // там слаб, и опора на края мала. Своя мера усиленных каналов этот
    // случай учла.
    let math = candidates
        .iter()
        .filter(|candidate| candidate.source == BoundarySource::Algorithmic)
        .max_by(|a, b| {
            a.confidence
                .partial_cmp(&b.confidence)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    // Лучший кандидат сети — по общей мере: собственная оценка сети
    // (вероятность «документ в кадре есть») с общей несравнима.
    let neural = candidates
        .iter()
        .filter(|candidate| candidate.source == BoundarySource::Neural)
        .max_by(|a, b| {
            a.score
                .partial_cmp(&b.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

    let Some(math) = math else {
        return neural.cloned();
    };
    let Some(neural) = neural else {
        // Сети нет: остаётся математика, и её кандидат уже выбран по её же
        // собственной мере.
        return Some(math.clone());
    };
    // Математика выигрывает, только если её рамка заметно лучше по общей мере
    // и при этом не обводит тёмный блок: внутри такой рамки темнее, чем
    // снаружи, — это признак рамки вокруг текста, а не листа.
    if math.score > neural.score + ENSEMBLE_MARGIN
        && !wraps_a_dark_block(&math.quad, &working.gray)
    {
        return Some(math.clone());
    }
    // Рамки близки — решает проверка распознаванием.
    if math.score + ENSEMBLE_MARGIN >= neural.score {
        if let Some(winner) = verify_with_ocr(image, &[math, neural]) {
            return Some(winner);
        }
    }
    Some(neural.clone())
}

/// Обводит ли рамка тёмный блок, а не лист.
///
/// Внутри такой рамки темнее, чем снаружи: текст на бумаге даёт именно такой
/// перепад, и выглядит он как настоящий край — пока не посмотришь, что
/// внутри темнее, а не светлее.
fn wraps_a_dark_block(quad: &Quad, gray: &GrayImage) -> bool {
    border_delta(quad, gray).is_some_and(|delta| delta < 0.0)
}

/// Проверка рамок распознаванием: где внутри больше текста, там и лист.
///
/// Работает, только если скачан детектор строк PP-OCR: без него проверить
/// нечем, и проверка молча пропускается.
fn verify_with_ocr(image: &DynamicImage, candidates: &[&Candidate]) -> Option<Candidate> {
    if !crate::ai::enabled() {
        return None;
    }
    let mut best: Option<(usize, Candidate)> = None;
    for candidate in candidates {
        let Some(lines) = text_lines_inside(image, &candidate.quad) else {
            continue;
        };
        if best.as_ref().is_none_or(|(count, _)| lines > *count) {
            best = Some((lines, (*candidate).clone()));
        }
    }
    best.map(|(_, candidate)| candidate)
}

/// Сколько строк текста распознаватель видит внутри рамки.
fn text_lines_inside(image: &DynamicImage, quad: &Quad) -> Option<usize> {
    let crop = super::geometry::perspective_correct(image, *quad, None).ok()?;
    crate::ppocr::count_lines(&crop)
}

/// Собирает ответ по выбранной рамке; при вырожденной — запасной путь.
fn finish_pick(
    winner: Option<Candidate>,
    image: &DynamicImage,
    working: &Working,
) -> BoundaryResult {
    let area = (working.gray.width() * working.gray.height()) as f32;
    let Some(winner) = winner else {
        return content_fallback(image, working);
    };
    let ratio = winner.quad.area() / area.max(1.0);
    if ratio < MIN_AREA_RATIO {
        return content_fallback(image, working);
    }
    BoundaryResult {
        quad: winner.quad.scaled(working.scale),
        detected: true,
        area_ratio: ratio,
        score: winner.confidence,
        source: winner.source,
        note: None,
    }
}

/// Запасной путь: обводим всё, что отличается от фона по краям.
fn content_fallback(image: &DynamicImage, working: &Working) -> BoundaryResult {
    let area = (working.gray.width() * working.gray.height()) as f32;
    if let Some(quad) = content_bounds(&working.gray) {
        let ratio = quad.area() / area.max(1.0);
        if ratio >= MIN_AREA_RATIO {
            return BoundaryResult {
                quad: quad.scaled(working.scale),
                detected: true,
                area_ratio: ratio,
                // Оценку считаем и здесь, хотя рамка пришла не из отбора.
                // Она заведомо ниже проходной — иначе кандидат победил бы
                // сам, — и режим «Умный» должен видеть именно её, а не
                // круглый ноль: ноль означал бы «не нашли ничего», а мы
                // нашли, просто не край листа.
                score: score(&quad, &working.edges, &working.gray, working.radius),
                source: BoundarySource::ContentFallback,
                note: Some(
                    "Углы найдены по содержимому, а не по краю листа — проверьте рамку.".into(),
                ),
            };
        }
    }

    BoundaryResult {
        quad: Quad::full_frame(image.width(), image.height()),
        detected: false,
        area_ratio: 1.0,
        score: 0.0,
        source: BoundarySource::FullFrame,
        note: Some(
            "Границы листа определить не удалось. Расположите документ на контрастном фоне целиком в кадре или поправьте углы вручную.".into(),
        ),
    }
}

/// Ниже этой уверенности «только ИИ» ответу сети не верит.
///
/// Величина не родственна [`MIN_SCORE`]: та — сумма пяти признаков рамки, а
/// эта — вероятность «документ в кадре вообще есть», которую сеть считает
/// сама. Порог невысок намеренно: человек выбрал сеть сам, и спорить с ней
/// нечем — математику в этом режиме не спрашивают.
const MIN_NEURAL_CONFIDENCE: f32 = 0.5;

/// Ищет границы листа выбранным способом.
///
/// Точка входа для всех, кроме тестов самой математики. [`detect_boundaries`]
/// — это **только** алгоритмический движок, и вызывать его напрямую значит
/// молча проигнорировать то, что человек выбрал в настройках.
pub fn detect(image: &DynamicImage, mode: DetectMode) -> BoundaryResult {
    detect_with(image, mode, crate::ai::enabled())
}

/// То же, но с заданным состоянием мастер-выключателя.
///
/// Отдельная функция — чтобы правило «ИИ выключен» можно было проверить, не
/// трогая настройку: тесты идут параллельно, и запрет, оставленный на
/// чужой тест, сломал бы и его.
pub fn detect_with(image: &DynamicImage, mode: DetectMode, ai_on: bool) -> BoundaryResult {
    // Мастер-выключатель ИИ: сеть не запускается вовсе. «Авто» и «только
    // обычный» дают один и тот же ответ, а «только ИИ» объясняет, почему
    // рамки не будет, — иначе человек решил бы, что сломался сканер.
    if !ai_on {
        return match mode {
            DetectMode::AiOnly => BoundaryResult {
                note: Some(
                    "ИИ выключен в настройках — рамку ищет обычный разбор кадра.".into(),
                ),
                ..full_frame_of(image)
            },
            DetectMode::Auto | DetectMode::BasicOnly => detect_boundaries(image),
        };
    }

    match mode {
        DetectMode::BasicOnly => detect_boundaries(image),

        // Отказ здесь возвращается рамкой с пояснением, а не ошибкой:
        // ошибка оборвала бы весь разбор снимка, и человек не увидел бы даже
        // предпросмотра — за компанию с моделью пропал бы и сам лист.
        DetectMode::AiOnly => match neural_boundaries(image, MIN_NEURAL_CONFIDENCE) {
            Ok(result) => result,
            Err(message) => BoundaryResult {
                note: Some(message),
                ..full_frame_of(image)
            },
        },

        // Ансамбль: математика и сеть спорят за рамку по общей мере.
        //
        // Раньше здесь было «сеть первой, математика — запасной путь», и замер
        // на публичных наборах тому и учил: «Авто» был верен в 37 % кадров,
        // одна сеть — в 57 %, при ошибке угла вшестеро меньшей и времени в
        // тридцать раз короче. Причина не в сети, а в математике: на белом
        // столе край листа не виден вовсе, и она обводит текстовый блок.
        //
        // Но «сеть всегда» — тоже неправда: там, где край виден, рамку
        // точнее ставит математика. Поэтому рамки сравниваются **общей**
        // мерой, одинаковой для обоих движков, а спорные случаи решает
        // проверка распознаванием: где внутри больше текста, там лист.
        DetectMode::Auto => ensemble(image),
    }
}

/// Ансамбль движков: математика и сеть спорят за рамку.
///
/// Собираются рамки обоих движков и сравниваются **общей** мерой — насколько
/// рамка лежит на настоящем краю листа. Собственные оценки движков несравнимы:
/// у сети это вероятность «документ в кадре есть», у математики — сумма
/// признаков рамки, и величины разной природы.
///
/// Модели нет или человек запретил локальные нейросети — остаётся одна
/// математика, и «авто» работает как «только обычный».
fn ensemble(image: &DynamicImage) -> BoundaryResult {
    let working = working_of(image);
    let mut candidates = algorithmic_candidates(image, &working);
    if crate::ai::enabled() {
        candidates.extend(neural_candidates(image, &working));
    }
    finish_pick(choose(&candidates, &working, image), image, &working)
}

/// Ниже этой уверенности «авто» сети не верит и спрашивает математику.
///
/// Подобран по замеру (`tests/boundary_corpus.rs`), а не на глаз. Выше 0,5
/// уверенность почти ничего не различает: сеть отвечает 0,999 и там, где
/// права, и там, где нет. А между 0,1 и 0,5 её рамка оказалась точнее
/// математики в тринадцати кадрах из четырнадцати — на обоих наборах, — и
/// поднятый до 0,5 порог отдавал эти кадры движку похуже. Ниже 0,1 на
/// независимом наборе (Mendeley) чаще права уже математика.
///
/// Порог «только ИИ» ([`MIN_NEURAL_CONFIDENCE`]) остаётся прежним: там
/// отказ сети — это рамка во весь кадр, а не другой движок.
const AUTO_NEURAL_CONFIDENCE: f32 = 0.1;

/// Рамка во весь кадр — то, с чего начинается «не нашли ничего».
fn full_frame_of(image: &DynamicImage) -> BoundaryResult {
    BoundaryResult {
        quad: Quad::full_frame(image.width(), image.height()),
        detected: false,
        area_ratio: 1.0,
        score: 0.0,
        source: BoundarySource::FullFrame,
        note: None,
    }
}

/// Спрашивает сети. В `Err` — человекочитаемая причина, по которой не вышло.
///
/// Скачанных моделей может быть несколько, и отвечают они на разные вопросы
/// (см. [`super::neural`]). Идём по ним в порядке каталога, рекомендованные
/// первыми, и берём первый правдоподобный ответ: вторая модель — это не
/// голосование, а запасной путь для случая, где первая не видит листа.
///
/// `min_confidence` — порог уверенности регрессии углов: у «только ИИ» и у
/// «авто» он свой. У маски листа своя мера, совпадение рамки с маской, и
/// порог у неё один.
fn neural_boundaries(image: &DynamicImage, min_confidence: f32) -> Result<BoundaryResult, String> {
    let models = super::neural::installed_models();
    if models.is_empty() {
        return Err(super::neural::missing().to_string());
    }
    let mut reasons = Vec::new();
    for entry in models {
        let attempt = match &entry.contract {
            Contract::CornerRegression(_) => corner_boundaries(&entry, image, min_confidence),
            Contract::DocumentMask(_) => mask_boundaries(&entry, image),
            _ => continue,
        };
        match attempt {
            Ok(result) => return Ok(result),
            Err(reason) => reasons.push(reason),
        }
    }
    Err(reasons.join(" "))
}

/// Маска листа — контур маски и есть рамка.
fn mask_boundaries(entry: &CatalogEntry, image: &DynamicImage) -> Result<BoundaryResult, String> {
    let mask = super::neural::document_mask(entry, image).map_err(|e| e.to_string())?;
    let (width, height) = mask.dimensions();
    let area = (width * height) as f32;

    let best = contour_quads(&mask, area)
        .into_iter()
        .filter(|quad| quad.is_convex())
        .map(|quad| (mask_agreement(&quad, &mask), quad))
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let Some((agreement, quad)) = best else {
        return Err(format!("«{}» не выделила лист в кадре.", entry.title));
    };
    // Рамка обязана совпадать с маской: внутри почти всё — лист, и почти весь
    // лист — внутри. Четырёхугольник, натянутый на кусок маски, дал бы
    // уверенно неверную обрезку.
    if agreement < MIN_MASK_AGREEMENT {
        return Err(format!(
            "«{}»: маска не похожа на лист (совпадение {:.0} %).",
            entry.title,
            agreement * 100.0
        ));
    }

    // Маска посчитана на квадрате стороны входа, а снимок растянут в него без
    // сохранения пропорций. Обратный пересчёт — раздельно по осям.
    let sx = image.width() as f32 / width as f32;
    let sy = image.height() as f32 / height as f32;
    let back = |p: Point| Point::new(p.x * sx, p.y * sy);
    let quad = Quad {
        top_left: back(quad.top_left),
        top_right: back(quad.top_right),
        bottom_right: back(quad.bottom_right),
        bottom_left: back(quad.bottom_left),
    };
    finish_neural(image, quad, agreement)
}

/// Ниже этой доли маска и рамка считаются разными вещами.
const MIN_MASK_AGREEMENT: f32 = 0.75;

/// Совпадение рамки с маской: доля листа внутри рамки, умноженная на долю
/// маски, попавшей в рамку.
fn mask_agreement(quad: &Quad, mask: &GrayImage) -> f32 {
    let (mut inside, mut inside_on, mut total_on) = (0u32, 0u32, 0u32);
    for (x, y, pixel) in mask.enumerate_pixels() {
        let on = pixel.0[0] > 127;
        let within = inside_quad(quad, Point::new(x as f32 + 0.5, y as f32 + 0.5));
        total_on += on as u32;
        inside += within as u32;
        inside_on += (on && within) as u32;
    }
    if inside == 0 || total_on == 0 {
        return 0.0;
    }
    (inside_on as f32 / inside as f32) * (inside_on as f32 / total_on as f32)
}

/// Точка внутри выпуклого четырёхугольника: по одну сторону от всех сторон.
fn inside_quad(quad: &Quad, point: Point) -> bool {
    let corners = quad.corners();
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = corners[i];
        let b = corners[(i + 1) % 4];
        let cross = (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x);
        if cross.abs() < 1e-6 {
            continue;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

/// Регрессия углов.
fn corner_boundaries(
    entry: &CatalogEntry,
    image: &DynamicImage,
    min_confidence: f32,
) -> Result<BoundaryResult, String> {
    let found = super::neural::detect_corners_with(entry, image).map_err(|e| e.to_string())?;

    if found.confidence < min_confidence {
        return Err(format!(
            "Нейросеть не нашла в кадре документ (уверенность {:.0} %).",
            found.confidence * 100.0
        ));
    }

    // Доводка углов по краю — то, ради чего движки и работают в связке.
    //
    // Сеть отвечает на вопрос «где документ», а не «где проходит его край»:
    // вход у неё 224 пикселя, и медианная ошибка около одного процента стороны
    // — на снимке с телефона это десятки пикселей. `snap_corner` ищет в
    // окрестности пересечение двух прямых Хафа, то есть настоящий угол листа.
    // Радиус тот же, что и у угла, поставленного мышью: он подобран как раз
    // под промах такого порядка.
    //
    // Не нашлось двух прямых — оставляем то, что дала сеть: это всё равно
    // лучше, чем ничего, а притягивать угол к случайной линии хуже, чем не
    // притягивать вовсе.
    finish_neural(image, found.quad, found.confidence)
}

/// Доводка углов сети до края и общие ворота правдоподобия.
fn finish_neural(image: &DynamicImage, found: Quad, confidence: f32) -> Result<BoundaryResult, String> {
    let radius = (image.width().max(image.height()) / 100).max(16);
    let snapped = |point: Point| snap_corner(image, point, radius).unwrap_or(point);
    let quad = Quad {
        top_left: snapped(found.top_left),
        top_right: snapped(found.top_right),
        bottom_right: snapped(found.bottom_right),
        bottom_left: snapped(found.bottom_left),
    };
    // Доводка углов нашла пересечения прямых Хафа в углах; теперь подгоняются
    // сами стороны — по всей длине. У сети ошибка в углах достигает процента
    // стороны, и подгонка снимает её там, где край виден целиком.
    let quad = refine_sides(image, quad);

    let full_area = (image.width() as f32) * (image.height() as f32);
    let ratio = quad.area() / full_area.max(1.0);
    // Те же ворота, что и у математики, и проверяются они **после** доводки:
    // сдвинутый угол мог вывернуть рамку наизнанку, а вывернутая рамка даёт
    // вывернутое выпрямление.
    if ratio < MIN_AREA_RATIO || !quad.is_convex() {
        return Err("Нейросеть вернула неправдоподобную рамку.".to_string());
    }

    Ok(BoundaryResult {
        quad,
        detected: true,
        area_ratio: ratio,
        score: confidence,
        source: BoundarySource::Neural,
        note: None,
    })
}

/// Притягивает угол к ближайшему настоящему углу листа.
///
/// Автоматика ошибается, и пользователь тянет угол мышью — но попасть пикселем
/// в стык двух краёв руками невозможно. Поэтому после перетаскивания мы
/// смотрим в окрестность и ищем там пересечение двух прямых: у листа бумаги
/// угол — это ровно оно.
///
/// Почему Хаф, а не детектор углов вроде FAST: у документа в кадре углов много
/// — буквы, тени, складки, — и FAST честно найдёт их все. Прямых же в
/// окрестности края ровно две, и они длинные. Пара «почти горизонтальная плюс
/// почти вертикальная» отсекает всё остальное.
///
/// Возвращает `None`, если в окрестности нет двух подходящих прямых: тогда
/// уважаем то, что поставил человек, и ничего не двигаем.
pub fn snap_corner(image: &DynamicImage, point: Point, radius: u32) -> Option<Point> {
    let (width, height) = (image.width() as i64, image.height() as i64);
    let radius = radius.clamp(8, 400) as i64;

    let left = (point.x.round() as i64 - radius).clamp(0, width.saturating_sub(1));
    let top = (point.y.round() as i64 - radius).clamp(0, height.saturating_sub(1));
    let right = (point.x.round() as i64 + radius).clamp(left + 1, width);
    let bottom = (point.y.round() as i64 + radius).clamp(top + 1, height);

    let window_w = (right - left) as u32;
    let window_h = (bottom - top) as u32;
    if window_w < 16 || window_h < 16 {
        return None;
    }

    let window = image
        .crop_imm(left as u32, top as u32, window_w, window_h)
        .to_luma8();

    // Прямые ищутся по **уменьшенной** копии окна.
    //
    // Прежде считалось по полному размеру: окно до 800×800 пикселей, и на
    // каждом перетаскивании угла это полный проход Кэнни и Хафа по куску
    // снимка в полном разрешении — на телефоне снимок в двенадцать мегапикселей,
    // и каждое движение мыши стоило заметного времени. Прямая края на копии
    // остаётся прямой, а вот шум и зерно сглаживаются вместе с ней; выпрямление
    // применяется к оригиналу, и угол пересчитывается обратно.
    let factor_x = window_w as f32 / (window_w.min(SNAP_WORKING_SIZE) as f32);
    let factor_y = window_h as f32 / (window_h.min(SNAP_WORKING_SIZE) as f32);
    let small_w = (window_w as f32 / factor_x).round().max(16.0) as u32;
    let small_h = (window_h as f32 / factor_y).round().max(16.0) as u32;
    let small = if factor_x > 1.0 || factor_y > 1.0 {
        image::imageops::resize(
            &window,
            small_w,
            small_h,
            image::imageops::FilterType::Triangle,
        )
    } else {
        window
    };

    // Своего размытия здесь нет по той же причине, что и в поиске границ:
    // `canny` размывает сама, и второе размытие только гасит слабый край.
    let level = imageproc::contrast::otsu_level(&small) as f32;
    let high = (level * 0.6).clamp(12.0, 200.0);
    let edges = imageproc::edges::canny(&small, high * 0.4, high);

    let points: Vec<(f32, f32)> = edges
        .enumerate_pixels()
        .filter(|(_, _, p)| p.0[0] > 0)
        .map(|(x, y, _)| (x as f32, y as f32))
        .collect();
    if points.len() < 24 {
        return None;
    }

    // Порог голосов — доля стороны окна: край листа проходит окно почти
    // насквозь, а случайная царапина набирает считанные пиксели.
    let vote_threshold = (small_w.min(small_h) / 3).max(12);
    let lines = imageproc::hough::detect_lines(
        &edges,
        imageproc::hough::LineDetectionOptions {
            vote_threshold,
            suppression_radius: 8,
        },
    );
    if lines.len() < 2 {
        return None;
    }

    // `detect_lines` отдаёт прямые в порядке обхода аккумулятора, а не по силе
    // — брать первую попавшуюся нельзя. Пересчитываем поддержку сами: сколько
    // краевых точек лежит вплотную к прямой.
    let mut ranked: Vec<(u32, imageproc::hough::PolarLine)> = lines
        .into_iter()
        .take(MAX_SNAP_LINES)
        .map(|line| (support(&points, line), line))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0));

    let (_, first) = *ranked.first()?;
    // Вторая прямая должна быть заметно наклонена к первой, иначе это тот же
    // край, найденный дважды.
    let (_, second) = *ranked.iter().find(|(_, line)| {
        let delta = angle_gap(first.angle_in_degrees, line.angle_in_degrees);
        (55.0..=125.0).contains(&delta)
    })?;

    let (x, y) = intersect(first, second)?;
    // Пересечение за пределами окна означает, что прямые почти параллельны и
    // сошлись где-то далеко — доверять такому нельзя.
    if x < 0.0 || y < 0.0 || x > small_w as f32 || y > small_h as f32 {
        return None;
    }

    // Угол найден в уменьшенной копии — пересчитываем в исходный кадр.
    Some(Point::new(
        left as f32 + x * factor_x,
        top as f32 + y * factor_y,
    ))
}

/// Сторона окна, на которой ищутся прямые Хафа.
///
/// Анализ идёт по копии окна: больше она не нужна, а прямые края листа и на
/// двухстах пикселях остаются прямыми.
const SNAP_WORKING_SIZE: u32 = 320;

/// Сколько прямых пересчитываем по поддержке. Больше не нужно: сильные края
/// всегда в первой полусотне, а каждая лишняя — полный проход по краевым точкам.
const MAX_SNAP_LINES: usize = 48;

/// Сколько краевых точек лежит вплотную к прямой.
fn support(points: &[(f32, f32)], line: imageproc::hough::PolarLine) -> u32 {
    let theta = (line.angle_in_degrees as f32).to_radians();
    let (sin, cos) = theta.sin_cos();
    points
        .iter()
        .filter(|(x, y)| (x * cos + y * sin - line.r).abs() <= 1.5)
        .count() as u32
}

/// Разница углов двух прямых с учётом того, что 179° и 1° — почти одно и то же.
fn angle_gap(a: u32, b: u32) -> f32 {
    let raw = (a as f32 - b as f32).abs() % 180.0;
    raw.min(180.0 - raw)
}

/// Точка пересечения двух прямых, заданных в полярных координатах.
fn intersect(
    a: imageproc::hough::PolarLine,
    b: imageproc::hough::PolarLine,
) -> Option<(f32, f32)> {
    let (t1, t2) = (
        (a.angle_in_degrees as f32).to_radians(),
        (b.angle_in_degrees as f32).to_radians(),
    );
    let determinant = (t2 - t1).sin();
    if determinant.abs() < 1e-3 {
        return None;
    }
    let x = (a.r * t2.sin() - b.r * t1.sin()) / determinant;
    let y = (b.r * t1.cos() - a.r * t2.cos()) / determinant;
    Some((x, y))
}

/// Карта краёв: та, по которой потом считается поддержка периметра.
///
/// Расширение сшивает разрывы контура там, где лист по яркости близок к фону,
/// и заодно даёт запас в пару пикселей при оценке — иначе рамка, проходящая
/// рядом с настоящим краем, получала бы ноль поддержки из-за промаха на один
/// пиксель.
fn edge_map(working: &GrayImage) -> GrayImage {
    let level = imageproc::contrast::otsu_level(working) as f32;
    let high = (level * 0.6).clamp(20.0, 200.0);
    let edges = imageproc::edges::canny(working, high * 0.4, high);
    imageproc::morphology::dilate(&edges, imageproc::distance_transform::Norm::LInf, 2)
}

/// Множители порога Кэнни, на которых ищем контуры.
///
/// Одного порога мало: край листа, слабый при жёстком пороге, уверенно
/// проявляется при мягком, а на мягком зато рассыпается текст. Приём взят из
/// образца `squares.cpp` в OpenCV — там перебирают уровни бинаризации ровно по
/// этой причине. Лишние кандидаты не мешают: их отсеет оценка.
/// Самый мягкий порог здесь не роскошь: лист светло-серого оттенка на
/// светлом столе даёт перепад в полсотни уровней, и при жёстком пороге его
/// край не проходит гистерезис Кэнни вовсе — остаётся только текст внутри.
const THRESHOLD_STEPS: [f32; 4] = [0.35, 0.6, 0.9, 1.3];

/// Второй заход: лист, который почти не отличается от фона.
///
/// На каждом усиленном канале — свои края и свои кандидаты, и оценивается
/// каждый кандидат по тому каналу, на котором найден: перепад, которого нет в
/// обычной яркости, есть в выровненной или в цветовой.
fn faint_sheet(image: &DynamicImage, working: &GrayImage, radius: i32) -> Option<(f32, Quad)> {
    let image_area = (working.width() * working.height()) as f32;
    faint_channels(image, working)
        .into_iter()
        .flat_map(|channel| {
            let edges = edge_map(&channel);
            let mut candidates = find_quads(&channel);
            candidates.extend(hough_quads(&channel, &edges));
            candidates.extend(contour_quads(&sheet_blob(&channel), image_area));
            candidates
                .into_iter()
                .filter(|quad| quad.is_convex() && is_plausible_sheet(quad))
                .map(|quad| (score(&quad, &edges, &channel, radius), quad))
                .collect::<Vec<_>>()
        })
        .filter(|(value, _)| *value >= MIN_SCORE)
        .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
}

/// Оценка, выше которой находка первого захода считается уверенной.
///
/// Лист на контрастном фоне набирает за 0,8: поддержка периметра под
/// единицу, перепад полный, углы прямые. Рамка вокруг текста на белом столе
/// добирает проходные 0,45 и выше, но до уверенной не дотягивает — у неё
/// обратный перепад и рваная поддержка по концам строк.
const CONFIDENT_SCORE: f32 = 0.65;

/// Размытие перед выравниванием: шум стола в пару уровней иначе
/// растянулся бы по шкале так же, как перепад лист — стол.
const FAINT_BLUR_SIGMA: f32 = 2.0;

/// Каналы, на которых белый лист виден на белом столе.
fn faint_channels(image: &DynamicImage, working: &GrayImage) -> Vec<GrayImage> {
    let (width, height) = working.dimensions();
    let blurred = imageproc::filter::gaussian_blur_f32(working, FAINT_BLUR_SIGMA);
    let rgb = image
        .resize_exact(width, height, image::imageops::FilterType::Triangle)
        .to_rgb8();
    vec![
        imageproc::contrast::equalize_histogram(&blurred),
        background_distance(&rgb),
    ]
}

/// Насколько пиксель отличается от фона — медианы по краю кадра.
///
/// Расстояние считается в RGB целиком, а не по яркости: нейтральная бумага и
/// тёплое дерево одной яркости расходятся именно оттенком. Результат
/// выравнивается, как и яркость: разница в пятнадцать единиц между листом и
/// столом должна стать заметной, а не утонуть рядом с текстом, который от фона
/// отличается на двести.
fn background_distance(rgb: &RgbImage) -> GrayImage {
    let (width, height) = rgb.dimensions();
    let band = ((width.min(height) as f32 * 0.04).round() as u32).max(2);
    let mut channels: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for (x, y, pixel) in rgb.enumerate_pixels() {
        if x < band || y < band || x + band >= width || y + band >= height {
            for (channel, value) in channels.iter_mut().zip(pixel.0) {
                channel.push(value);
            }
        }
    }
    let background: [f32; 3] = std::array::from_fn(|index| {
        let values = &mut channels[index];
        if values.is_empty() {
            return 0.0;
        }
        let middle = values.len() / 2;
        *values.select_nth_unstable(middle).1 as f32
    });

    let distance = GrayImage::from_fn(width, height, |x, y| {
        let pixel = rgb.get_pixel(x, y).0;
        let squared: f32 = (0..3)
            .map(|index| (pixel[index] as f32 - background[index]).powi(2))
            .sum();
        // Вчетверо: разница в пятнадцать единиц — это уже 60 уровней, и после
        // размытия она не рассыплется в целые нули.
        image::Luma([(squared.sqrt() * 4.0).min(255.0) as u8])
    });
    let smoothed = imageproc::filter::gaussian_blur_f32(&distance, FAINT_BLUR_SIGMA);
    imageproc::contrast::equalize_histogram(&smoothed)
}

/// Лист как пятно: порог Оцу и сшивка дыр от текста.
///
/// Контур пятна не зависит от того, прошёл ли слабый край гистерезис Кэнни:
/// если лист на канале светлее фона, пятно у него есть. Строки текста внутри
/// дают дыры, но внешний контур от них не меняется, а закрытие затягивает
/// выщербины по краю.
fn sheet_blob(channel: &GrayImage) -> GrayImage {
    let level = imageproc::contrast::otsu_level(channel);
    let binary = imageproc::contrast::threshold(
        channel,
        level,
        imageproc::contrast::ThresholdType::Binary,
    );
    let closed = imageproc::morphology::close(&binary, imageproc::distance_transform::Norm::LInf, 3);
    // Раскрытие убирает мостики между листом и светлыми пятнами фона: блик
    // или бумажка рядом иначе прирастали бы к листу и ломали четыре угла.
    imageproc::morphology::open(&closed, imageproc::distance_transform::Norm::LInf, 2)
}

/// Прогоняет детектор краёв на нескольких порогах и собирает
/// четырёхугольные контуры.
fn find_quads(working: &GrayImage) -> Vec<Quad> {
    // Размывать перед `canny` не нужно — и было вредно.
    //
    // `imageproc::edges::canny` размывает изображение сама, гауссианой с
    // сигмой 1,4 (см. `edges.rs`). Наше собственное размытие с сигмой 1,6
    // складывалось с ним: суммарная сигма выходила больше двух, а пик
    // производной на границе падает обратно пропорционально ей. Слабый край
    // листа — перепад в полсотни уровней яркости — после двойного размытия
    // переставал проходить гистерезис, и от листа в карте краёв оставался
    // только текст внутри него. Ровно тот случай, ради которого затевалась
    // оценка кандидатов.
    let level = imageproc::contrast::otsu_level(working) as f32;
    let image_area = (working.width() * working.height()) as f32;
    let mut quads = Vec::new();

    for step in THRESHOLD_STEPS {
        // Пороги Кэнни привязаны к порогу Оцу: у снимка при ярком свете и у
        // тусклого скана уровни контраста различаются в разы, и фиксированные
        // значения работали бы только на одном из них.
        let high = (level * step).clamp(12.0, 220.0);
        let edges = imageproc::edges::canny(working, high * 0.4, high);
        let closed = imageproc::morphology::dilate(
            &edges,
            imageproc::distance_transform::Norm::LInf,
            2,
        );
        quads.extend(contour_quads(&closed, image_area));
    }

    quads
}

/// Четырёхугольные контуры бинарной картинки — карты краёв или маски.
///
/// Картинка обкладывается рамкой фона в один пиксель. `imageproc` начинает
/// внешнюю границу только в точке с `x > 0`, у которой слева фон, и область,
/// касающаяся левого края кадра, внешней границей не начинается вовсе. Маска
/// листа на снимке с телефона упирается в край сплошь и рядом — без рамки такой
/// лист просто не находился бы.
fn contour_quads(binary: &GrayImage, image_area: f32) -> Vec<Quad> {
    let (width, height) = binary.dimensions();
    let framed = GrayImage::from_fn(width + 2, height + 2, |x, y| {
        if x == 0 || y == 0 || x > width || y > height {
            image::Luma([0])
        } else {
            *binary.get_pixel(x - 1, y - 1)
        }
    });
    let mut quads = Vec::new();
    for contour in find_contours::<i32>(&framed) {
        if contour.points.len() < 4 {
            continue;
        }
        let points: Vec<Point> = contour
            .points
            .iter()
            .map(|p| Point::new(p.x as f32 - 1.0, p.y as f32 - 1.0))
            .collect();

        // Допуск упрощения — доля периметра. 2 % оставляет углы листа и
        // съедает мелкие неровности края.
        let epsilon = perimeter(&points) * 0.02;
        let simplified = simplify(&points, epsilon.max(2.0));

        if simplified.len() != 4 {
            continue;
        }
        let quad = Quad::from_unordered([simplified[0], simplified[1], simplified[2], simplified[3]]);
        if quad.area() / image_area >= MIN_AREA_RATIO {
            quads.push(quad);
        }
    }
    quads
}

/// Сколько сильнейших прямых берём с каждой стороны.
///
/// Шесть на шесть дают 225 четырёхугольников — для проверки это копейки, а
/// настоящий край листа в первую шестёрку по поддержке попадает почти всегда.
const HOUGH_LINES_PER_SIDE: usize = 6;

/// Собирает четырёхугольники из пересечений прямых.
///
/// Приём из разбора Dropbox: края дают прямые, прямые дают пересечения,
/// пересечения — углы. Способ дополняет поиск по контурам там, где контур
/// разорван: пунктирная тень, блик поперёк края, лист, наполовину сливающийся
/// с фоном. Контур в таких случаях не замыкается вовсе, а прямая — находится.
fn hough_quads(working: &GrayImage, edges: &GrayImage) -> Vec<Quad> {
    let (width, height) = working.dimensions();
    let points: Vec<(f32, f32)> = edges
        .enumerate_pixels()
        .filter(|(_, _, pixel)| pixel.0[0] > 0)
        .map(|(x, y, _)| (x as f32, y as f32))
        .collect();
    if points.len() < 64 {
        return Vec::new();
    }

    // Порог голосов — доля меньшей стороны: край листа проходит кадр почти
    // насквозь, случайная царапина набирает считанные пиксели.
    let vote_threshold = (width.min(height) / 4).max(24);
    let lines = imageproc::hough::detect_lines(
        edges,
        imageproc::hough::LineDetectionOptions {
            vote_threshold,
            suppression_radius: 12,
        },
    );
    if lines.len() < 4 {
        return Vec::new();
    }

    // Делим прямые на «почти горизонтальные» и «почти вертикальные». Лист,
    // снятый с рук, наклонён на единицы градусов, изредка на два десятка;
    // тридцати хватает с запасом, а больше уже смешало бы группы.
    let mut horizontal: Vec<(u32, imageproc::hough::PolarLine)> = Vec::new();
    let mut vertical: Vec<(u32, imageproc::hough::PolarLine)> = Vec::new();
    for line in lines.into_iter().take(200) {
        let angle = line.angle_in_degrees % 180;
        let strength = support(&points, line);
        if angle_gap(angle, 90) <= 30.0 {
            horizontal.push((strength, line));
        } else if angle_gap(angle, 0) <= 30.0 {
            vertical.push((strength, line));
        }
    }
    horizontal.sort_by(|a, b| b.0.cmp(&a.0));
    vertical.sort_by(|a, b| b.0.cmp(&a.0));
    horizontal.truncate(HOUGH_LINES_PER_SIDE);
    vertical.truncate(HOUGH_LINES_PER_SIDE);

    let image_area = (width * height) as f32;
    let mut quads = Vec::new();

    for (i, (_, top)) in horizontal.iter().enumerate() {
        for (_, bottom) in horizontal.iter().skip(i + 1) {
            for (j, (_, left)) in vertical.iter().enumerate() {
                for (_, right) in vertical.iter().skip(j + 1) {
                    let corners = [
                        intersect(*top, *left),
                        intersect(*top, *right),
                        intersect(*bottom, *right),
                        intersect(*bottom, *left),
                    ];
                    let Some(corners) = collect_corners(corners, width, height) else {
                        continue;
                    };
                    let quad = Quad::from_unordered(corners);
                    if quad.is_convex() && quad.area() / image_area >= MIN_AREA_RATIO {
                        quads.push(quad);
                    }
                }
            }
        }
    }

    quads
}

/// Собирает четыре пересечения в углы, отбраковывая улетевшие за кадр.
///
/// Небольшой выход за границу законен: у снимка с рук угол листа нередко
/// оказывается чуть за краем кадра. А вот пересечение, ушедшее на несколько
/// кадров в сторону, означает почти параллельные прямые.
fn collect_corners(
    raw: [Option<(f32, f32)>; 4],
    width: u32,
    height: u32,
) -> Option<[Point; 4]> {
    let margin = 0.25;
    let (min_x, max_x) = (-(width as f32) * margin, width as f32 * (1.0 + margin));
    let (min_y, max_y) = (-(height as f32) * margin, height as f32 * (1.0 + margin));

    let mut corners = [Point::new(0.0, 0.0); 4];
    for (slot, value) in corners.iter_mut().zip(raw) {
        let (x, y) = value?;
        if x < min_x || x > max_x || y < min_y || y > max_y {
            return None;
        }
        *slot = Point::new(x.clamp(0.0, width as f32), y.clamp(0.0, height as f32));
    }
    Some(corners)
}

// ---------------------------------------------------------------------------
// Подгонка сторон под настоящий край
// ---------------------------------------------------------------------------

/// Прямая: точка на ней и единичное направление.
#[derive(Clone, Copy)]
struct SideLine {
    point: Point,
    dir: Point,
}

impl SideLine {
    fn through(from: Point, to: Point) -> SideLine {
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let length = (dx * dx + dy * dy).sqrt().max(1e-6);
        SideLine {
            point: from,
            dir: Point::new(dx / length, dy / length),
        }
    }
}

/// Пересечение двух прямых. None, если они почти параллельны: такое
/// пересечение уехало бы за пределы кадра, и угол был бы выдумкой.
fn cross_lines(a: SideLine, b: SideLine) -> Option<Point> {
    let denominator = a.dir.x * b.dir.y - a.dir.y * b.dir.x;
    if denominator.abs() < 1e-6 {
        return None;
    }
    let dx = b.point.x - a.point.x;
    let dy = b.point.y - a.point.y;
    let t = (dx * b.dir.y - dy * b.dir.x) / denominator;
    Some(Point::new(a.point.x + a.dir.x * t, a.point.y + a.dir.y * t))
}

/// Расстояние между точками.
fn gap(a: Point, b: Point) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

/// Сколько точек берём вдоль стороны при подгонке.
///
/// Точек нужно много: край листа местами пропадает в тени или в складке, и
/// две-три выпавшие точки не должны портить прямую. Но и не слишком много:
/// по каждой точке считается перепад яркости, а это работа на весь кадр.
const REFINE_SAMPLES: usize = 48;

/// Насколько далеко от найденной стороны ищем настоящий край, в пикселях копии.
///
/// Запас нужен на неточность исходной рамки: углы сняты по пикселям сетки и
/// размазаны морфологией, и половина ошибки приходится именно на них.
const REFINE_BAND: f32 = 6.0;

/// Доля точек, указавших на край, при которой сторона считается найденной.
///
/// Половины с запасом: край может пропасть на трети листа (складка, тень), и
/// по оставшимся точкам прямая всё равно вернётся туда же.
const REFINE_MIN_SHARE: f32 = 0.5;

/// Минимальный перепад яркости, за который край считается настоящим.
///
/// Порог в уровнях яркости на два пикселя. Ниже — это шум матрицы и зерно
/// бумаги, а не край листа.
const REFINE_MIN_STRENGTH: f32 = 4.0;

/// Насколько угол может уехать от прежнего, в долях длины стороны.
const REFINE_MAX_SHIFT: f32 = 0.05;

/// Во сколько раз площадь после подгонки может отличаться от прежней.
const REFINE_MAX_AREA: f32 = 1.2;

/// Яркость в точке, с округлением до ближайшего пикселя.
fn luma_at(gray: &GrayImage, x: f32, y: f32) -> Option<f32> {
    let (width, height) = gray.dimensions();
    let px = x.round();
    let py = y.round();
    if px < 0.0 || py < 0.0 || px >= width as f32 || py >= height as f32 {
        return None;
    }
    Some(gray.get_pixel(px as u32, py as u32).0[0] as f32)
}

/// Перепад яркости поперёк стороны в точке смещения offset.
///
/// Разность берётся по обе стороны от точки, а не по одной: одиночный отсчёт
/// за шум бумаги цепляется, а центральная разность — нет.
fn step_at(gray: &GrayImage, base: Point, normal: Point, offset: f32) -> Option<f32> {
    let ahead = luma_at(
        gray,
        base.x + normal.x * (offset + 1.0),
        base.y + normal.y * (offset + 1.0),
    )?;
    let behind = luma_at(
        gray,
        base.x + normal.x * (offset - 1.0),
        base.y + normal.y * (offset - 1.0),
    )?;
    Some(ahead - behind)
}

/// Перепады яркости поперёк стороны в полосе поиска края.
///
/// Индекс в векторе соответствует смещению от `-REFINE_BAND` до `+REFINE_BAND`.
fn step_profile(gray: &GrayImage, base: Point, normal: Point) -> Vec<f32> {
    let count = (2.0 * REFINE_BAND) as usize + 1;
    (0..count)
        .map(|index| {
            let offset = index as f32 - REFINE_BAND;
            step_at(gray, base, normal, offset).unwrap_or(0.0)
        })
        .collect()
}

/// Самое крутое изменение яркости заданного знака в полосе поиска края.
///
/// Знак задан отдельно, и в этом весь смысл: на настоящем краю листа переход
/// идёт одинаково по всей стороне, а у строчки текста рядом с краем — в другую
/// сторону. Поэтому подгонка по знаку не примет за край листа ни одну
/// строчку, ни один подчёркивание и ни одну тень поперёк листа.
///
/// Положение пика уточняется параболой по трём соседям: на копии в 800
/// пикселей один пиксель — это уже несколько пикселей оригинала, а ошибка в
/// четверть пикселя остаётся вчетверо меньше.
fn strongest_of_sign(profile: &[f32], sign: f32) -> Option<(f32, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (index, value) in profile.iter().enumerate() {
        if value.signum() != sign {
            continue;
        }
        if best.is_none_or(|(_, power)| value.abs() > power.abs()) {
            best = Some((index, *value));
        }
    }
    let (index, value) = best?;
    let power = value.abs();
    let offset = index as f32 - REFINE_BAND;

    // Положение пика между отсчётами: парабола по трём точкам.
    let left = index
        .checked_sub(1)
        .and_then(|near| profile.get(near))
        .map(|value| value.abs())
        .unwrap_or(power);
    let right = profile.get(index + 1).map(|value| value.abs()).unwrap_or(power);
    let curvature = left - 2.0 * power + right;
    let shift = if curvature.abs() > 1e-6 {
        0.5 * (left - right) / curvature
    } else {
        0.0
    };
    Some((
        (offset + shift.clamp(-0.5, 0.5)).clamp(-REFINE_BAND, REFINE_BAND),
        power,
    ))
}

/// Медиана значений.
fn median(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let middle = sorted.len() / 2;
    if sorted.len() % 2 == 0 {
        (sorted[middle - 1] + sorted[middle]) / 2.0
    } else {
        sorted[middle]
    }
}

/// Прямая по точкам: смещение как функция расстояния вдоль стороны.
///
/// Возвращает коэффициенты «смещение = a + b × расстояние».
fn least_squares(index: &[usize], along: &[f32], across: &[f32]) -> Option<(f32, f32)> {
    let count = index.len() as f32;
    if count < 3.0 {
        return None;
    }
    let mut sum_along = 0.0;
    let mut sum_across = 0.0;
    for &i in index {
        sum_along += along[i];
        sum_across += across[i];
    }
    let mean_along = sum_along / count;
    let mean_across = sum_across / count;
    let mut numerator = 0.0;
    let mut denominator = 0.0;
    for &i in index {
        let shift = along[i] - mean_along;
        numerator += shift * (across[i] - mean_across);
        denominator += shift * shift;
    }
    if denominator.abs() < 1e-6 {
        return None;
    }
    let slope = numerator / denominator;
    Some((mean_across - slope * mean_along, slope))
}

/// Прямая по точкам с отбрасыванием выбросов.
///
/// Выбросы — это точки, попавшие не на край, а на строчку текста рядом с ним.
/// Отбрасываются они по отклонению от прямой: сначала строится приближение,
/// потом выбросы выкидываются, и прямая строится заново.
fn robust_line(along: &[f32], across: &[f32]) -> Option<(f32, f32)> {
    let mut keep: Vec<usize> = (0..along.len()).collect();
    let mut fit = (0.0, 0.0);
    for _ in 0..3 {
        fit = least_squares(&keep, along, across)?;
        let (a, b) = fit;
        let residuals: Vec<f32> = keep
            .iter()
            .map(|&i| (across[i] - (a + b * along[i])).abs())
            .collect();
        let limit = (median(&residuals) * 2.5).max(1.0);
        let next: Vec<usize> = keep
            .iter()
            .copied()
            .zip(residuals)
            .filter(|(_, residual)| *residual <= limit)
            .map(|(i, _)| i)
            .collect();
        if next.len() < 8 {
            break;
        }
        let stable = next.len() == keep.len();
        keep = next;
        if stable {
            break;
        }
    }
    Some(fit)
}

/// Подгоняет одну сторону листа под настоящий край.
///
/// Возвращает None, если край не нашёлся или нашёлся ненадёжно: тогда
/// сторона остаётся прежней, и подгонка идёт по остальным.
fn fit_side(gray: &GrayImage, from: Point, to: Point) -> Option<SideLine> {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length = (dx * dx + dy * dy).sqrt();
    if length < 16.0 {
        return None;
    }
    let (ux, uy) = (dx / length, dy / length);
    // Нормаль наружу: обход углов идёт по часовой стрелке (y вниз), и
    // поворот направления вправо даёт именно внешнюю сторону листа.
    let normal = Point::new(uy, -ux);

    // Отступ от углов: у самого угла сходятся две стороны, и их края
    // перемешиваются — точка оттуда уводила бы прямую в сторону.
    let margin = length * 0.12;
    let span = length - 2.0 * margin;
    if span <= 8.0 {
        return None;
    }

    // Профили снимаем один раз, а знак перепада определяем по ним же.
    let mut bases: Vec<Point> = Vec::new();
    let mut along: Vec<f32> = Vec::new();
    let mut profiles: Vec<Vec<f32>> = Vec::new();

    for step in 0..REFINE_SAMPLES {
        let distance = margin + span * (step as f32 + 0.5) / REFINE_SAMPLES as f32;
        let base = Point::new(from.x + ux * distance, from.y + uy * distance);
        bases.push(base);
        along.push(distance);
        profiles.push(step_profile(gray, base, normal));
    }

    // Знак перепада по всей стороне одинаков: на краю листа бумага с одной
    // стороны и фон с другой. Определяем его медианой силы перепада в ту и
    // другую сторону — медиана переживает отдельные выбросы, сумма нет.
    let brighter: Vec<f32> = profiles
        .iter()
        .map(|profile| strongest_of_sign(profile, 1.0).map(|(_, power)| power).unwrap_or(0.0))
        .collect();
    let darker: Vec<f32> = profiles
        .iter()
        .map(|profile| strongest_of_sign(profile, -1.0).map(|(_, power)| power).unwrap_or(0.0))
        .collect();
    let sign = if median(&brighter) >= median(&darker) {
        1.0
    } else {
        -1.0
    };

    let needed = (REFINE_SAMPLES as f32 * REFINE_MIN_SHARE).ceil() as usize;
    let mut across: Vec<f32> = Vec::new();
    let mut strength: Vec<f32> = Vec::new();
    // Какой отсчёт вдоль стороны соответствует каждой точке.
    //
    // Точки собираются из профилей, а в профиле не всякий отсчёт дал пик:
    // без этой связи индексы в `along` и `bases` разошлись бы с индексами
    // в `across`, и прямая строилась бы не по тем точкам, что отобраны.
    let mut sample_of: Vec<usize> = Vec::new();
    for (index, profile) in profiles.iter().enumerate() {
        let Some((offset, power)) = strongest_of_sign(profile, sign) else {
            continue;
        };
        if power < REFINE_MIN_STRENGTH {
            continue;
        }
        across.push(offset);
        strength.push(power);
        sample_of.push(index);
    }
    if across.len() < needed {
        return None;
    }

    // Слабые точки выкидываем: они не про край, а про шум.
    let floor = (median(&strength) * 0.35).max(REFINE_MIN_STRENGTH);
    let strong: Vec<usize> = (0..strength.len())
        .filter(|&i| strength[i] >= floor)
        .collect();
    if strong.len() < needed {
        return None;
    }

    // Прямая строится по тем же точкам, что и отобраны, — значит, и
    // расстояния вдоль стороны у них свои, не общие.
    let kept_along: Vec<f32> = sample_of.iter().map(|&i| along[i]).collect();
    let (a, b) = robust_line(&kept_along, &across)?;

    // Подгонка обязана улучшить: если на прежней стороне край был не хуже,
    // то настоящего края мы не нашли, а просто сдвинули прямую.
    let mut refined_power = 0.0;
    let mut original_power = 0.0;
    for &i in &strong {
        let fitted = a + b * kept_along[i];
        if fitted.abs() > REFINE_BAND {
            return None;
        }
        let base = bases[sample_of[i]];
        if let Some(power) = step_at(gray, base, normal, fitted) {
            refined_power += power.abs();
        }
        if let Some(power) = step_at(gray, base, normal, 0.0) {
            original_power += power.abs();
        }
    }
    if refined_power < original_power * 0.95 {
        return None;
    }

    // Прямая: точка на расстоянии нуль и направление вдоль стороны с учётом
    // наклона, найденного при подгонке.
    let dir = Point::new(ux + b * normal.x, uy + b * normal.y);
    let length = (dir.x * dir.x + dir.y * dir.y).sqrt().max(1e-6);
    Some(SideLine {
        point: Point::new(from.x + normal.x * a, from.y + normal.y * a),
        dir: Point::new(dir.x / length, dir.y / length),
    })
}

/// Подгоняет стороны четырёхугольника под настоящий край листа.
///
/// Углы, снятые с контура, стоят на пикселях сетки и размазаны морфологией:
/// половина ошибки обрезки приходится именно на них. Прямая, проведённая по
/// самому краю, ошибку снимает, а углы пересчитываются как пересечения
/// соседних прямых — так рамка остаётся согласованной.
///
/// Возвращает прежний четырёхугольник, если подгонка вышла неправдоподобной:
/// невыпуклый результат, изменившаяся площадь или уехавший далеко угол.
fn refine_in(gray: &GrayImage, quad: &Quad) -> Quad {
    let corners = quad.corners();
    let mut sides: [Option<SideLine>; 4] = [None, None, None, None];
    for index in 0..4 {
        sides[index] = fit_side(gray, corners[index], corners[(index + 1) % 4]);
    }

    let fitted = sides.iter().filter(|side| side.is_some()).count();
    if fitted < 2 {
        return *quad;
    }

    let mut points = [Point::new(0.0, 0.0); 4];
    for index in 0..4 {
        let before = sides[(index + 3) % 4];
        let after = sides[index];
        let before = match before {
            Some(line) => line,
            None => SideLine::through(corners[(index + 3) % 4], corners[index]),
        };
        let after = match after {
            Some(line) => line,
            None => SideLine::through(corners[index], corners[(index + 1) % 4]),
        };
        let Some(corner) = cross_lines(before, after) else {
            return *quad;
        };
        points[index] = corner;
    }

    let candidate = Quad {
        top_left: points[0],
        top_right: points[1],
        bottom_right: points[2],
        bottom_left: points[3],
    };
    if !candidate.is_convex() {
        return *quad;
    }

    // Площадь после подгонки меняется на проценты, а не на десятки процентов:
    // больше — значит, подогнали не ту сторону.
    let area = quad.area().max(1.0);
    let ratio = candidate.area() / area;
    if ratio > REFINE_MAX_AREA || ratio < 1.0 / REFINE_MAX_AREA {
        return *quad;
    }

    // И угол не должен уехать: подгонка двигает край на пиксели, а не на
    // десятки процентов стороны.
    for index in 0..4 {
        let side = gap(corners[index], corners[(index + 1) % 4]);
        if gap(points[index], corners[index]) > REFINE_MAX_SHIFT * side {
            return *quad;
        }
    }

    candidate
}

/// Подгоняет стороны листа по настоящему краю на снимке.
///
/// Публичная обёртка над [`refine_in`]: сама готовит уменьшенную копию и
/// пересчитывает углы обратно в координаты исходника.
pub fn refine_sides(image: &DynamicImage, quad: Quad) -> Quad {
    let gray = downscale_gray(&image.to_luma8(), WORKING_SIZE);
    let factor = gray.width() as f32 / image.width().max(1) as f32;
    if factor <= 0.0 {
        return quad;
    }
    let refined = refine_in(&gray, &quad.scaled(factor));
    refined.scaled(1.0 / factor)
}
// ---------------------------------------------------------------------------
// Оценка кандидатов
// ---------------------------------------------------------------------------

/// Сколько точек берём вдоль каждой стороны при оценке.
const SAMPLES_PER_SIDE: usize = 48;

/// Насколько правдоподобен этот четырёхугольник как лист бумаги, 0…1.
///
/// Складывается из пяти признаков, и ни один из них по отдельности не
/// достаточен:
///
/// * **поддержка периметра** — какая доля границы подтверждена краевыми
///   пикселями. Главный признак, тот же, что у Dropbox;
/// * **перепад через границу** — бумага светлее того, на чём лежит. Именно он
///   отличает лист от рамки, обведённой по краю текстового блока: у той
///   внутри и снаружи одна и та же бумага;
/// * **углы** — у листа они близки к прямым;
/// * **площадь** — с насыщением, а не «чем больше, тем лучше»: прежняя версия
///   выбирала по площади и потому регулярно обводила весь кадр;
/// * **пропорции** — стороны листа относятся как один к полутора, а не как
///   один к десяти.
fn score(quad: &Quad, edges: &GrayImage, gray: &GrayImage, radius: i32) -> f32 {
    let support = perimeter_support(quad, edges, radius);
    let contrast = border_contrast(quad, gray);
    let angles = angle_score(quad);
    let area = area_score(quad, gray);
    let aspect = aspect_score(quad);

    0.40 * support + 0.20 * contrast + 0.15 * angles + 0.15 * area + 0.10 * aspect
}

/// Радиус окна поиска края — в пикселях уменьшенной копии.
///
/// Терпимость задана в пикселях **исходника** и пересчитывается в копию.
/// Размытый край в уменьшенной копии тем тоньше, чем сильнее уменьшение: на
/// снимке в двенадцать мегапикселей размытие съедается уменьшением в пять
/// раз, и там, где в копии край размазан на пиксель, в копии снимка в два
/// мегапикселя он размазан на два с половиной. Одно и то же окно в пикселях
/// копии означало бы разную терпимость к размытию, и рамка смещалась бы на
/// десятки пикселей исходника.
fn edge_radius(scale: f32) -> i32 {
    /// Терпимость в пикселях исходника.
    const TOLERANCE: f32 = 8.0;
    (TOLERANCE / scale.max(0.25)).round().clamp(2.0, 6.0) as i32
}

/// Доля периметра, подтверждённая краевыми пикселями.
///
/// Точки распределяются **по длине стороны**, а не поровну на все четыре.
/// Разница принципиальная: при равной раздаче сторона в десять пикселей
/// получала столько же голосов, сколько сторона в семьсот. Клину, у которого
/// два длинных ребра легли на сильные линии, а два коротких — где придётся,
/// это давало половину поддержки просто так. Именно такие клинья и выигрывали
/// отбор на развороте книжки, где по середине идёт тёмная линия сгиба.
fn perimeter_support(quad: &Quad, edges: &GrayImage, radius: i32) -> f32 {
    let (width, height) = edges.dimensions();
    let corners = quad.corners();

    let lengths: [f32; 4] = std::array::from_fn(|index| {
        let from = corners[index];
        let to = corners[(index + 1) % 4];
        ((to.x - from.x).powi(2) + (to.y - from.y).powi(2)).sqrt()
    });
    let total_length: f32 = lengths.iter().sum();
    if total_length < 1e-3 {
        return 0.0;
    }

    // Общий запас точек тот же, что был на все четыре стороны.
    let budget = (SAMPLES_PER_SIDE * 4) as f32;
    // Голоса копятся весом, а не счётчиком: край, проходящий впритык к
    // точке, весит больше, чем край в двух пикселях от неё.
    let mut weight = 0.0f32;
    let mut total = 0usize;

    for index in 0..4 {
        let from = corners[index];
        let to = corners[(index + 1) % 4];
        // Хотя бы две точки на сторону: совсем без голоса не остаётся никто,
        // иначе вырожденная сторона просто исчезала бы из оценки вместо того,
        // чтобы её портить.
        let samples = ((budget * lengths[index] / total_length).round() as usize).max(2);
        for step in 0..samples {
            let t = (step as f32 + 0.5) / samples as f32;
            let x = from.x + (to.x - from.x) * t;
            let y = from.y + (to.y - from.y) * t;
            // Точки у самой рамки изображения не считаем ни за, ни против.
            //
            // Край кадра — это не край документа. Кэнни почти всегда рисует
            // там линию: на скане у планшета тёмный ободок, у снимка —
            // виньетирование и обрезка матрицы. Засчитывать её как
            // подтверждение значит выдать рамке во весь кадр высшую оценку
            // просто за то, что она совпала с границей изображения. Ровно так
            // и происходило: на скане фотокарточки, лежащей в углу белого
            // планшета, обводился весь планшет.
            if at_image_border(x, y, width, height) {
                continue;
            }
            total += 1;
            weight += edge_support(edges, x, y, radius);
        }
    }

    // Ни одной точки вне рамки изображения — значит, кандидат и есть рамка
    // изображения. Подтверждать в нём нечего.
    if total == 0 {
        0.0
    } else {
        weight / total as f32
    }
}

/// Насколько близко к краю изображения точка считается «на самом краю».
const BORDER_MARGIN: f32 = 4.0;

fn at_image_border(x: f32, y: f32, width: u32, height: u32) -> bool {
    x <= BORDER_MARGIN
        || y <= BORDER_MARGIN
        || x >= width as f32 - 1.0 - BORDER_MARGIN
        || y >= height as f32 - 1.0 - BORDER_MARGIN
}

/// Насколько точка подтверждена краем, 0…1.
///
/// Прежде признак был булевым: «есть краевой пиксель в окне ±2 px». Он
/// отвечал на вопрос «край где-то рядом», а вопрос в том, проходит ли край
/// через саму точку: рамка, смещённая от листа на три пикселя, получала тот
/// же полный голос, что и рамка, лежащая на краю. Теперь голос зависит от
/// расстояния до ближайшего краевого пикселя: на самом краю — полный, у края
/// окна — нулевой.
fn edge_support(edges: &GrayImage, x: f32, y: f32, radius: i32) -> f32 {
    let (width, height) = edges.dimensions();
    let cx = x.round() as i32;
    let cy = y.round() as i32;
    let mut best = f32::MAX;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let px = cx + dx;
            let py = cy + dy;
            if px < 0 || py < 0 || px >= width as i32 || py >= height as i32 {
                continue;
            }
            if edges.get_pixel(px as u32, py as u32).0[0] > 0 {
                let distance = ((dx * dx + dy * dy) as f32).sqrt();
                if distance < best {
                    best = distance;
                }
            }
        }
    }
    if !best.is_finite() {
        return 0.0;
    }
    // Край в самой точке — полный вес; у края окна — нулевой.
    (1.0 - best / radius.max(1) as f32).clamp(0.0, 1.0)
}

/// Насколько внутри светлее, чем снаружи, 0…1.
fn border_contrast(quad: &Quad, gray: &GrayImage) -> f32 {
    // Кандидат во весь кадр: снаружи ничего нет, и судить не по чему.
    //
    // Раньше здесь возвращалась середина — «признак не участвует». Но
    // отсутствие внешней стороны это не нейтральное обстоятельство, а довод
    // против: границу, у которой нет внешней стороны, мы не наблюдали вовсе.
    // Нейтральные полбалла были частью того, за что рамка во весь кадр
    // выигрывала отбор на сканах.
    let Some(delta) = border_delta(quad, gray) else {
        return 0.2;
    };
    // Перепад в шестьдесят уровней яркости — уже уверенный край.
    let strength = (delta.abs() / 60.0).clamp(0.0, 1.0);

    if delta >= 0.0 {
        // Внутри светлее: бумага на столе, привычный случай.
        strength
    } else {
        // Внутри темнее — тоже бывает, и нередко. На сканере крышка белая, и
        // фотокарточка или газетная вырезка выходят темнее фона. Но полного
        // доверия такому перепаду нет: точно так же выглядит рамка, обведённая
        // по краю тёмного блока текста **внутри** листа, а это самая частая
        // ошибка автоматики. Поэтому обратный перепад засчитывается, но с
        // понижающим множителем — он помогает выиграть у пустоты и проигрывает
        // настоящему краю листа.
        strength * 0.45
    }
}

/// Средняя яркость внутри у границы минус снаружи у границы.
///
/// Пусто — снаружи смотреть не на что: рамка во весь кадр.
fn border_delta(quad: &Quad, gray: &GrayImage) -> Option<f32> {
    let (width, height) = gray.dimensions();
    let centre = quad.centre();
    let corners = quad.corners();

    let mut inside = 0.0f32;
    let mut outside = 0.0f32;
    let mut inside_count = 0usize;
    let mut outside_count = 0usize;

    // Отступ от границы — доля меньшей стороны кадра, но не меньше трёх
    // пикселей: на самой линии края яркость смешанная и ничего не говорит.
    let offset = (width.min(height) as f32 * 0.02).max(3.0);

    for index in 0..4 {
        let from = corners[index];
        let to = corners[(index + 1) % 4];
        for step in 0..SAMPLES_PER_SIDE {
            let t = (step as f32 + 0.5) / SAMPLES_PER_SIDE as f32;
            let x = from.x + (to.x - from.x) * t;
            let y = from.y + (to.y - from.y) * t;

            // Направление «внутрь» берём к центру: для выпуклой фигуры этого
            // достаточно и считается вчетверо дешевле нормали к стороне.
            let (dx, dy) = (centre.x - x, centre.y - y);
            let length = (dx * dx + dy * dy).sqrt().max(1e-3);
            let (ux, uy) = (dx / length, dy / length);

            if let Some(value) = sample(gray, x + ux * offset, y + uy * offset, width, height) {
                inside += value;
                inside_count += 1;
            }
            if let Some(value) = sample(gray, x - ux * offset, y - uy * offset, width, height) {
                outside += value;
                outside_count += 1;
            }
        }
    }

    if inside_count == 0 || outside_count * 4 < inside_count {
        return None;
    }
    Some(inside / inside_count as f32 - outside / outside_count as f32)
}

fn sample(gray: &GrayImage, x: f32, y: f32, width: u32, height: u32) -> Option<f32> {
    if x < 0.0 || y < 0.0 || x >= width as f32 || y >= height as f32 {
        return None;
    }
    Some(gray.get_pixel(x as u32, y as u32).0[0] as f32)
}

/// Насколько углы близки к прямым, 0…1.
fn angle_score(quad: &Quad) -> f32 {
    let corners = quad.corners();
    let mut worst = 1.0f32;

    for index in 0..4 {
        let previous = corners[(index + 3) % 4];
        let current = corners[index];
        let next = corners[(index + 1) % 4];

        let (ax, ay) = (previous.x - current.x, previous.y - current.y);
        let (bx, by) = (next.x - current.x, next.y - current.y);
        let la = (ax * ax + ay * ay).sqrt();
        let lb = (bx * bx + by * by).sqrt();
        if la < 1e-3 || lb < 1e-3 {
            return 0.0;
        }
        // Косинус угла: у прямого он нулевой. Порог 0,5 — это 60 и 120
        // градусов, за ними четырёхугольник на лист уже не похож.
        let cosine = ((ax * bx + ay * by) / (la * lb)).abs();
        worst = worst.min((1.0 - cosine / 0.5).clamp(0.0, 1.0));
    }

    worst
}

/// Премия за площадь — с насыщением.
fn area_score(quad: &Quad, gray: &GrayImage) -> f32 {
    let image_area = (gray.width() * gray.height()) as f32;
    if image_area <= 0.0 {
        return 0.0;
    }
    // Семьдесят процентов кадра — уже полный балл: дальше расти незачем, а
    // линейная премия тянула бы выбор к рамке во весь кадр.
    let ratio = quad.area() / image_area;
    let rise = (ratio / 0.7).clamp(0.0, 1.0);

    // А почти весь кадр — это уже не находка, а признание неудачи, и премии
    // за него быть не должно. Между девяноста двумя и девяноста восемью
    // процентами оценка сходит на нет: документ, действительно занявший кадр
    // целиком, встречается (снимок вплотную), но отличить его от «ничего не
    // нашлось» нельзя, а цена ошибки разная. Лишняя рамка правится мышью за
    // секунду, потерянный документ — нет.
    let fade = ((0.98 - ratio) / 0.06).clamp(0.0, 1.0);
    rise * fade
}

/// Насколько правдоподобны пропорции.
///
/// Мало сравнить среднюю ширину со средней высотой: среднее не отличает
/// прямоугольник от клина. У клина с верхом в десять точек и низом в двести
/// «ширина» выходит сто пять — ровно как у нормального листа, и прежняя
/// версия ставила такому кандидату полный балл. Поэтому к оценке добавлен
/// [`taper`] — насколько сходятся противоположные стороны.
fn aspect_score(quad: &Quad) -> f32 {
    let corners = quad.corners();
    let side = |a: Point, b: Point| ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();

    let horizontal = (side(corners[0], corners[1]) + side(corners[3], corners[2])) * 0.5;
    let vertical = (side(corners[0], corners[3]) + side(corners[1], corners[2])) * 0.5;
    if horizontal < 1e-3 || vertical < 1e-3 {
        return 0.0;
    }

    let ratio = (horizontal / vertical).max(vertical / horizontal);
    // От квадрата до вдвое вытянутого листа — все привычные форматы, включая
    // A4 с его отношением около 1,41. Дальше оценка плавно падает.
    let shape = if ratio <= 2.0 {
        1.0
    } else {
        (1.0 - (ratio - 2.0) / 2.0).clamp(0.0, 1.0)
    };

    shape * taper(quad)
}

/// Насколько противоположные стороны близки по длине, 0…1.
///
/// У прямоугольника, снятого под углом, перспектива сжимает дальнюю сторону —
/// но умеренно: чтобы получить расхождение вдвое, камеру надо опустить почти
/// в плоскость листа. Расхождение в десять раз означает не перспективу, а то,
/// что кандидат вовсе не лист: обычно это клин, натянутый между двумя
/// случайными сильными линиями — например, между линией сгиба книжки и краем
/// страницы.
fn taper(quad: &Quad) -> f32 {
    let corners = quad.corners();
    let side = |a: Point, b: Point| ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();

    let pairs = [
        (side(corners[0], corners[1]), side(corners[3], corners[2])),
        (side(corners[0], corners[3]), side(corners[1], corners[2])),
    ];

    let mut worst = 1.0f32;
    for (a, b) in pairs {
        let longer = a.max(b);
        if longer < 1e-3 {
            return 0.0;
        }
        worst = worst.min(a.min(b) / longer);
    }
    worst
}

/// Отсеивает кандидатов, которые листом быть не могут ни при какой съёмке.
///
/// Проверка нужна **до** оценки, а не после. Оценка складывает пять признаков,
/// и вырожденная фигура набирает проходной балл на двух из них — поддержке
/// периметра и углах, — если её длинные рёбра случайно легли на сильные линии.
/// Ограничение по площади такие фигуры не ловит: клин во всю высоту кадра
/// перебирает порог в двенадцать процентов с запасом.
fn is_plausible_sheet(quad: &Quad) -> bool {
    taper(quad) >= 0.2
}

fn perimeter(points: &[Point]) -> f32 {
    if points.len() < 2 {
        return 0.0;
    }
    let mut total = 0.0;
    for i in 0..points.len() {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        total += ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
    }
    total
}

/// Упрощение ломаной по Рамеру — Дугласу — Пекеру.
///
/// Алгоритм рекурсивно выбрасывает точки, отстоящие от хорды меньше чем на
/// `epsilon`. На контуре прямоугольного листа выживают ровно четыре вершины —
/// именно они нам и нужны.
fn simplify(points: &[Point], epsilon: f32) -> Vec<Point> {
    if points.len() < 4 {
        return points.to_vec();
    }

    // Контур замкнут, и у него нет естественного начала. Разрезаем его в двух
    // заведомо далёких друг от друга точках и упрощаем каждую половину как
    // обычную незамкнутую ломаную: иначе алгоритм срезал бы угол в месте
    // произвольного «шва».
    let start = 0usize;
    let end = farthest_from(points, start);
    if end == start || end + 1 >= points.len() {
        return simplify_open(points, epsilon);
    }

    // Первая половина идёт от начала до дальней точки.
    let first = simplify_open(&points[start..=end], epsilon);
    // Вторая — от дальней точки обратно к началу.
    let mut wrapped: Vec<Point> = points[end..].to_vec();
    wrapped.push(points[start]);
    let second = simplify_open(&wrapped, epsilon);

    // Стыковочные точки принадлежат обеим половинам, поэтому у каждой
    // отбрасываем последнюю: `end` придёт из второй половины, `start` уже есть
    // в начале первой.
    let mut result: Vec<Point> = first[..first.len().saturating_sub(1)].to_vec();
    result.extend_from_slice(&second[..second.len().saturating_sub(1)]);

    dedup_points(&mut result);
    result
}

fn farthest_from(points: &[Point], index: usize) -> usize {
    let origin = points[index];
    let mut best = index;
    let mut best_distance = -1.0;
    for (i, point) in points.iter().enumerate() {
        let distance = (point.x - origin.x).powi(2) + (point.y - origin.y).powi(2);
        if distance > best_distance {
            best_distance = distance;
            best = i;
        }
    }
    best
}

fn simplify_open(points: &[Point], epsilon: f32) -> Vec<Point> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let first = points[0];
    let last = points[points.len() - 1];

    let mut worst_index = 0;
    let mut worst_distance = 0.0;
    for (i, point) in points.iter().enumerate().take(points.len() - 1).skip(1) {
        let distance = point_line_distance(*point, first, last);
        if distance > worst_distance {
            worst_distance = distance;
            worst_index = i;
        }
    }

    if worst_distance <= epsilon {
        return vec![first, last];
    }

    let mut left = simplify_open(&points[..=worst_index], epsilon);
    let right = simplify_open(&points[worst_index..], epsilon);
    left.pop();
    left.extend(right);
    left
}

fn point_line_distance(point: Point, a: Point, b: Point) -> f32 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length = (dx * dx + dy * dy).sqrt();
    if length < 1e-6 {
        return ((point.x - a.x).powi(2) + (point.y - a.y).powi(2)).sqrt();
    }
    ((point.x - a.x) * dy - (point.y - a.y) * dx).abs() / length
}

fn dedup_points(points: &mut Vec<Point>) {
    points.dedup_by(|a, b| (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5);
    if points.len() > 1 {
        let first = points[0];
        let last = points[points.len() - 1];
        if (first.x - last.x).abs() < 0.5 && (first.y - last.y).abs() < 0.5 {
            points.pop();
        }
    }
}

/// Запасной способ: прямоугольник по границам того, что отличается от фона.
///
/// Годится для сканов с планшета, где лист заполняет кадр, но по краям остаётся
/// чёрная рамка от незакрытой крышки.
fn content_bounds(working: &GrayImage) -> Option<Quad> {
    let (width, height) = working.dimensions();

    // Порог Оцу всегда что-нибудь возвращает, даже на однотонной заливке, где
    // делить нечего. Без проверки реального разброса яркостей мы объявили бы
    // «найденной» рамку на пустом кадре.
    let (darkest, lightest) = working
        .pixels()
        .fold((255u8, 0u8), |(lo, hi), p| (lo.min(p.0[0]), hi.max(p.0[0])));
    if lightest.saturating_sub(darkest) < 40 {
        return None;
    }

    let level = imageproc::contrast::otsu_level(working);

    // Какого цвета фон — спрашиваем у самого снимка, а не решаем заранее.
    //
    // Раньше здесь безусловно искалось светлое: «страница на тёмном фоне».
    // Для снимка с телефона это верно, для сканера — ровно наоборот: крышка
    // белая, и светлое там — весь кадр. На скане фотокарточки, лежащей в углу
    // планшета, рамка получалась во весь лист, после чего отбрасывалась как
    // «весь кадр», и человек оставался вообще без подсказки.
    //
    // Судим по ободку самого изображения: что бы ни лежало в кадре, у краёв
    // почти всегда виден фон.
    let background_is_light = border_mean(working) > level as f32;
    let is_content = |value: u8| {
        if background_is_light {
            value < level
        } else {
            value > level
        }
    };

    // Считаем содержательные точки по строкам и столбцам, а не берём
    // минимум с максимумом напрямую.
    //
    // Прямой минимум раздвигает рамку до первой же пылинки на стекле, а на
    // сканах их всегда россыпь. Проекция с порогом на это не ведётся:
    // одиночная точка не наберёт процента ширины, а край карточки наберёт
    // сразу.
    // Самый ободок снимка в подсчёт не идёт. У скана там почти всегда тёмная
    // кромка планшета — по всей ширине, то есть любой порог она проходит и
    // раздвигает рамку до целого кадра. У снимка с телефона в этой полоске
    // виньетирование, и оно ведёт себя точно так же.
    let band = (width.min(height) / 50).max(2);
    let mut rows = vec![0u32; height as usize];
    let mut cols = vec![0u32; width as usize];
    for (x, y, pixel) in working.enumerate_pixels() {
        if x < band || y < band || x + band >= width || y + band >= height {
            continue;
        }
        if is_content(pixel.0[0]) {
            rows[y as usize] += 1;
            cols[x as usize] += 1;
        }
    }

    let row_floor = (width / 100).max(3);
    let col_floor = (height / 100).max(3);

    let min_y = rows.iter().position(|count| *count >= row_floor)? as u32;
    let max_y = rows.iter().rposition(|count| *count >= row_floor)? as u32;
    let min_x = cols.iter().position(|count| *count >= col_floor)? as u32;
    let max_x = cols.iter().rposition(|count| *count >= col_floor)? as u32;

    if max_x <= min_x + 8 || max_y <= min_y + 8 {
        return None;
    }

    // Рамка во весь кадр означает, что края листа мы так и не нашли, а просто
    // обвели картинку целиком. Честнее признать неудачу, чем выдать это за
    // результат.
    let covered = ((max_x - min_x) as f32 * (max_y - min_y) as f32)
        / (width as f32 * height as f32).max(1.0);
    if covered > 0.97 {
        return None;
    }

    Some(Quad {
        top_left: Point::new(min_x as f32, min_y as f32),
        top_right: Point::new(max_x as f32, min_y as f32),
        bottom_right: Point::new(max_x as f32, max_y as f32),
        bottom_left: Point::new(min_x as f32, max_y as f32),
    })
}

/// Средняя яркость ободка изображения.
///
/// Ободок — самая надёжная проба фона: документ кладут в середину кадра, а не
/// впритык к краю, и даже когда он занимает почти весь снимок, у краёв
/// остаётся полоска того, на чём он лежит.
fn border_mean(working: &GrayImage) -> f32 {
    let (width, height) = working.dimensions();
    let band = (width.min(height) / 40).max(2);

    let mut total = 0.0f32;
    let mut count = 0usize;
    for (x, y, pixel) in working.enumerate_pixels() {
        let at_border =
            x < band || y < band || x + band >= width || y + band >= height;
        if at_border {
            total += pixel.0[0] as f32;
            count += 1;
        }
    }

    if count == 0 {
        128.0
    } else {
        total / count as f32
    }
}

/// Рисует найденную рамку поверх снимка — для предпросмотра в интерфейсе.
// ---------------------------------------------------------------------------
// Диагностика
// ---------------------------------------------------------------------------

/// Рассказывает, что именно увидел поиск границ.
///
/// Нужна не для работы программы, а для разбора настоящих снимков, на которых
/// автоматика ошиблась. По одной итоговой рамке понять причину нельзя: она
/// одинаково выглядит и когда подходящего кандидата не нашлось вовсе, и когда
/// он нашёлся, но проиграл отбор. Здесь видно и то, и другое — с разбивкой по
/// признакам.
///
/// Пользуется ей `tests/hardware.rs`, тест `boundary_on_a_real_file`.
pub fn explain_boundaries(image: &DynamicImage) -> String {
    use std::fmt::Write as _;

    let gray = image.to_luma8();
    let working = downscale_gray(&gray, WORKING_SIZE);
    let edges = edge_map(&working);
    let radius = edge_radius(image.width() as f32 / working.width().max(1) as f32);

    let mut out = String::new();
    let _ = writeln!(
        out,
        "рабочая копия: {}×{}",
        working.width(),
        working.height()
    );

    let level = imageproc::contrast::otsu_level(&working);
    let ring = border_mean(&working);
    let _ = writeln!(
        out,
        "порог Оцу: {level}, яркость ободка: {ring:.0} → фон {}",
        if ring > level as f32 { "светлый" } else { "тёмный" }
    );

    match content_bounds(&working) {
        Some(quad) => {
            let ratio = quad.area() / (working.width() * working.height()) as f32;
            let _ = writeln!(
                out,
                "по содержимому: {:.0},{:.0} — {:.0},{:.0} ({:.1}% кадра)",
                quad.top_left.x,
                quad.top_left.y,
                quad.bottom_right.x,
                quad.bottom_right.y,
                ratio * 100.0
            );
        }
        None => {
            let _ = writeln!(out, "по содержимому: ничего");
        }
    }

    let contours = find_quads(&working);
    let hough = hough_quads(&working, &edges);
    let _ = writeln!(
        out,
        "кандидатов: по контурам {}, по прямым {}",
        contours.len(),
        hough.len()
    );

    let mut scored: Vec<(f32, Quad)> = contours
        .into_iter()
        .chain(hough)
        .filter(|quad| quad.is_convex() && is_plausible_sheet(quad))
        .map(|quad| (score(&quad, &edges, &working, radius), quad))
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let _ = writeln!(out, "прошли отбор формы: {}", scored.len());
    for (value, quad) in scored.iter().take(5) {
        let ratio = quad.area() / (working.width() * working.height()) as f32;
        let _ = writeln!(
            out,
            "  {value:.3} = 0.40*{:.2} + 0.20*{:.2} + 0.15*{:.2} + 0.15*{:.2} + 0.10*{:.2}              | {:.1}% кадра, {:.0},{:.0}—{:.0},{:.0}",
            perimeter_support(quad, &edges, radius),
            border_contrast(quad, &working),
            angle_score(quad),
            area_score(quad, &working),
            aspect_score(quad),
            ratio * 100.0,
            quad.top_left.x,
            quad.top_left.y,
            quad.bottom_right.x,
            quad.bottom_right.y
        );
    }
    let _ = writeln!(out, "проходной балл: {MIN_SCORE}");

    out
}

pub fn draw_boundary(image: &DynamicImage, quad: Quad, thickness: u32) -> DynamicImage {
    let mut canvas = image.to_rgb8();
    let corners = quad.corners();
    let colour = image::Rgb([56u8, 189, 248]);

    for i in 0..4 {
        draw_thick_line(&mut canvas, corners[i], corners[(i + 1) % 4], colour, thickness);
    }
    DynamicImage::ImageRgb8(canvas)
}

fn draw_thick_line(
    canvas: &mut image::RgbImage,
    from: Point,
    to: Point,
    colour: image::Rgb<u8>,
    thickness: u32,
) {
    let offset = thickness as i32 / 2;
    for dy in -offset..=offset {
        for dx in -offset..=offset {
            imageproc::drawing::draw_line_segment_mut(
                canvas,
                (from.x + dx as f32, from.y + dy as f32),
                (to.x + dx as f32, to.y + dy as f32),
                colour,
            );
        }
    }
}

/// Оценивает, насколько снимок пригоден для распознавания.
///
/// Смазанные кадры — главная причина плохого OCR, и заметить это лучше сразу,
/// а не после того, как распознавание выдаст мусор. Резкость оцениваем по
/// дисперсии лапласиана: у чёткого снимка перепады яркости между соседними
/// пикселями резкие, у смазанного — сглаженные.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QualityReport {
    pub sharpness: f32,
    pub brightness: f32,
    pub is_blurry: bool,
    pub is_too_dark: bool,
    /// Разброс яркости по странице: насколько она вообще не пустая.
    pub contrast: f32,
    /// Доля выбитых в белое мест: блик от вспышки или лампы.
    pub glare: f32,
    /// Строк текста, найденных на странице.
    pub text_lines: usize,
    /// Есть ли на странице что читать.
    pub has_text: bool,
    /// Блики есть — часть текста могла выгореть.
    pub is_glare: bool,
    pub warnings: Vec<String>,
}

pub fn assess_quality(image: &DynamicImage) -> QualityReport {
    let gray = downscale_gray(&image.to_luma8(), 600);
    let (width, height) = gray.dimensions();

    let mut sum = 0.0f64;
    let mut squares = 0.0f64;
    let mut laplacian = Vec::with_capacity((width * height) as usize);

    for y in 1..height.saturating_sub(1) {
        for x in 1..width.saturating_sub(1) {
            let centre = gray.get_pixel(x, y).0[0] as f32;
            let value = 4.0 * centre
                - gray.get_pixel(x - 1, y).0[0] as f32
                - gray.get_pixel(x + 1, y).0[0] as f32
                - gray.get_pixel(x, y - 1).0[0] as f32
                - gray.get_pixel(x, y + 1).0[0] as f32;
            laplacian.push(value);
        }
    }
    for pixel in gray.pixels() {
        let value = pixel.0[0] as f64;
        sum += value;
        squares += value * value;
    }

    let brightness = (sum / (width * height).max(1) as f64) as f32;
    // Разброс яркости: у пустой страницы он около нуля, у страницы с текстом —
    // десятки. Это и есть ответ на вопрос «есть ли тут что читать», не требующий
    // ни модели, ни распознавания.
    let mean = sum / (width * height).max(1) as f64;
    let contrast = (squares / (width * height).max(1) as f64 - mean * mean)
        .max(0.0)
        .sqrt() as f32;
    let sharpness = if laplacian.is_empty() {
        0.0
    } else {
        let mean = laplacian.iter().sum::<f32>() / laplacian.len() as f32;
        laplacian.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / laplacian.len() as f32
    };

    // Порог подобран по практике: ниже сотни текст на снимке уже плывёт.
    let is_blurry = sharpness < 100.0;
    let is_too_dark = brightness < 60.0;

    // Выбитые в белое места: пиксель потерял оттенок, каналы упёрлись в
    // предел. Обычная белая бумага снимается в 240…250, и в выбитые места
    // попадает только настоящий блик от вспышки или лампы.
    let rgb = image.to_rgb8();
    let blown = rgb
        .pixels()
        .filter(|pixel| {
            let luma = (pixel.0[0] as u32 + pixel.0[1] as u32 + pixel.0[2] as u32) / 3;
            luma >= 254
        })
        .count();
    let glare = blown as f32 / (rgb.width() * rgb.height()).max(1) as f32;
    let is_glare = glare > 0.02;

    // Строки текста: считаются по чернильным полосам, без моделей и без
    // распознавания — их достаточно, чтобы понять, есть ли на странице что
    // читать.
    let text_lines = super::dewarp::count_text_lines(&gray);
    let has_text = text_lines > 0;

    let mut warnings = Vec::new();
    if is_blurry {
        warnings.push(
            "Снимок смазан — распознавание текста даст много ошибок. Переснимите с упором \
             или при более ярком свете."
                .into(),
        );
    }
    if is_too_dark {
        warnings.push("Снимок тёмный: добавьте света или включите фильтр очистки фона.".into());
    }
    if brightness > 235.0 {
        warnings.push("Снимок пересвечен: часть текста может быть потеряна.".into());
    }
    if is_glare {
        warnings.push(
            "На снимке есть блики — текст под ними мог выгореть. Поверните лист и снимите заново."
                .into(),
        );
    }
    if !has_text {
        warnings.push(
            "Текста на снимке не найдено — проверьте, что в кадр попал весь лист.".into(),
        );
    }

    QualityReport {
        sharpness,
        brightness,
        is_blurry,
        is_too_dark,
        contrast,
        glare,
        text_lines,
        has_text,
        is_glare,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    /// Рисуем светлый «лист» на тёмном фоне и проверяем, что углы нашлись.
    #[test]
    fn detects_a_sheet_on_contrasting_background() {
        let mut canvas = RgbImage::from_pixel(600, 800, image::Rgb([25u8, 25, 30]));
        for y in 80..720 {
            for x in 60..540 {
                canvas.put_pixel(x, y, image::Rgb([245u8, 245, 240]));
            }
        }
        let image = DynamicImage::ImageRgb8(canvas);

        let result = detect_boundaries(&image);
        assert!(result.detected, "границы должны находиться: {:?}", result.note);

        // Углы должны попасть примерно в заданный прямоугольник.
        let quad = result.quad;
        assert!((quad.top_left.x - 60.0).abs() < 25.0, "{quad:?}");
        assert!((quad.top_left.y - 80.0).abs() < 25.0, "{quad:?}");
        assert!((quad.bottom_right.x - 540.0).abs() < 25.0, "{quad:?}");
        assert!((quad.bottom_right.y - 720.0).abs() < 25.0, "{quad:?}");
    }

    /// Разворот книжки: тёмная линия сгиба по середине не должна уводить
    /// отбор в клин.
    ///
    /// Случай с живого снимка военного билета. Документ занимает почти весь
    /// кадр, фон тёмный, а по середине идёт глубокая тень сгиба — линия
    /// сильнее, чем внешний край страницы. Хаф находит её уверенно, и из неё
    /// вместе с краем кадра собирается длинный узкий клин.
    ///
    /// Побеждал такой клин на двух признаках: длинные рёбра ложились на
    /// сильные линии (поддержка периметра), углы у него близки к прямым. А
    /// два ограничения его пропускали. Площадь — потому что клин во всю
    /// высоту кадра перебирает двенадцать процентов. Пропорции — потому что
    /// они считались по **средним** сторонам, а у клина с верхом в десять
    /// точек и низом в двести среднее выходит ровно как у нормального листа.
    #[test]
    fn a_book_fold_does_not_turn_the_boundary_into_a_wedge() {
        let mut canvas = RgbImage::from_pixel(700, 500, image::Rgb([18u8, 18, 22]));
        // Разворот: две светлые страницы почти во весь кадр.
        for y in 40..460 {
            for x in 50..650 {
                canvas.put_pixel(x, y, image::Rgb([238u8, 236, 228]));
            }
        }
        // Линия сгиба — узкая, но очень тёмная и через весь разворот.
        for y in 40..460 {
            for x in 346..354 {
                canvas.put_pixel(x, y, image::Rgb([30u8, 28, 32]));
            }
        }
        // Печатный текст на обеих страницах: он даёт края сильнее, чем сам
        // край листа, — ровно как на настоящем снимке.
        for block in [90u32, 180, 270, 360] {
            for y in block..block + 26 {
                for x in 80..320 {
                    canvas.put_pixel(x, y, image::Rgb([40u8, 40, 45]));
                }
                for x in 380..620 {
                    canvas.put_pixel(x, y, image::Rgb([40u8, 40, 45]));
                }
            }
        }

        let result = detect_boundaries(&DynamicImage::ImageRgb8(canvas));
        let quad = result.quad;

        // Главное — не точность до пикселя, а то, что фигура осталась
        // листом: противоположные стороны сопоставимы.
        assert!(
            taper(&quad) >= 0.5,
            "рамка выродилась в клин: {quad:?}, сходимость сторон {}",
            taper(&quad)
        );

        // И что она накрывает разворот, а не половину.
        let area_ratio = quad.area() / (700.0 * 500.0);
        assert!(
            area_ratio > 0.5,
            "рамка накрыла лишь {:.0}% кадра: {quad:?}",
            area_ratio * 100.0
        );
    }

    /// Клин обязан проигрывать честному прямоугольнику по оценке пропорций.
    ///
    /// Проверка на самой оценке, без картинки: она фиксирует то самое место,
    /// где среднее по противоположным сторонам скрывало вырождение.
    #[test]
    fn a_wedge_scores_worse_than_a_rectangle() {
        let rectangle = Quad::from_unordered([
            Point::new(50.0, 40.0),
            Point::new(650.0, 40.0),
            Point::new(650.0, 460.0),
            Point::new(50.0, 460.0),
        ]);
        // Верх в десять точек, низ в двести: среднее то же, что у листа.
        let wedge = Quad::from_unordered([
            Point::new(340.0, 40.0),
            Point::new(350.0, 40.0),
            Point::new(450.0, 460.0),
            Point::new(250.0, 460.0),
        ]);

        assert!(
            aspect_score(&rectangle) > aspect_score(&wedge) * 3.0,
            "прямоугольник {} против клина {}",
            aspect_score(&rectangle),
            aspect_score(&wedge)
        );
        assert!(is_plausible_sheet(&rectangle), "лист обязан проходить отбор");
        assert!(!is_plausible_sheet(&wedge), "клин обязан отсеиваться до оценки");
    }

    /// Главная причина переделки: контрастный текстовый блок внутри листа
    /// даёт края сильнее, чем сам край листа.
    ///
    /// Прежний отбор — «самый крупный выпуклый четырёхугольник» — на таком
    /// снимке регулярно обводил именно блок текста: его контур замкнут и
    /// находится при любом пороге, а бледный край листа рассыпается. Оценка
    /// различает их по перепаду яркости через границу: у листа снаружи темнее,
    /// у текстового блока — светлее.
    #[test]
    fn prefers_the_sheet_over_a_contrasting_text_block_inside_it() {
        // Светло-серый стол, чуть более светлый лист (край слабый) и чёрный
        // блок текста внутри (край сильный).
        let mut canvas = RgbImage::from_pixel(600, 800, image::Rgb([190u8, 190, 192]));
        for y in 80..720 {
            for x in 60..540 {
                canvas.put_pixel(x, y, image::Rgb([245u8, 245, 242]));
            }
        }
        for y in 160..600 {
            for x in 120..480 {
                canvas.put_pixel(x, y, image::Rgb([20u8, 20, 20]));
            }
        }

        let result = detect_boundaries(&DynamicImage::ImageRgb8(canvas));
        assert!(result.detected, "границы должны находиться: {:?}", result.note);

        let quad = result.quad;
        assert!(
            (quad.top_left.x - 60.0).abs() < 30.0 && (quad.top_left.y - 80.0).abs() < 30.0,
            "обведён должен быть лист, а не текст внутри него: {quad:?}"
        );
        assert!(
            (quad.bottom_right.x - 540.0).abs() < 30.0
                && (quad.bottom_right.y - 720.0).abs() < 30.0,
            "обведён должен быть лист, а не текст внутри него: {quad:?}"
        );
    }

    /// Лист, снятый под углом: стороны непараллельны, углы не прямые.
    #[test]
    fn finds_a_sheet_photographed_at_an_angle() {
        let mut canvas = RgbImage::from_pixel(640, 800, image::Rgb([30u8, 30, 34]));
        // Трапеция: верх уже низа — так выглядит лист, снятый сверху под углом.
        let (top_left, top_right) = (150.0f32, 470.0f32);
        let (bottom_left, bottom_right) = (70.0f32, 560.0f32);
        let (top, bottom) = (120.0f32, 700.0f32);

        for y in top as u32..bottom as u32 {
            let t = (y as f32 - top) / (bottom - top);
            let left = top_left + (bottom_left - top_left) * t;
            let right = top_right + (bottom_right - top_right) * t;
            for x in left as u32..right as u32 {
                canvas.put_pixel(x, y, image::Rgb([242u8, 242, 238]));
            }
        }

        let result = detect_boundaries(&DynamicImage::ImageRgb8(canvas));
        assert!(result.detected, "границы должны находиться: {:?}", result.note);

        let quad = result.quad;
        assert!(
            (quad.top_left.x - top_left).abs() < 35.0 && (quad.top_left.y - top).abs() < 35.0,
            "верхний левый угол уехал: {quad:?}"
        );
        assert!(
            (quad.bottom_right.x - bottom_right).abs() < 35.0
                && (quad.bottom_right.y - bottom).abs() < 35.0,
            "нижний правый угол уехал: {quad:?}"
        );
    }

    /// Детерминированный шум: тесты не должны зависеть от генератора
    /// случайных чисел и от того, в каком порядке их запустили.
    fn noise(x: u32, y: u32, amplitude: i32) -> i32 {
        let mut value = x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663);
        value ^= value >> 13;
        value = value.wrapping_mul(0x5bd1_e995);
        value ^= value >> 15;
        (value % (2 * amplitude as u32 + 1)) as i32 - amplitude
    }

    fn shade(base: [u8; 3], delta: i32) -> image::Rgb<u8> {
        image::Rgb(base.map(|value| (value as i32 + delta).clamp(0, 255) as u8))
    }

    /// Белый лист на светлом столе — тот самый случай, где прежде рамку
    /// ставил запасной путь по содержимому, то есть обводил текст.
    ///
    /// Разница по яркости — около пятнадцати уровней, у стола шум и лёгкое
    /// виньетирование, у листа мягкая тень снизу и справа. Всё то, что
    /// бывает на снимке с телефона и чего не было в синтетике прежде.
    fn white_sheet_on_a_light_table(table: [u8; 3], sheet: [u8; 3]) -> DynamicImage {
        let (width, height) = (800u32, 1000u32);
        let (left, top, right, bottom) = (120u32, 140u32, 680u32, 880u32);
        let canvas = RgbImage::from_fn(width, height, |x, y| {
            let inside = x >= left && x < right && y >= top && y < bottom;
            if inside {
                // Строки текста — сильнее края листа, как на настоящем снимке.
                let row = (y - top) % 48;
                let is_text = y > top + 80 && y < bottom - 80 && x > left + 60 && x < right - 60 && row < 12;
                if is_text {
                    return image::Rgb([48, 48, 52]);
                }
                return shade(sheet, noise(x, y, 2));
            }
            // Мягкая тень листа: снизу и справа, на шесть точек, до восьми уровней.
            let shadow_right = x >= right && x < right + 6 && y > top + 6 && y < bottom + 6;
            let shadow_bottom = y >= bottom && y < bottom + 6 && x > left + 6 && x < right + 6;
            let shadow = if shadow_right || shadow_bottom { -8 } else { 0 };
            // Виньетирование: к краям кадра чуть темнее.
            let dx = x as f32 / width as f32 - 0.5;
            let dy = y as f32 / height as f32 - 0.5;
            let vignette = -((dx * dx + dy * dy) * 24.0) as i32;
            shade(table, noise(x, y, 3) + shadow + vignette)
        });
        DynamicImage::ImageRgb8(canvas)
    }

    fn assert_sheet_found(result: &BoundaryResult) {
        assert_eq!(
            result.source,
            BoundarySource::Algorithmic,
            "край листа обязан найтись по краю, а не по содержимому: {result:?}"
        );
        let quad = result.quad;
        assert!(
            (quad.top_left.x - 120.0).abs() < 20.0 && (quad.top_left.y - 140.0).abs() < 20.0,
            "верхний левый угол уехал: {quad:?}"
        );
        assert!(
            (quad.bottom_right.x - 680.0).abs() < 20.0 && (quad.bottom_right.y - 880.0).abs() < 20.0,
            "нижний правый угол уехал: {quad:?}"
        );
    }

    #[test]
    fn finds_a_white_sheet_on_a_light_grey_table() {
        let image = white_sheet_on_a_light_table([228, 227, 224], [244, 244, 241]);
        assert_sheet_found(&detect_boundaries(&image));
    }

    /// Лист и стол одной яркости, но стол тёплый — дерево, — а бумага
    /// нейтральная. По одной яркости их не различить вовсе.
    #[test]
    fn finds_a_white_sheet_on_a_warm_table_of_the_same_brightness() {
        let image = white_sheet_on_a_light_table([240, 230, 214], [236, 236, 235]);
        assert_sheet_found(&detect_boundaries(&image));
    }

    #[test]
    fn falls_back_to_full_frame_on_blank_input() {
        let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(
            200,
            200,
            image::Rgb([128u8, 128, 128]),
        ));
        let result = detect_boundaries(&image);
        assert!(!result.detected);
        assert!(result.note.is_some());
        assert_eq!(result.quad, Quad::full_frame(200, 200));
    }

    #[test]
    fn simplify_reduces_rectangle_to_four_corners() {
        // Плотный контур прямоугольника.
        let mut points = Vec::new();
        for x in 0..=100 {
            points.push(Point::new(x as f32, 0.0));
        }
        for y in 1..=60 {
            points.push(Point::new(100.0, y as f32));
        }
        for x in (0..100).rev() {
            points.push(Point::new(x as f32, 60.0));
        }
        for y in (1..60).rev() {
            points.push(Point::new(0.0, y as f32));
        }

        let simplified = simplify(&points, 3.0);
        assert_eq!(
            simplified.len(),
            4,
            "прямоугольник должен свестись к четырём вершинам, получили {simplified:?}"
        );
    }

    #[test]
    fn blurry_image_is_flagged() {
        // Равномерная заливка — предельный случай отсутствия деталей.
        let flat = DynamicImage::ImageRgb8(RgbImage::from_pixel(
            300,
            300,
            image::Rgb([200u8, 200, 200]),
        ));
        let report = assess_quality(&flat);
        assert!(report.is_blurry);
        assert!(!report.warnings.is_empty());
    }
    /// Рисует светлый лист на тёмном фоне — случай, где математика уверена.
    fn a_contrasting_sheet() -> DynamicImage {
        let mut canvas = RgbImage::from_pixel(600, 800, image::Rgb([25u8, 25, 30]));
        for y in 80..720 {
            for x in 60..540 {
                canvas.put_pixel(x, y, image::Rgb([245u8, 245, 240]));
            }
        }
        DynamicImage::ImageRgb8(canvas)
    }

    /// Оценка обязана выходить наружу, а не теряться внутри отбора.
    ///
    /// До этого `score` считался и тут же выбрасывался, и режим «Умный»
    /// сравнивать было не с чем. Ноль в этом поле означал бы, что уверенности
    /// нет вовсе, — а лист на контрастном фоне узнаётся уверенно.
    #[test]
    fn a_confident_find_reports_its_score() {
        let result = detect_boundaries(&a_contrasting_sheet());
        assert_eq!(result.source, BoundarySource::Algorithmic);
        assert!(
            result.score >= MIN_SCORE,
            "оценка {} ниже проходной {MIN_SCORE}",
            result.score
        );
    }

    /// «Только обычный» — это ровно алгоритмический движок, без довесков.
    #[test]
    fn basic_only_is_the_algorithmic_engine_itself() {
        let image = a_contrasting_sheet();
        let direct = detect_boundaries(&image);
        let through_mode = detect(&image, DetectMode::BasicOnly);
        assert_eq!(through_mode.source, direct.source);
        assert_eq!(through_mode.quad, direct.quad);
    }

    /// Без модели «Умный» режим — это математика, ответ в ответ.
    ///
    /// Сеть в нём спрашивают первой, и отказ «модели нет» не должен ни
    /// сменить источник, ни потерять рамку, ни оставить приписку про модель.
    #[test]
    fn auto_without_a_model_is_the_algorithmic_engine() {
        // Где модель скачана, ответит сеть — и это верное поведение.
        if crate::scan::neural::is_installed() {
            return;
        }
        let image = a_contrasting_sheet();
        let result = detect(&image, DetectMode::Auto);
        let direct = detect_boundaries(&image);
        assert_eq!(result.source, BoundarySource::Algorithmic);
        assert_eq!(result.quad, direct.quad);
        assert_eq!(result.note, direct.note);
    }

    /// При выключенном ИИ «Умный» режим — это ровно математика.
    ///
    /// Сеть при этом не запускается вовсе: ответ совпадает с «только
    /// обычный» до последнего пикселя, а не «похож».
    #[test]
    fn with_ai_off_the_auto_mode_is_the_algorithmic_engine() {
        let image = a_contrasting_sheet();
        let auto = detect_with(&image, DetectMode::Auto, false);
        let basic = detect_with(&image, DetectMode::BasicOnly, false);
        let direct = detect_boundaries(&image);
        assert_eq!(auto.source, direct.source);
        assert_eq!(auto.quad, direct.quad);
        assert_eq!(auto.note, direct.note);
        assert_eq!(auto.source, basic.source);
        assert_eq!(auto.quad, basic.quad);
    }

    /// «Только ИИ» при выключенном ИИ объясняет, почему рамки не будет:
    /// молчаливый откат выглядел бы как поломка сканера.
    #[test]
    fn with_ai_off_the_ai_only_mode_explains_itself() {
        let result = detect_with(&a_contrasting_sheet(), DetectMode::AiOnly, false);
        assert!(!result.detected);
        assert_eq!(result.source, BoundarySource::FullFrame);
        let note = result.note.expect("отказ обязан быть объяснён");
        assert!(note.contains("ИИ выключен"), "невнятное объяснение: {note}");
    }

    /// «Только ИИ» без модели обязан сказать об этом, а не подсунуть рамку
    /// во весь кадр молча.
    ///
    /// Тихий откат здесь был бы худшим из исходов: человек выбрал режим
    /// осознанно, получил бы результат обычного поиска и решил, что ИИ
    /// работает именно так.
    #[test]
    fn ai_only_without_a_model_explains_itself() {
        // На машине, где модель скачана, проверять нечего: там сеть ответит
        // по-настоящему. Условие оставлено явным, чтобы тест не выглядел
        // проходящим по недоразумению.
        if crate::scan::neural::is_installed() {
            return;
        }
        let result = detect(&a_contrasting_sheet(), DetectMode::AiOnly);
        assert!(!result.detected);
        assert_eq!(result.source, BoundarySource::FullFrame);
        let note = result.note.expect("отказ обязан быть объяснён");
        assert!(note.contains("Модели"), "невнятное объяснение: {note}");
    }

    /// Подтверждение края взвешивается расстоянием, а не считается «есть или
    /// нет»: рамка, смещённая от края листа, прежде получала полный голос и
    /// выигрывала отбор так же, как рамка, лежащая на самом краю.
    #[test]
    fn the_edge_support_falls_with_the_distance() {
        let mut edges = GrayImage::new(40, 40);
        for y in 0..40 {
            edges.put_pixel(11, y, image::Luma([255]));
        }
        assert_eq!(edge_support(&edges, 11.0, 20.0, 4), 1.0, "край в точке");
        let near = edge_support(&edges, 13.0, 20.0, 4);
        let far = edge_support(&edges, 15.0, 20.0, 4);
        assert!(near > far, "в двух пикселях {near}, в четырёх {far}");
        assert_eq!(edge_support(&edges, 30.0, 20.0, 4), 0.0, "края рядом нет");
    }

    /// Окно поиска края соразмерно разрешению исходника: уменьшенная копия
    /// одна и та же, а размытый край в ней тем тоньше, чем сильнее
    /// уменьшение. Одно окно в пикселях копии означало бы разную
    /// терпимость, и рамка уезжала бы на десятки пикселей.
    #[test]
    fn the_edge_window_shrinks_with_a_stronger_reduction() {
        assert!(edge_radius(5.0) < edge_radius(1.0));
        assert!(edge_radius(1.0) >= 2, "окно не может быть нулевым");
        assert!(edge_radius(5.0) >= 2, "окно не может быть нулевым");
    }

    /// Подгонка обязана притянуть сторону к настоящему краю листа.
    ///
    /// Раньше углы снимались с контура, и стояли они там, где контур повернул,
    /// — то есть с точностью до пикселя сетки. На уменьшенной копии в 800
    /// пикселей это до нескольких пикселей оригинала, а обрезка по такому углу
    /// срезает край листа.
    #[test]
    fn the_refinement_pulls_the_side_onto_the_real_edge() {
        let mut canvas = RgbImage::from_pixel(600, 800, image::Rgb([25u8, 25, 30]));
        for y in 80..720 {
            for x in 60..540 {
                canvas.put_pixel(x, y, image::Rgb([245u8, 245, 240]));
            }
        }
        let gray = image::imageops::grayscale(&canvas);

        // Рамка намеренно сдвинута внутрь листа на шесть пикселей.
        let shifted = Quad {
            top_left: Point::new(66.0, 86.0),
            top_right: Point::new(534.0, 86.0),
            bottom_right: Point::new(534.0, 714.0),
            bottom_left: Point::new(66.0, 714.0),
        };
        let refined = refine_in(&gray, &shifted);

        assert!(
            (refined.top_left.x - 60.0).abs() < 3.0,
            "левая сторона не притянулась к краю: {refined:?}"
        );
        assert!(
            (refined.top_left.y - 80.0).abs() < 3.0,
            "верхняя сторона не притянулась к краю: {refined:?}"
        );
        assert!(
            (refined.bottom_right.x - 540.0).abs() < 3.0
                && (refined.bottom_right.y - 720.0).abs() < 3.0,
            "нижняя правая сторона не притянулась к краю: {refined:?}"
        );
    }

    /// Подгонка не должна ничьи углы уводить дальше прежних.
    ///
    /// На пустом месте подгонять нечего: края нет, и подгонка обязана вернуть
    /// прежнюю рамку, а не выдумать новую.
    #[test]
    fn the_refinement_leaves_a_frame_without_an_edge_alone() {
        let gray = GrayImage::from_pixel(400, 400, image::Luma([128]));
        let quad = Quad {
            top_left: Point::new(40.0, 50.0),
            top_right: Point::new(360.0, 50.0),
            bottom_right: Point::new(360.0, 350.0),
            bottom_left: Point::new(40.0, 350.0),
        };
        assert_eq!(refine_in(&gray, &quad), quad, "пустое место не имеет края");
    }

    /// Подгонка не должна хватать за строчки текста рядом с краем.
    ///
    /// Знак перепада на краю листа по всей стороне один, а у строчки — другой:
    /// текст темнее бумаги, и переход в него идёт в ту же сторону, что и
    /// переход с бумаги на фон, — но он внутри листа, а не на его краю.
    /// Поэтому подгонка ищет край по знаку перехода и по всей длине стороны
    /// сразу: строчка займёт несколько точек, а не всю сторону.
    #[test]
    fn the_refinement_does_not_grab_a_text_line() {
        let mut canvas = RgbImage::from_pixel(600, 800, image::Rgb([25u8, 25, 30]));
        for y in 80..720 {
            for x in 60..540 {
                canvas.put_pixel(x, y, image::Rgb([245u8, 245, 240]));
            }
        }
        // Тёмная полоса в десяти пикселях от левого края — будто строка.
        for y in 100..700 {
            for x in 70..74 {
                canvas.put_pixel(x, y, image::Rgb([40u8, 40, 40]));
            }
        }
        let gray = image::imageops::grayscale(&canvas);

        let shifted = Quad {
            top_left: Point::new(66.0, 86.0),
            top_right: Point::new(534.0, 86.0),
            bottom_right: Point::new(534.0, 714.0),
            bottom_left: Point::new(66.0, 714.0),
        };
        let refined = refine_in(&gray, &shifted);

        assert!(
            (refined.top_left.x - 60.0).abs() < 3.0,
            "подгонка взяла строчку вместо края: {refined:?}"
        );
    }

}
