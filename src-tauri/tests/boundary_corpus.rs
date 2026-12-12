//! Поиск границ листа на публичных наборах с разметкой углов.
//!
//! Модульные тесты `scan::detect` проверяют движки на придуманных снимках:
//! белый лист на сером столе, лист на тёплом дереве. Это проверка того, что
//! известные случаи не сломались, но не мера точности: придуманный снимок
//! придуман под движок. Здесь углы, найденные каждым режимом
//! (`DetectMode::{BasicOnly, AiOnly, Auto}`), сверяются с чужой разметкой.
//!
//! Наборы — только публичные; документы пользователя для этого не годятся
//! вовсе (личные данные). Каждый необязателен, берётся тот, чья переменная
//! задана:
//!
//! * **MIDV-500** (CC BY-SA 2.5) — удостоверения, снятые на два телефона в
//!   пяти условиях: на столе, на клавиатуре, в руке, частично за кадром, среди
//!   хлама. Группа — условие.
//! * **SmartDoc 2015, Challenge 1** (CC BY 4.0) — листы A4 в видео с
//!   телефона на пяти фонах; пятый — с загромождением и перекрытиями. Группа —
//!   фон.
//! * **«A New Image Dataset for Document Corner Localization»** (Dizaj, 2020,
//!   Mendeley Data x3nm4cxr83, CC BY 4.0) — снимки документов с телефона.
//!   Группа — телефон.
//!
//! **Числа сети на MIDV-500 и SmartDoc завышены**, и это не оговорка для
//! порядка. DocCornerNet обучена на DocCornerDataset, а в нём есть оба набора
//! (MIDV-500 около 9400 кадров, SmartDoc около 1380, плюс MIDV-2019). Кадры
//! одного ролика почти одинаковы, так что разделение train/test внутри набора
//! от этого не спасает. Набор Mendeley в карточке DocCornerDataset не значится
//! — но около двадцати тысяч её изображений карточка по источникам не
//! расписывает, так что полной независимости это не доказывает. Математика ни
//! на чём не обучалась, и её числа честны на всех трёх.
//!
//! Что меряется, для каждого набора, группы и режима:
//!
//! * **найдено** — доля кадров, где движок сказал «нашёл» (`detected`);
//! * **верно** — доля кадров с IoU рамки не ниже 0,9: «нашёл» не значит «нашёл
//!   лист»;
//! * **IoU** — пересечение рамки с разметкой к объединению, на плоскости
//!   снимка, по **всем** кадрам: не найдено — значит, рамка во весь кадр, и
//!   именно её человек и увидит;
//! * **ошибка угла** — расстояние от найденного угла до размеченного, в
//!   пикселях исходного снимка и в долях диагонали листа по разметке
//!   (средней из двух); медиана и 90-я перцентиль по всем углам **найденных**
//!   кадров. Углы сопоставляются с точностью до поворота: разметка нумерует
//!   углы документа, а движок — углы снимка, и у листа, лежащего боком, «левый
//!   верхний» у них разный;
//! * **время** — сам поиск границ на рабочей копии (`session::working_copy`),
//!   без чтения файла. Сборка отладочная: зависимости с `opt-level = 2`, свой
//!   код без оптимизации, — в выпуске будет быстрее;
//! * **уверенность сети** — только в покадровом отчёте: что сеть ответила на
//!   кадре без всякого порога, и IoU этого ответа без доводки углов. Режимы
//!   порог применяют сами, а подбирать порог «авто» (`AUTO_NEURAL_CONFIDENCE`)
//!   можно лишь по ответам, которые он отвергнет.
//!
//! Кадр ищется тем же путём, что и в окне сканера (`session::analyse`):
//! `geometry::open_photo` (с поворотом из EXIF), одно уменьшение до рабочей
//! копии, `detect::detect`. Модель для сети берётся из каталога моделей; если
//! её нет, тест скачивает DocCornerNet (1,8 МБ) — поэтому `APPDATA` на время
//! прогона стоит подменить, чтобы не трогать модели самого человека.
//!
//! Запуск:
//!
//! ```text
//! cargo test --test boundary_corpus -- --ignored --nocapture
//! ```
//!
//! Переменные окружения (без единого набора тест пропускается с пояснением):
//! * `MARINPDF_BOUNDARY_MIDV500` — подвыборка MIDV-500 в раскладке архивов:
//!   `<тип>/images/<ролик>/<кадр>.tif` и `<тип>/ground_truth/<ролик>/<кадр>.json`;
//! * `MARINPDF_BOUNDARY_SMARTDOC` — подвыборка SmartDoc 2015 Ch1: кадры
//!   `backgroundNN/<документ>/frame_NNNN.jpeg` и `metadata.csv.gz` рядом;
//! * `MARINPDF_BOUNDARY_MENDELEY` — снимки `NNNN.jpg` и разметка `NNNN.csv`;
//! * `MARINPDF_BOUNDARY_REPORT` — куда записать покадровый отчёт TSV; сводка
//!   ложится рядом, с суффиксом `-summary`;
//! * `MARINPDF_BOUNDARY_MODES` — какие режимы мерить, через запятую из
//!   `basic`, `ai`, `auto` (по умолчанию все три).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use marinpdf_lib::scan::detect::{self, BoundarySource, DetectMode};
use marinpdf_lib::scan::geometry::{self, Point};
use marinpdf_lib::scan::{neural, session};

/// IoU, начиная с которого рамка считается верной. Порог тот же, что в
/// разборах SmartDoc: ниже него выпрямленный лист уже заметно срезан или
/// прихватывает стол.
const CORRECT_IOU: f64 = 0.9;

/// Один размеченный кадр.
struct Sample {
    dataset: &'static str,
    group: String,
    name: String,
    path: PathBuf,
    truth: [Point; 4],
    /// Лист по построению набора лежит в кадре целиком, и разметка за его
    /// пределами — ошибка разметки, а не снимка. У MIDV-500 это не так:
    /// условие «частично за кадром» законно выводит углы наружу.
    inside_frame: bool,
}

/// Насколько разметка может выйти за кадр, прежде чем считается ошибкой.
const FRAME_SLACK: f32 = 0.02;

/// Что вышло у одного режима на одном кадре.
struct Outcome {
    source: BoundarySource,
    detected: bool,
    score: f32,
    /// Ошибки четырёх углов в пикселях исходного снимка.
    errors: [f64; 4],
    /// Средняя диагональ листа по разметке.
    diagonal: f64,
    iou: f64,
    millis: f64,
}

#[test]
#[ignore]
fn boundary_corpus() {
    let mut samples = Vec::new();
    let mut used = Vec::new();
    if let Some(root) = env_path("MARINPDF_BOUNDARY_MIDV500") {
        let found = midv500(&root);
        used.push(format!("MIDV-500: {} кадров из {}", found.len(), root.display()));
        samples.extend(found);
    }
    if let Some(root) = env_path("MARINPDF_BOUNDARY_SMARTDOC") {
        let found = smartdoc(&root);
        used.push(format!("SmartDoc 2015 Ch1: {} кадров из {}", found.len(), root.display()));
        samples.extend(found);
    }
    if let Some(root) = env_path("MARINPDF_BOUNDARY_MENDELEY") {
        let found = mendeley(&root);
        used.push(format!("Mendeley x3nm4cxr83: {} снимков из {}", found.len(), root.display()));
        samples.extend(found);
    }
    if samples.is_empty() {
        println!(
            "не задан ни один набор (MARINPDF_BOUNDARY_MIDV500, MARINPDF_BOUNDARY_SMARTDOC, \
             MARINPDF_BOUNDARY_MENDELEY) или в папках нет размеченных кадров — пропускаем"
        );
        return;
    }

    let modes = modes();
    if modes.iter().any(|(_, mode)| *mode != DetectMode::BasicOnly) && !neural::is_installed() {
        println!("модели поиска границ нет — скачиваем DocCornerNet");
        marinpdf_lib::ai::install(marinpdf_lib::ai::catalog::PAGE_DETECTION_ID, |_, _| {})
            .expect("модель поиска границ должна скачиваться");
    }
    let models: Vec<String> = neural::installed_models().into_iter().map(|e| e.id).collect();

    let mut header = String::new();
    let _ = writeln!(header, "# каталог моделей: {}", marinpdf_lib::ai::storage::config_dir().display());
    let _ = writeln!(header, "# модели поиска границ: {}", if models.is_empty() { "нет".into() } else { models.join(", ") });
    for line in &used {
        let _ = writeln!(header, "# {line}");
    }
    print!("{header}");

    let mut frames = String::from(
        "набор\tгруппа\tкадр\tрежим\tкто нашёл\tнайдено\tоценка\tошибка угла, пкс (средняя)\t\
         ошибка угла, пкс (худшая)\tошибка / диагональ (худшая)\tIoU\tмс\t\
         уверенность сети\tIoU сети без порога и доводки\n",
    );
    let mut results: Vec<(usize, &'static str, Outcome)> = Vec::new();
    let mut skipped = String::new();
    let started = Instant::now();

    for (index, sample) in samples.iter().enumerate() {
        let source = match geometry::open_photo(&sample.path) {
            Ok(image) => image,
            Err(e) => {
                println!("не открылся {}: {e}", sample.path.display());
                continue;
            }
        };
        let (width, height) = (source.width(), source.height());
        // Разметка Mendeley записана в координатах снимка с уже применённым
        // поворотом из EXIF — тех же, что отдаёт `open_photo` (проверено на
        // выборке: 146 из 150). У остальных углы вне кадра: y = 918379 и три
        // снимка, где разметка ниже нижнего края. Мерить по ним — значит
        // штрафовать движок за опечатку.
        let (slack_x, slack_y) = (width as f32 * FRAME_SLACK, height as f32 * FRAME_SLACK);
        let outside = sample.truth.iter().any(|p| {
            p.x < -slack_x || p.y < -slack_y || p.x > width as f32 + slack_x || p.y > height as f32 + slack_y
        });
        if sample.inside_frame && outside {
            let _ = writeln!(skipped, "# {}\t{}\tразметка вне кадра {}×{}", sample.dataset, sample.name, width, height);
            continue;
        }
        let (working, back) = session::working_copy(source);
        // Ответ сети без порога уверенности и без доводки углов: по нему
        // подбирается порог «авто». Режимы порог применяют сами, и ответ,
        // который они отвергли, из них уже не достать.
        let raw = match neural::detect_corners(&working) {
            Ok(corners) => format!(
                "{:.6}\t{:.4}",
                corners.confidence,
                iou(&corners.quad.scaled(back).corners(), &sample.truth)
            ),
            Err(_) => "-\t-".to_string(),
        };

        for (label, mode) in &modes {
            let clock = Instant::now();
            let found = detect::detect(&working, *mode);
            let millis = clock.elapsed().as_secs_f64() * 1000.0;
            let quad = found.quad.scaled(back).corners();

            let errors = corner_errors(&quad, &sample.truth);
            let diagonal = diagonal(&sample.truth);
            let outcome = Outcome {
                source: found.source,
                detected: found.detected,
                score: found.score,
                errors,
                diagonal,
                iou: iou(&quad, &sample.truth),
                millis,
            };
            let worst = errors.iter().cloned().fold(0.0, f64::max);
            let _ = writeln!(
                frames,
                "{}\t{}\t{}\t{}\t{}\t{}\t{:.3}\t{:.1}\t{:.1}\t{:.4}\t{:.4}\t{:.0}\t{}",
                sample.dataset,
                sample.group,
                sample.name,
                label,
                source_name(outcome.source),
                if outcome.detected { "да" } else { "нет" },
                outcome.score,
                errors.iter().sum::<f64>() / 4.0,
                worst,
                worst / diagonal.max(1.0),
                outcome.iou,
                millis,
                raw
            );
            results.push((index, *label, outcome));
        }

        if (index + 1) % 50 == 0 {
            println!(
                "… {} из {} ({}×{}), {:.0} с",
                index + 1,
                samples.len(),
                width,
                height,
                started.elapsed().as_secs_f64()
            );
        }
    }

    let mut summary = summarise(&samples, &results, &modes);
    if !skipped.is_empty() {
        summary.push_str("# пропущены:\n");
        summary.push_str(&skipped);
    }
    println!("\n{summary}");

    if let Some(report) = env_path("MARINPDF_BOUNDARY_REPORT") {
        if let Some(parent) = report.parent() {
            std::fs::create_dir_all(parent).expect("создать папку отчёта");
        }
        std::fs::write(&report, format!("{header}{frames}")).expect("записать покадровый отчёт");
        let summary_path = with_suffix(&report, "-summary");
        std::fs::write(&summary_path, format!("{header}{summary}")).expect("записать сводку");
        println!("отчёт: {}\nсводка: {}", report.display(), summary_path.display());
    }
}

// ---------------------------------------------------------------------------
// Наборы
// ---------------------------------------------------------------------------

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn modes() -> Vec<(&'static str, DetectMode)> {
    let all = [
        ("basic", DetectMode::BasicOnly),
        ("ai", DetectMode::AiOnly),
        ("auto", DetectMode::Auto),
    ];
    match std::env::var("MARINPDF_BOUNDARY_MODES") {
        Ok(list) if !list.trim().is_empty() => {
            let wanted: Vec<String> = list.split(',').map(|s| s.trim().to_lowercase()).collect();
            all.into_iter().filter(|(label, _)| wanted.iter().any(|w| w == label)).collect()
        }
        _ => all.to_vec(),
    }
}

/// Файлы папки с нужным расширением, по порядку имён — чтобы отчёты двух
/// прогонов сравнивались строка в строку.
fn files_with(root: &Path, extension: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// MIDV-500: разметка кадра — `{"quad": [[x, y], …]}` в пикселях кадра.
fn midv500(root: &Path) -> Vec<Sample> {
    let mut out = Vec::new();
    for image in files_with(root, "tif") {
        // <тип>/images/<ролик>/<кадр>.tif → <тип>/ground_truth/<ролик>/<кадр>.json
        let Some(clip_dir) = image.parent() else { continue };
        let Some(images_dir) = clip_dir.parent() else { continue };
        if images_dir.file_name().is_none_or(|n| n != "images") {
            continue; // эталонный шаблон документа, не кадр
        }
        let Some(type_dir) = images_dir.parent() else { continue };
        let clip = clip_dir.file_name().unwrap().to_string_lossy().to_string();
        let truth_path = type_dir
            .join("ground_truth")
            .join(&clip)
            .join(image.with_extension("json").file_name().unwrap());
        let Ok(text) = std::fs::read_to_string(&truth_path) else {
            println!("нет разметки для {}", image.display());
            continue;
        };
        let json: serde_json::Value = serde_json::from_str(&text).expect("разметка MIDV-500 — JSON");
        let quad = json["quad"].as_array().expect("поле quad");
        let point = |i: usize| Point::new(quad[i][0].as_f64().unwrap() as f32, quad[i][1].as_f64().unwrap() as f32);
        let condition = match clip.chars().next() {
            Some('T') => "стол",
            Some('K') => "клавиатура",
            Some('H') => "в руке",
            Some('P') => "частично за кадром",
            Some('C') => "загромождение",
            _ => "?",
        };
        out.push(Sample {
            dataset: "MIDV-500",
            group: condition.to_string(),
            name: format!(
                "{}/{}",
                type_dir.file_name().unwrap().to_string_lossy(),
                image.file_name().unwrap().to_string_lossy()
            ),
            path: image.clone(),
            truth: [point(0), point(1), point(2), point(3)],
            inside_frame: false,
        });
    }
    out
}

/// SmartDoc 2015 Ch1: разметка всех кадров — одна таблица `metadata.csv.gz`
/// (версия 2.0.0 Chazalon), меряются только кадры, лежащие на диске.
fn smartdoc(root: &Path) -> Vec<Sample> {
    let Ok(file) = std::fs::File::open(root.join("metadata.csv.gz")) else {
        println!("в {} нет metadata.csv.gz", root.display());
        return Vec::new();
    };
    let mut text = String::new();
    flate2::read::GzDecoder::new(file)
        .read_to_string(&mut text)
        .expect("распаковать metadata.csv.gz");
    let mut lines = text.lines();
    let columns: Vec<&str> = lines.next().unwrap_or_default().split(',').collect();
    let column = |name: &str| columns.iter().position(|c| *c == name).expect("столбец metadata.csv");
    let (path_at, bg_at) = (column("image_path"), column("bg_name"));
    let corner_at: Vec<(usize, usize)> = ["tl", "tr", "br", "bl"]
        .iter()
        .map(|c| (column(&format!("{c}_x")), column(&format!("{c}_y"))))
        .collect();

    let mut out = Vec::new();
    for line in lines {
        let cells: Vec<&str> = line.split(',').collect();
        let Some(relative) = cells.get(path_at) else { continue };
        let path = root.join(relative);
        if !path.exists() {
            continue;
        }
        let value = |i: usize| cells[i].parse::<f32>().expect("число в metadata.csv");
        let truth: Vec<Point> = corner_at.iter().map(|&(x, y)| Point::new(value(x), value(y))).collect();
        out.push(Sample {
            dataset: "SmartDoc15",
            group: cells[bg_at].to_string(),
            name: relative.to_string(),
            path,
            truth: [truth[0], truth[1], truth[2], truth[3]],
            inside_frame: true,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Mendeley x3nm4cxr83: `NNNN.csv` — восемь чисел (четыре угла) и модель
/// телефона в кавычках.
fn mendeley(root: &Path) -> Vec<Sample> {
    let mut out = Vec::new();
    for image in files_with(root, "jpg") {
        let Ok(text) = std::fs::read_to_string(image.with_extension("csv")) else {
            println!("нет разметки для {}", image.display());
            continue;
        };
        let cells: Vec<&str> = text.trim().split(',').collect();
        if cells.len() < 8 {
            println!("разметка {} не из восьми чисел: {text}", image.display());
            continue;
        }
        let value = |i: usize| cells[i].trim().parse::<f32>().expect("число в разметке");
        let phone = cells[8..].join(",").trim().trim_matches('"').to_string();
        out.push(Sample {
            dataset: "Mendeley",
            group: if phone.is_empty() { "?".into() } else { phone },
            name: image.file_name().unwrap().to_string_lossy().to_string(),
            path: image.clone(),
            truth: std::array::from_fn(|i| Point::new(value(2 * i), value(2 * i + 1))),
            inside_frame: true,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Меры
// ---------------------------------------------------------------------------

fn source_name(source: BoundarySource) -> &'static str {
    match source {
        BoundarySource::Algorithmic => "математика",
        BoundarySource::Neural => "сеть",
        BoundarySource::ContentFallback => "по содержимому",
        BoundarySource::FullFrame => "весь кадр",
    }
}

fn to_f64(points: &[Point; 4]) -> [(f64, f64); 4] {
    points.map(|p| (p.x as f64, p.y as f64))
}

/// Удвоенная ориентированная площадь: у обхода по часовой стрелке на
/// снимке (ось Y вниз) она положительна.
fn signed_area(points: &[(f64, f64)]) -> f64 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        * 0.5
}

/// Четыре угла в обходе по часовой стрелке.
///
/// Разметка наборов обходит углы по-разному: MIDV и SmartDoc — по часовой
/// стрелке от левого верхнего угла документа, Mendeley — против неё.
fn clockwise(points: &[Point; 4]) -> [(f64, f64); 4] {
    let mut out = to_f64(points);
    if signed_area(&out) < 0.0 {
        out.reverse();
    }
    out
}

/// Ошибки углов при лучшем совпадении нумерации.
///
/// Перебираются четыре циклических сдвига обхода: разметка нумерует углы
/// документа, движок — углы снимка. Берётся сдвиг с наименьшей суммой.
fn corner_errors(found: &[Point; 4], truth: &[Point; 4]) -> [f64; 4] {
    let found = clockwise(found);
    let truth = clockwise(truth);
    let distance = |a: (f64, f64), b: (f64, f64)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
    (0..4)
        .map(|shift| std::array::from_fn(|i| distance(found[(i + shift) % 4], truth[i])))
        .min_by(|a: &[f64; 4], b: &[f64; 4]| {
            a.iter().sum::<f64>().partial_cmp(&b.iter().sum::<f64>()).unwrap()
        })
        .unwrap()
}

fn diagonal(truth: &[Point; 4]) -> f64 {
    let t = to_f64(truth);
    let d = |a: (f64, f64), b: (f64, f64)| ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt();
    (d(t[0], t[2]) + d(t[1], t[3])) * 0.5
}

/// IoU двух четырёхугольников на плоскости снимка.
///
/// Пересечение — отсечение Сазерленда — Ходжмана: найденная рамка режется по
/// сторонам разметки. Отсекающий многоугольник обязан быть выпуклым, и
/// разметка листа выпукла; найденная рамка может быть какой угодно.
fn iou(found: &[Point; 4], truth: &[Point; 4]) -> f64 {
    let subject = clockwise(found).to_vec();
    let clip = clockwise(truth);
    let mut polygon = subject.clone();
    for i in 0..4 {
        let (a, b) = (clip[i], clip[(i + 1) % 4]);
        // По часовой стрелке при оси Y вниз внутренность — справа от ребра.
        let inside = |p: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0) >= 0.0;
        let cross = |p: (f64, f64), q: (f64, f64)| {
            let (dx, dy) = (q.0 - p.0, q.1 - p.1);
            let (ex, ey) = (b.0 - a.0, b.1 - a.1);
            let denominator = dx * ey - dy * ex;
            let t = ((a.0 - p.0) * ey - (a.1 - p.1) * ex) / denominator;
            (p.0 + t * dx, p.1 + t * dy)
        };
        let input = std::mem::take(&mut polygon);
        for j in 0..input.len() {
            let (current, previous) = (input[j], input[(j + input.len() - 1) % input.len()]);
            match (inside(current), inside(previous)) {
                (true, true) => polygon.push(current),
                (true, false) => {
                    polygon.push(cross(previous, current));
                    polygon.push(current);
                }
                (false, true) => polygon.push(cross(previous, current)),
                (false, false) => {}
            }
        }
        if polygon.is_empty() {
            return 0.0;
        }
    }
    let intersection = signed_area(&polygon).abs();
    let union = signed_area(&subject).abs() + signed_area(&clip).abs() - intersection;
    if union <= 0.0 {
        0.0
    } else {
        intersection / union
    }
}

/// Перцентиль по ближайшему рангу.
fn percentile(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let rank = ((p / 100.0) * values.len() as f64).ceil() as usize;
    values[rank.clamp(1, values.len()) - 1]
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = match path.extension() {
        Some(ext) => format!("{stem}{suffix}.{}", ext.to_string_lossy()),
        None => format!("{stem}{suffix}"),
    };
    path.with_file_name(name)
}

/// Сводка: по набору и режиму, затем по группам внутри набора.
fn summarise(samples: &[Sample], results: &[(usize, &'static str, Outcome)], modes: &[(&'static str, DetectMode)]) -> String {
    // (набор, группа или «все», режим) → исходы
    let mut buckets: BTreeMap<(&str, String, usize), Vec<&Outcome>> = BTreeMap::new();
    let order: HashMap<&str, usize> = modes.iter().enumerate().map(|(i, (l, _))| (*l, i)).collect();
    for (index, label, outcome) in results {
        let sample = &samples[*index];
        let mode = order[label];
        buckets.entry((sample.dataset, "все".into(), mode)).or_default().push(outcome);
        buckets.entry((sample.dataset, sample.group.clone(), mode)).or_default().push(outcome);
    }

    let mut out = String::from(
        "набор\tгруппа\tрежим\tкадров\tнайдено\tверно (IoU≥0.9)\tIoU медиана\tIoU средний\t\
         ошибка угла медиана, пкс\tошибка угла p90, пкс\tошибка/диагональ медиана\t\
         ошибка/диагональ p90\tмс медиана\tмс p90\tматематика\tсеть\tпо содержимому\tвесь кадр\n",
    );
    // «все» — первой строкой каждого набора.
    let mut keys: Vec<_> = buckets.keys().cloned().collect();
    keys.sort_by(|a, b| (a.0, a.1 != "все", &a.1, a.2).cmp(&(b.0, b.1 != "все", &b.1, b.2)));
    for key in keys {
        let outcomes = &buckets[&key];
        let n = outcomes.len() as f64;
        let found: Vec<&&Outcome> = outcomes.iter().filter(|o| o.detected).collect();
        let mut ious: Vec<f64> = outcomes.iter().map(|o| o.iou).collect();
        let mean_iou = ious.iter().sum::<f64>() / n;
        let correct = outcomes.iter().filter(|o| o.iou >= CORRECT_IOU).count() as f64 / n;
        let mut errors: Vec<f64> = found.iter().flat_map(|o| o.errors).collect();
        let mut relative: Vec<f64> = found
            .iter()
            .flat_map(|o| o.errors.map(|e| e / o.diagonal.max(1.0)))
            .collect();
        let mut times: Vec<f64> = outcomes.iter().map(|o| o.millis).collect();
        let count = |s: BoundarySource| outcomes.iter().filter(|o| o.source == s).count();
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.1}\t{:.1}\t{:.4}\t{:.4}\t{:.0}\t{:.0}\t{}\t{}\t{}\t{}",
            key.0,
            key.1,
            modes[key.2].0,
            outcomes.len(),
            found.len() as f64 / n,
            correct,
            percentile(&mut ious, 50.0),
            mean_iou,
            percentile(&mut errors, 50.0),
            percentile(&mut errors, 90.0),
            percentile(&mut relative, 50.0),
            percentile(&mut relative, 90.0),
            percentile(&mut times, 50.0),
            percentile(&mut times, 90.0),
            count(BoundarySource::Algorithmic),
            count(BoundarySource::Neural),
            count(BoundarySource::ContentFallback),
            count(BoundarySource::FullFrame),
        );
    }
    out
}

// ---------------------------------------------------------------------------
// Проверка самих мер — без наборов, в обычном прогоне
// ---------------------------------------------------------------------------

fn quad(points: [(f32, f32); 4]) -> [Point; 4] {
    points.map(|(x, y)| Point::new(x, y))
}

#[test]
fn iou_of_a_quad_with_itself_is_one_in_any_corner_order() {
    let truth = quad([(10.0, 10.0), (110.0, 20.0), (100.0, 220.0), (0.0, 200.0)]);
    // Тот же лист, нумерация с другого угла и против часовой стрелки.
    let found = quad([(110.0, 20.0), (10.0, 10.0), (0.0, 200.0), (100.0, 220.0)]);
    assert!((iou(&found, &truth) - 1.0).abs() < 1e-9);
    assert!(corner_errors(&found, &truth).iter().all(|e| *e < 1e-9));
}

#[test]
fn iou_of_a_half_overlap_is_a_third() {
    let truth = quad([(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)]);
    let found = quad([(50.0, 0.0), (150.0, 0.0), (150.0, 100.0), (50.0, 100.0)]);
    // Пересечение 50×100, объединение 150×100.
    assert!((iou(&found, &truth) - 1.0 / 3.0).abs() < 1e-9);
    let errors = corner_errors(&found, &truth);
    assert!(errors.iter().all(|e| (*e - 50.0).abs() < 1e-9), "{errors:?}");
}

#[test]
fn disjoint_quads_have_zero_iou() {
    let truth = quad([(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
    let found = quad([(20.0, 0.0), (30.0, 0.0), (30.0, 10.0), (20.0, 10.0)]);
    assert_eq!(iou(&found, &truth), 0.0);
}

#[test]
fn percentile_takes_the_nearest_rank() {
    let mut values = vec![5.0, 1.0, 4.0, 2.0, 3.0, 6.0, 7.0, 8.0, 9.0, 10.0];
    assert_eq!(percentile(&mut values, 50.0), 5.0);
    assert_eq!(percentile(&mut values, 90.0), 9.0);
}
