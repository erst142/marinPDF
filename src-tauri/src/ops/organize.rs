//! Организация документов: объединение, разделение, извлечение, удаление,
//! перестановка и поворот страниц.
//!
//! ## Выбор инструмента
//!
//! Всё здесь сделано на `lopdf` — чистом Rust без внешних библиотек. Для
//! структурных операций это правильный выбор: страницы переносятся как объекты
//! исходного файла, потоки содержимого не пересжимаются, качество и размер не
//! деградируют. PDFium в этих задачах пришлось бы просить перерисовать
//! документ, что дороже и хуже по качеству.
//!
//! Реализация отличается от хрестоматийного примера `lopdf/examples/merge.rs`
//! в двух местах, где тот работает неверно:
//!
//! 1. Порядок страниц. В примере страницы собираются в `BTreeMap<ObjectId, _>`,
//!    то есть сортируются по номеру объекта, а не по позиции в документе. У
//!    файлов, где объекты страниц записаны не по порядку (а так делает,
//!    например, линеаризация «для быстрого веб-просмотра»), результат
//!    перемешивается. Здесь порядок хранится в `Vec` и сохраняется точно.
//! 2. Наследуемые атрибуты. Перед пересборкой дерева страниц мы закрепляем за
//!    каждой страницей её `/Resources`, `/MediaBox`, `/CropBox` и `/Rotate` —
//!    иначе страницы, у которых эти поля заданы на уровне узла `/Pages`,
//!    выходят из слияния пустыми или неправильного размера.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use lopdf::{dictionary, Document, Object, ObjectId};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc;
use crate::util;

// ---------------------------------------------------------------------------
// Объединение
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeOptions {
    /// Добавить закладку на первую страницу каждого исходного файла.
    #[serde(default = "default_true")]
    pub add_bookmarks: bool,
}

/// Значения по умолчанию задаются явно, а не производным `Default`.
///
/// `#[derive(Default)]` не читает атрибуты `#[serde(default = "…")]`: он
/// заполняет поля нулями и `false`. Расхождение проявляется только там, где
/// параметры создаются из кода, а не приходят из интерфейса, — например, в
/// шагах пакетной обработки. Однажды это уже стоило нам страниц размером
/// 28800 пунктов: разрешение оказалось нулевым, и лист вышел за предел,
/// допустимый спецификацией.
impl Default for MergeOptions {
    fn default() -> Self {
        MergeOptions {
            add_bookmarks: default_true(),
        }
    }
}

fn default_true() -> bool {
    true
}

/// Переносит объекты документа в итоговый, возвращая соответствие номеров.
///
/// Номера объектов у разных источников совпадают, а в итоговом файле должны
/// быть разными, поэтому каждому объекту выдаётся свой номер. Соответствие
/// «старый → новый» возвращается: по нему переписываются ссылки внутри
/// перенесённых объектов и переносятся закладки источника.
///
/// Служебные объекты источника (каталог, дерево страниц, его закладки)
/// переносятся тоже, но в итоговом файле до них не дотягиваются: новое дерево
/// страниц и новое дерево закладок строятся с нуля, а старые выбрасывает
/// `pdfdoc::save` как недостижимые.
fn copy_objects(out: &mut Document, doc: &Document) -> HashMap<ObjectId, ObjectId> {
    let mut ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    ids.sort_unstable();

    let mut map: HashMap<ObjectId, ObjectId> = HashMap::with_capacity(ids.len());
    for id in &ids {
        let new_id = out.new_object_id();
        map.insert(*id, new_id);
    }
    for id in ids {
        let Some(new_id) = map.get(&id).copied() else {
            continue;
        };
        let Some(object) = doc.objects.get(&id) else {
            continue;
        };
        out.set_object(new_id, pdfdoc::rewrite_references(object, &map));
    }
    map
}

pub fn merge(
    sources: &[SourceRef],
    output: &Path,
    options: &MergeOptions,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    if sources.is_empty() {
        return Err(AppError::msg("Не выбрано ни одного файла для объединения"));
    }

    let mut out = Document::with_version("1.7");
    let mut ordered_pages: Vec<ObjectId> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut outline = pdfdoc::OutlineTree::new(&mut out);

    for source in sources {
        let path = source.as_path();
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Документ".into());

        let mut doc = pdfdoc::load(&path, source.password())?;

        // Отбор страниц внутри исходника.
        let total = pdfdoc::page_count(&doc);
        if let Some(spec) = source.pages.as_deref().filter(|s| !s.trim().is_empty()) {
            let keep: HashSet<u32> = util::parse_page_ranges(spec, total)?.into_iter().collect();
            let keep_ids = pdfdoc::page_ids_for(&doc, &keep);
            if keep_ids.len() as u32 != total {
                pdfdoc::retain_pages(&mut doc, &keep_ids)?;
            }
        }

        // Наследуемые атрибуты закрепляем за самими страницами: иначе
        // страницы, у которых размер листа задан на узле дерева, выйдут из
        // слияния пустыми или неправильного размера.
        for page_id in pdfdoc::page_ids(&doc) {
            pdfdoc::materialize_inherited(&mut doc, page_id)?;
        }

        let src_pages = pdfdoc::page_ids(&doc);
        if src_pages.is_empty() {
            notes.push(format!("«{title}» пропущен: не осталось ни одной страницы"));
            continue;
        }

        let map = copy_objects(&mut out, &doc);
        let new_pages: Vec<ObjectId> = src_pages.iter().map(|id| map[id]).collect();
        ordered_pages.extend_from_slice(&new_pages);

        if options.add_bookmarks {
            // Верхний уровень — по файлам: видно, что за разделом идёт какой
            // документ.
            let item = outline.add(&mut out, &title, new_pages[0]);
            // Закладки самого исходника становятся вложенными: главы и
            // разделы видны внутри своего документа, а не теряются.
            let page_map: HashMap<ObjectId, ObjectId> = src_pages
                .iter()
                .copied()
                .zip(new_pages.iter().copied())
                .collect();
            let mut importer = pdfdoc::Importer::with_known(&doc, page_map, map);
            let children = importer.import_outline_under(&mut out, item)?;
            pdfdoc::link_outline_level(&mut out, item, &children);
        }
    }

    if ordered_pages.is_empty() {
        return Err(AppError::msg(
            "После применения фильтров не осталось ни одной страницы",
        ));
    }

    let pages_id = out.new_object_id();
    for page_id in &ordered_pages {
        out.get_dictionary_mut(*page_id)?
            .set("Parent", Object::Reference(pages_id));
    }

    let kids: Vec<Object> = ordered_pages.iter().copied().map(Object::Reference).collect();
    out.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(ordered_pages.len() as i64),
            "Kids" => Object::Array(kids),
        }),
    );

    let catalog_id = out.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    out.trailer.set("Root", Object::Reference(catalog_id));

    if let Some(root) = outline.finish(&mut out) {
        if let Ok(catalog) = out.get_dictionary_mut(catalog_id) {
            catalog.set("Outlines", Object::Reference(root));
            catalog.set("PageMode", "UseOutlines");
        }
    }

    // Одинаковые шрифты и картинки из разных файлов в итоговом документе
    // хранятся один раз. Без этого склейка пяти однотипных рекомендаций
    // даёт файл в пять раз тяжелее нужного: каждый источник тащит свои
    // копии одинаковых шрифтов.
    let merged = pdfdoc::dedupe_resources(&mut out);
    if merged > 0 {
        notes.push(format!("Одинаковых ресурсов объединено: {merged}"));
    }

    let page_count = ordered_pages.len() as u32;
    pdfdoc::save(&mut out, output)?;

    let mut outcome = OpOutcome::single(output, page_count, timer.ms());
    outcome.notes = notes;
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Разделение
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum SplitMode {
    /// Каждая страница — отдельный файл.
    Individual,
    /// Пачки фиксированного размера.
    EveryN { size: u32 },
    /// Явный список диапазонов: каждый диапазон превращается в отдельный файл.
    Ranges { ranges: Vec<String> },
    /// Разрез после указанных страниц: `"3,7"` даст файлы 1-3, 4-7, 8-конец.
    AfterPages { pages: String },
}

/// Раскладывает документ на группы страниц согласно режиму.
fn plan_groups(mode: &SplitMode, total: u32) -> AppResult<Vec<Vec<u32>>> {
    let groups = match mode {
        SplitMode::Individual => (1..=total).map(|p| vec![p]).collect(),
        SplitMode::EveryN { size } => {
            let size = (*size).max(1);
            (1..=total)
                .collect::<Vec<u32>>()
                .chunks(size as usize)
                .map(|c| c.to_vec())
                .collect()
        }
        SplitMode::Ranges { ranges } => {
            let mut out = Vec::new();
            for spec in ranges {
                let pages = util::parse_page_ranges(spec, total)?;
                if !pages.is_empty() {
                    out.push(pages);
                }
            }
            out
        }
        SplitMode::AfterPages { pages } => {
            let cuts = util::parse_page_ranges(pages, total)?;
            let mut out = Vec::new();
            let mut start = 1u32;
            for cut in cuts {
                if cut >= start {
                    out.push((start..=cut).collect());
                    start = cut + 1;
                }
            }
            if start <= total {
                out.push((start..=total).collect());
            }
            out
        }
    };
    if groups.is_empty() {
        return Err(AppError::msg("Заданные параметры не дают ни одного файла"));
    }
    Ok(groups)
}

pub fn split(
    source: &SourceRef,
    mode: &SplitMode,
    output_dir: Option<&Path>,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let input = source.as_path();
    let base = pdfdoc::load(&input, source.password())?;
    let total = pdfdoc::page_count(&base);
    if total == 0 {
        return Err(AppError::msg("В документе нет страниц"));
    }

    let groups = plan_groups(mode, total)?;
    let dir = match output_dir {
        Some(d) => d.to_path_buf(),
        None => input.parent().unwrap_or_else(|| Path::new(".")).to_path_buf(),
    };
    std::fs::create_dir_all(&dir)?;

    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".into());

    let mut outputs = Vec::with_capacity(groups.len());
    for group in &groups {
        // Импортируем нужные страницы в новый пустой документ. Исходник целиком
        // не копируется — берутся только нужные ветви, поэтому работа линейна
        // по размеру файла, а не по числу выходных файлов. Раньше здесь был
        // клон всего документа с вырезанием лишнего: на книге в 520 листов
        // разделение на пачки стоило десятки минут и памяти — во столько раз,
        // сколько вышло файлов.
        let keep: HashSet<u32> = group.iter().copied().collect();
        let keep_ids = pdfdoc::page_ids_for(&base, &keep);
        let mut doc = pdfdoc::import_pages(&base, &keep_ids)?;

        let label = match util::to_contiguous_ranges(group).as_slice() {
            [(a, b)] if a == b => format!("{a}"),
            [(a, b)] => format!("{a}-{b}"),
            _ => group
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join("+"),
        };
        let path = util::unique_path(&dir, &format!("{stem}_стр{label}"), "pdf");
        pdfdoc::save(&mut doc, &path)?;
        outputs.push(path);
    }

    let first_pages = groups.first().map(|g| g.len() as u32).unwrap_or(0);
    Ok(OpOutcome::many(&outputs, first_pages, timer.ms())
        .note(format!("Создано файлов: {}", outputs.len())))
}

// ---------------------------------------------------------------------------
// Извлечение и удаление
// ---------------------------------------------------------------------------

/// Оставляет только указанные страницы.
///
/// Страницы импортируются в новый документ: из книги на пятьсот листов
/// вытаскиваются пять — и в памяти лежит не вся книга, а только эти пять
/// страниц с их ресурсами.
pub fn extract_pages(source: &SourceRef, spec: &str, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let doc = pdfdoc::load(&source.as_path(), source.password())?;
    let total = pdfdoc::page_count(&doc);
    let keep: HashSet<u32> = util::parse_page_ranges(spec, total)?.into_iter().collect();
    if keep.is_empty() {
        return Err(AppError::msg("Нельзя извлечь пустой набор страниц"));
    }
    let keep_ids = pdfdoc::page_ids_for(&doc, &keep);
    let mut doc = pdfdoc::import_pages(&doc, &keep_ids)?;
    let remaining = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, remaining, timer.ms()))
}

/// Удаляет указанные страницы, остальное сохраняет.
pub fn delete_pages(source: &SourceRef, spec: &str, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let total = pdfdoc::page_count(&doc);
    let drop = util::parse_page_ranges(spec, total)?;
    if drop.len() as u32 >= total {
        return Err(AppError::msg(
            "Нельзя удалить все страницы — документ должен остаться непустым",
        ));
    }
    let drop: HashSet<u32> = drop.into_iter().collect();
    let keep: HashSet<u32> = (1..=total).filter(|p| !drop.contains(p)).collect();
    let keep_ids = pdfdoc::page_ids_for(&doc, &keep);
    pdfdoc::retain_pages(&mut doc, &keep_ids)?;
    let remaining = pdfdoc::page_count(&doc);
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, remaining, timer.ms())
        .note(format!("Удалено страниц: {}", drop.len())))
}

// ---------------------------------------------------------------------------
// Перестановка (визуальный органайзер)
// ---------------------------------------------------------------------------

/// Одна страница итогового документа.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PagePlacement {
    /// Номер страницы в исходном документе (1-based).
    ///
    /// Ноль означает **пустой лист**: его в исходнике нет, он создаётся на
    /// месте. Отдельного признака заводить не стали — номера страниц в PDF
    /// начинаются с единицы, и ноль в этой роли не занят.
    pub source: u32,
    /// Дополнительный поворот в градусах относительно исходного.
    #[serde(default)]
    pub rotate: i64,
}

/// Размер пустого листа, вставляемого в план.
///
/// Берём размер соседа слева — вставка между двумя A4 не должна вдруг дать
/// Letter. В начале документа соседа нет, тогда берём первую страницу
/// исходника. Пустой документ до сюда не доходит, но A4 на всякий случай
/// оставлен: лучше лист неправильного формата, чем отказ.
fn blank_size(doc: &Document, order: &[ObjectId], pages: &[ObjectId]) -> (f32, f32) {
    let neighbour = order.last().copied().or_else(|| pages.first().copied());
    match neighbour {
        // Именно `display_size`, а не `media_box`: у соседа может стоять
        // `/Rotate 90`, и тогда на экране он выглядит альбомным. Пустой лист
        // рядом обязан быть такого же размера **на вид**, а не в координатах.
        Some(id) => pdfdoc::display_size(doc, id),
        None => (595.276, 841.89),
    }
}

/// Собирает документ по явному плану: порядок, дубликаты, повороты и удаления
/// задаются одним списком. Ровно то, что нужно интерфейсу перетаскивания
/// миниатюр.
pub fn organize(source: &SourceRef, plan: &[PagePlacement], output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    if plan.is_empty() {
        return Err(AppError::msg("План страниц пуст"));
    }
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;

    for page_id in &pages {
        pdfdoc::materialize_inherited(&mut doc, *page_id)?;
    }

    let mut order: Vec<ObjectId> = Vec::with_capacity(plan.len());
    let mut seen: HashSet<ObjectId> = HashSet::new();

    for item in plan {
        if item.source == 0 {
            let (width, height) = blank_size(&doc, &order, &pages);
            // Пустой поток содержимого, а не отсутствующий `/Contents`:
            // спецификация ключ разрешает опустить, но часть просмотрщиков
            // спотыкается о такую страницу, и проверять их все — не наша
            // работа.
            let content_id = doc.add_object(lopdf::Stream::new(dictionary! {}, Vec::new()));
            let blank = doc.add_object(dictionary! {
                "Type" => "Page",
                "MediaBox" => pdfdoc::Rect::new(0.0, 0.0, width, height).to_object(),
                "Resources" => lopdf::Dictionary::new(),
                "Contents" => Object::Reference(content_id),
            });
            order.push(blank);
            continue;
        }

        if item.source > total {
            return Err(AppError::msg(format!(
                "В плане указана страница {}, а в документе их {total}",
                item.source
            )));
        }
        let original = pages[(item.source - 1) as usize];

        // Повторное появление страницы — создаём копию словаря. Потоки
        // содержимого и ресурсы при этом остаются общими по ссылке, поэтому
        // дубликат почти ничего не весит.
        let page_id = if seen.insert(original) {
            original
        } else {
            let clone = doc.get_dictionary(original)?.clone();
            doc.add_object(Object::Dictionary(clone))
        };

        if item.rotate != 0 {
            let current = pdfdoc::page_rotation(&doc, page_id);
            let next = pdfdoc::normalize_rotation(current + item.rotate);
            doc.get_dictionary_mut(page_id)?
                .set("Rotate", Object::Integer(next));
        }
        order.push(page_id);
    }

    pdfdoc::rebuild_page_tree(&mut doc, &order)?;
    let count = order.len() as u32;
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, count, timer.ms()))
}

// ---------------------------------------------------------------------------
// Вставка страниц другого документа
// ---------------------------------------------------------------------------

/// Вставляет страницы другого документа на место в текущем.
///
/// `after` — номер страницы, за которой встанет блок; ноль — в самое начало.
///
/// Документ-получатель сохраняется целиком: закладки, поля форм, метаданные и
/// дерево структуры остаются на месте, а от второго файла берутся только
/// страницы со всем, что они тянут за собой. Слияние через [`merge`] так не
/// умеет — оно собирает новый документ с нуля и всё это теряет.
pub fn insert_pages(
    source: &SourceRef,
    other: &SourceRef,
    after: u32,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;
    if after > total {
        return Err(AppError::msg(format!(
            "В документе {total} страниц, вставить после {after}-й нельзя"
        )));
    }
    for page_id in &pages {
        pdfdoc::materialize_inherited(&mut doc, *page_id)?;
    }

    // Второй документ: отбор страниц и закрепление наследуемых атрибутов — без
    // них страницы, у которых размер и ресурсы заданы на уровне дерева, вышли
    // бы пустыми.
    let mut donor = pdfdoc::load(&other.as_path(), other.password())?;
    let donor_total = pdfdoc::page_count(&donor);
    if let Some(spec) = other.pages.as_deref().filter(|s| !s.trim().is_empty()) {
        let keep: HashSet<u32> = util::parse_page_ranges(spec, donor_total)?.into_iter().collect();
        let keep_ids = pdfdoc::page_ids_for(&donor, &keep);
        if keep_ids.len() as u32 != donor_total {
            pdfdoc::retain_pages(&mut donor, &keep_ids)?;
        }
    }
    let donor_pages = pdfdoc::page_ids(&donor);
    if donor_pages.is_empty() {
        return Err(AppError::msg(
            "В выбранном файле не осталось ни одной страницы для вставки",
        ));
    }
    for page_id in &donor_pages {
        pdfdoc::materialize_inherited(&mut donor, *page_id)?;
    }

    // Объекты второго документа перенумеровываются от конца первого: иначе
    // одинаковые номера объектов затёрли бы друг друга.
    donor.renumber_objects_with(doc.max_id + 1);
    let inserted = pdfdoc::page_ids(&donor);

    // Структурные узлы второго документа не нужны: дерево страниц соберётся
    // заново, а каталог с закладками остаётся от получателя. Их не выбрасывают
    // сразу, а убирают вместе со ссылками на них — иначе в файле осталась бы
    // ссылка на объект, которого в нём нет.
    let structural: Vec<ObjectId> = donor
        .objects
        .iter()
        .filter(|(_, object)| {
            matches!(
                object.type_name().unwrap_or(b""),
                b"Catalog" | b"Pages" | b"Outlines" | b"Outline"
            )
        })
        .map(|(id, _)| *id)
        .collect();

    for (id, object) in std::mem::take(&mut donor.objects) {
        doc.objects.insert(id, object);
    }
    doc.max_id = doc.max_id.max(donor.max_id);
    pdfdoc::remove_objects(&mut doc, &structural);

    let at = after as usize;
    let mut order = Vec::with_capacity(pages.len() + inserted.len());
    order.extend_from_slice(&pages[..at]);
    order.extend_from_slice(&inserted);
    order.extend_from_slice(&pages[at..]);

    pdfdoc::rebuild_page_tree(&mut doc, &order)?;
    let count = order.len() as u32;
    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, count, timer.ms())
        .note(format!("Вставлено страниц: {}", inserted.len())))
}

// ---------------------------------------------------------------------------
// Поворот
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RotateMode {
    /// Прибавить угол к текущему повороту страницы.
    #[default]
    Relative,
    /// Выставить абсолютное значение.
    Absolute,
}

pub fn rotate(
    source: &SourceRef,
    spec: &str,
    angle: i64,
    mode: RotateMode,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let pages = pdfdoc::page_ids(&doc);
    let total = pages.len() as u32;
    let targets = util::parse_page_ranges(spec, total)?;

    for number in &targets {
        let page_id = pages[(*number - 1) as usize];
        let next = match mode {
            RotateMode::Relative => {
                pdfdoc::normalize_rotation(pdfdoc::page_rotation(&doc, page_id) + angle)
            }
            RotateMode::Absolute => pdfdoc::normalize_rotation(angle),
        };
        doc.get_dictionary_mut(page_id)?
            .set("Rotate", Object::Integer(next));
    }

    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, total, timer.ms())
        .note(format!("Повёрнуто страниц: {}", targets.len())))
}

// ---------------------------------------------------------------------------
// Вспомогательное для пакетного движка
// ---------------------------------------------------------------------------

/// Собирает список PDF-файлов в каталоге (при желании — рекурсивно).
pub fn collect_pdfs(dir: &Path, recursive: bool) -> AppResult<Vec<PathBuf>> {
    let mut out = Vec::new();
    let walker = walkdir::WalkDir::new(dir).max_depth(if recursive { 32 } else { 1 });
    for entry in walker.into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let is_pdf = path
            .extension()
            .map(|e| e.eq_ignore_ascii_case("pdf"))
            .unwrap_or(false);
        if is_pdf {
            out.push(path.to_path_buf());
        }
    }
    out.sort();
    Ok(out)
}

// ---------------------------------------------------------------------------
// Новый документ
// ---------------------------------------------------------------------------

/// Размеры листа нового документа, в пунктах.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlankOptions {
    #[serde(default = "default_blank_width")]
    pub width_pt: f32,
    #[serde(default = "default_blank_height")]
    pub height_pt: f32,
    #[serde(default = "default_blank_pages")]
    pub pages: u32,
}

fn default_blank_width() -> f32 {
    595.276
}

fn default_blank_height() -> f32 {
    841.89
}

fn default_blank_pages() -> u32 {
    1
}

/// `Default` пишется руками — производный не читает `#[serde(default = "…")]`
/// и дал бы лист размером ноль на ноль. Ровно на этом уже обжигались: страницы
/// получались вне пределов спецификации, и PDFium отказывался их рисовать.
impl Default for BlankOptions {
    fn default() -> Self {
        Self {
            width_pt: default_blank_width(),
            height_pt: default_blank_height(),
            pages: default_blank_pages(),
        }
    }
}

/// Создаёт документ из пустых листов.
///
/// Нужен кнопке «Создать» на панели быстрого доступа: у редактора должен быть
/// способ начать с чистого листа, не открывая ничего с диска. Файл ложится во
/// временный каталог, а куда его девать — решает пользователь при сохранении.
pub fn create_blank(options: &BlankOptions, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();

    // Пределы спецификации: сторона страницы лежит между 3 и 14 400 пунктами.
    // Снизу берём с запасом — лист в три пункта не нужен никому, а вот
    // случайный ноль из интерфейса поймать хочется здесь, а не в просмотрщике.
    let width = options.width_pt.clamp(12.0, 14_400.0);
    let height = options.height_pt.clamp(12.0, 14_400.0);
    let count = options.pages.clamp(1, 1000);

    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<Object> = Vec::with_capacity(count as usize);

    for _ in 0..count {
        // Пустой поток содержимого, а не отсутствующий `/Contents`: ключ
        // спецификация разрешает опустить, но часть просмотрщиков о такую
        // страницу спотыкается. Та же оговорка, что и у вставки листа в план.
        let content_id = doc.add_object(lopdf::Stream::new(dictionary! {}, Vec::new()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(pages_id),
            "MediaBox" => pdfdoc::Rect::new(0.0, 0.0, width, height).to_object(),
            "Resources" => lopdf::Dictionary::new(),
            "Contents" => Object::Reference(content_id),
        });
        page_ids.push(Object::Reference(page_id));
    }

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(count as i64),
            "Kids" => Object::Array(page_ids),
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    doc.trailer.set("Root", Object::Reference(catalog_id));

    pdfdoc::save(&mut doc, output)?;
    Ok(OpOutcome::single(output, count, timer.ms()))
}

// ---------------------------------------------------------------------------
// Тесты
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Dictionary;

    /// Файл-шаблон для пункта «Создать → Документ PDF» в меню проводника.
    ///
    /// Лежит в `resources` не случайно: установщик кладёт ресурсы рядом с
    /// программой, а оболочка копирует шаблон из `$INSTDIR\resources` — значит,
    /// файл должен быть в бандле.
    const ШАБЛОН: &[u8] = include_bytes!("../../resources/blank.pdf");

    /// Оболочка содержимое копии не проверяет: если шаблон окажется не PDF,
    /// пункт «Создать» будет тихо делать бесполезные файлы. Проверяем здесь тем
    /// же разбором, что и у открытого документа.
    #[test]
    fn шаблон_нового_pdf_читается() {
        let doc = Document::load_mem(ШАБЛОН).expect("шаблон — читаемый PDF");
        assert_eq!(pdfdoc::page_count(&doc), 1, "в шаблоне должен быть один лист");

        let лист = pdfdoc::media_box(&doc, pdfdoc::page_ids(&doc)[0]);
        assert!((лист.width() - 595.276).abs() < 0.01, "ширина листа — A4");
        assert!((лист.height() - 841.89).abs() < 0.01, "высота листа — A4");
    }

    /// Пересобирает файл-шаблон тем же кодом, что делает «Ctrl+N».
    ///
    /// Обычный тест только читает файл, этот — записывает его заново. Запуск
    /// вручную:
    ///
    /// ```text
    /// cargo test --manifest-path src-tauri\Cargo.toml --lib \
    ///     ops::organize::tests::пересобрать_шаблон -- --ignored
    /// ```
    #[test]
    #[ignore]
    fn пересобрать_шаблон() {
        let путь = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resources")
            .join("blank.pdf");
        create_blank(&BlankOptions::default(), &путь).expect("шаблон записан");
    }

    // -----------------------------------------------------------------------
    // Объединение
    // -----------------------------------------------------------------------

    /// Файл на две страницы с вложенными закладками: «Глава», а внутри неё
    /// «Раздел».
    ///
    /// Пишем настоящий файл на диск — объединение работает с файлами.
    fn документ_с_закладками(путь: &Path) {
        let mut doc = Document::with_version("1.7");
        let шрифт = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });
        let mut листы = Vec::new();
        for номер in 1..=2 {
            let содержимое = doc.add_object(lopdf::Stream::new(
                dictionary! {},
                format!("BT /F1 24 Tf 72 700 Td (page {номер}) Tj ET").into_bytes(),
            ));
            листы.push(doc.add_object(dictionary! {
                "Type" => "Page",
                "MediaBox" => vec![0.into(), 0.into(), 400.into(), 500.into()],
                "Resources" => dictionary! {
                    "Font" => dictionary! { "F1" => Object::Reference(шрифт) },
                },
                "Contents" => Object::Reference(содержимое),
            }));
        }
        let узел = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(листы.len() as i64),
            "Kids" => Object::Array(листы.iter().copied().map(Object::Reference).collect()),
        });
        for лист in &листы {
            doc.get_dictionary_mut(*лист)
                .unwrap()
                .set("Parent", Object::Reference(узел));
        }

        let раздел = doc.add_object(dictionary! {
            "Title" => pdfdoc::text_string("Раздел"),
            "Dest" => vec![Object::Reference(листы[1]), Object::Name(b"Fit".to_vec())],
        });
        let глава = doc.add_object(dictionary! {
            "Title" => pdfdoc::text_string("Глава"),
            "Dest" => vec![Object::Reference(листы[0]), Object::Name(b"Fit".to_vec())],
            "First" => Object::Reference(раздел),
            "Last" => Object::Reference(раздел),
            "Count" => 1,
        });
        doc.get_dictionary_mut(раздел)
            .unwrap()
            .set("Parent", Object::Reference(глава));
        let оглавление = doc.add_object(dictionary! {
            "Type" => "Outlines",
            "First" => Object::Reference(глава),
            "Last" => Object::Reference(глава),
            "Count" => 1,
        });
        doc.get_dictionary_mut(глава)
            .unwrap()
            .set("Parent", Object::Reference(оглавление));
        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
            "Outlines" => Object::Reference(оглавление),
        });
        doc.trailer.set("Root", Object::Reference(каталог));

        pdfdoc::save(&mut doc, путь).expect("записать документ");
    }

    /// Текст закладки: в PDF он хранится либо как однобайтовая строка, либо
    /// как UTF-16BE с меткой порядка байтов.
    fn название_закладки(doc: &Document, id: ObjectId) -> String {
        let Ok(dict) = doc.get_dictionary(id) else {
            return String::new();
        };
        let Ok(Object::String(bytes, _)) = dict.get(b"Title") else {
            return String::new();
        };
        if bytes.starts_with(&[0xFE, 0xFF]) {
            let units: Vec<u16> = bytes[2..]
                .chunks(2)
                .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                .collect();
            return String::from_utf16_lossy(&units);
        }
        String::from_utf8_lossy(bytes).to_string()
    }

    /// Пункт дерева закладок по номеру объекта.
    fn пункт(doc: &Document, id: ObjectId) -> Dictionary {
        doc.get_dictionary(id).cloned().unwrap_or_default()
    }

    /// Объединение даёт оглавление по файлам, а закладки исходника становятся
    /// вложенными: иначе после склейки пяти протоколов оглавления нет вовсе.
    #[test]
    fn объединение_даёт_вложенные_закладки() {
        let каталог = std::env::temp_dir();
        let первый = каталог.join(format!("marinpdf-merge-a-{}.pdf", uuid::Uuid::new_v4()));
        let второй = каталог.join(format!("marinpdf-merge-b-{}.pdf", uuid::Uuid::new_v4()));
        let итог = каталог.join(format!("marinpdf-merge-{}.pdf", uuid::Uuid::new_v4()));
        документ_с_закладками(&первый);
        документ_с_закладками(&второй);

        let источники = vec![
            SourceRef {
                path: первый.to_string_lossy().to_string(),
                pages: None,
                password: None,
            },
            SourceRef {
                path: второй.to_string_lossy().to_string(),
                pages: None,
                password: None,
            },
        ];
        merge(&источники, &итог, &MergeOptions::default()).expect("объединить файлы");

        let doc = pdfdoc::load(&итог, None).expect("итоговый документ должен открываться");
        assert_eq!(pdfdoc::page_count(&doc), 4, "должно быть четыре страницы");

        let корень = doc
            .catalog()
            .expect("каталог")
            .get(b"Outlines")
            .ok()
            .and_then(|value| value.as_reference().ok())
            .expect("в итоговом документе должно быть оглавление");
        let корень = пункт(&doc, корень);
        assert_eq!(
            корень.get(b"Count").ok().and_then(|v| v.as_i64().ok()),
            Some(2),
            "в оглавлении должно быть два пункта — по файлам"
        );

        let первый_id = корень
            .get(b"First")
            .ok()
            .and_then(|value| value.as_reference().ok())
            .expect("первый пункт оглавления");
        let первый_пункт = пункт(&doc, первый_id);

        // Внутри пункта — закладки самого файла.
        let вложенный = первый_пункт
            .get(b"First")
            .ok()
            .and_then(|value| value.as_reference().ok())
            .expect("вложенные закладки должны перенестись");
        assert_eq!(
            название_закладки(&doc, вложенный),
            "Глава",
            "вложенный пункт должен быть закладкой исходника"
        );

        let второй_id = корень
            .get(b"Last")
            .ok()
            .and_then(|value| value.as_reference().ok())
            .expect("второй пункт оглавления");
        assert_ne!(первый_id, второй_id, "пункты должны быть разными");

        let _ = std::fs::remove_file(&первый);
        let _ = std::fs::remove_file(&второй);
        let _ = std::fs::remove_file(&итог);
    }

    /// Одинаковые шрифты из разных файлов хранятся в итоговом документе
    /// один раз: без этого склейка однотипных файлов тяжелеет в разы.
    #[test]
    fn объединение_объединяет_одинаковые_ресурсы() {
        let каталог = std::env::temp_dir();
        let первый = каталог.join(format!("marinpdf-merge-a-{}.pdf", uuid::Uuid::new_v4()));
        let второй = каталог.join(format!("marinpdf-merge-b-{}.pdf", uuid::Uuid::new_v4()));
        let итог = каталог.join(format!("marinpdf-merge-{}.pdf", uuid::Uuid::new_v4()));
        документ_с_закладками(&первый);
        документ_с_закладками(&второй);

        let источники = vec![
            SourceRef {
                path: первый.to_string_lossy().to_string(),
                pages: None,
                password: None,
            },
            SourceRef {
                path: второй.to_string_lossy().to_string(),
                pages: None,
                password: None,
            },
        ];
        merge(&источники, &итог, &MergeOptions::default()).expect("объединить файлы");

        let doc = pdfdoc::load(&итог, None).expect("итоговый документ должен открываться");
        let шрифты = doc
            .objects
            .values()
            .filter(|object| {
                matches!(object, Object::Dictionary(dict)
                    if dict.get(b"Type").ok().and_then(|t| t.as_name().ok()) == Some(b"Font".as_slice()))
            })
            .count();
        assert_eq!(шрифты, 1, "одинаковый шрифт должен храниться один раз");

        let _ = std::fs::remove_file(&первый);
        let _ = std::fs::remove_file(&второй);
        let _ = std::fs::remove_file(&итог);
    }

    /// Каталог под проверку вставки страниц: свой на каждый прогон.
    fn каталог_вставки(метка: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "marinpdf-insert-{метка}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("каталог создан");
        dir
    }

    fn источник(path: &Path) -> SourceRef {
        SourceRef {
            path: path.to_string_lossy().into_owned(),
            pages: None,
            password: None,
        }
    }

    /// База — три листа A4, донор — два листа заведомо другого размера: по
    /// размеру видно, чья страница встала на место.
    fn база_и_донор(dir: &Path) -> (PathBuf, PathBuf) {
        let base = dir.join("base.pdf");
        let donor = dir.join("donor.pdf");
        create_blank(
            &BlankOptions {
                width_pt: 595.276,
                height_pt: 841.89,
                pages: 3,
            },
            &base,
        )
        .expect("база записана");
        create_blank(
            &BlankOptions {
                width_pt: 200.0,
                height_pt: 300.0,
                pages: 2,
            },
            &donor,
        )
        .expect("донор записан");
        (base, donor)
    }

    #[test]
    fn вставка_страниц_между_листами_и_по_краям() {
        let dir = каталог_вставки("места");
        let (base, donor) = база_и_донор(&dir);

        // После первой страницы: блок донора встаёт вторым и третьим листом.
        let out = dir.join("after-1.pdf");
        let outcome =
            insert_pages(&источник(&base), &источник(&donor), 1, &out).expect("вставка в середину");
        assert_eq!(outcome.page_count, 5, "три листа базы и два листа донора");
        let doc = pdfdoc::load(&out, None).expect("итог читается");
        let ids = pdfdoc::page_ids(&doc);
        assert_eq!(ids.len(), 5, "в файле пять страниц");
        let размеры: Vec<(f32, f32)> = ids
            .iter()
            .map(|id| pdfdoc::display_size(&doc, *id))
            .collect();
        assert!((размеры[0].1 - 841.89).abs() < 0.01, "первая страница — из базы");
        assert!(
            (размеры[1].0 - 200.0).abs() < 0.01 && (размеры[1].1 - 300.0).abs() < 0.01,
            "вторая страница — из донора"
        );
        assert!((размеры[2].0 - 200.0).abs() < 0.01, "третья страница — тоже из донора");
        assert!((размеры[3].1 - 841.89).abs() < 0.01, "четвёртая страница — снова база");
        assert!((размеры[4].1 - 841.89).abs() < 0.01, "пятая страница — база");

        // В самое начало: донор встаёт перед первой страницей.
        let out = dir.join("after-0.pdf");
        insert_pages(&источник(&base), &источник(&donor), 0, &out).expect("вставка в начало");
        let doc = pdfdoc::load(&out, None).expect("итог читается");
        let ids = pdfdoc::page_ids(&doc);
        assert_eq!(ids.len(), 5, "в файле пять страниц");
        assert!(
            (pdfdoc::display_size(&doc, ids[0]).0 - 200.0).abs() < 0.01,
            "первая страница — из донора"
        );
        assert!(
            (pdfdoc::display_size(&doc, ids[2]).1 - 841.89).abs() < 0.01,
            "третья страница — из базы"
        );

        // После последней: донор встаёт в конец.
        let out = dir.join("after-3.pdf");
        insert_pages(&источник(&base), &источник(&donor), 3, &out).expect("вставка в конец");
        let doc = pdfdoc::load(&out, None).expect("итог читается");
        let ids = pdfdoc::page_ids(&doc);
        assert_eq!(ids.len(), 5, "в файле пять страниц");
        assert!(
            (pdfdoc::display_size(&doc, ids[4]).0 - 200.0).abs() < 0.01,
            "последняя страница — из донора"
        );

        // За пределами документа — понятный отказ, а не падение.
        let лишнее = dir.join("after-4.pdf");
        assert!(
            insert_pages(&источник(&base), &источник(&donor), 4, &лишнее).is_err(),
            "после несуществующей страницы вставить нельзя"
        );
        assert!(!лишнее.exists(), "при отказе файл не создаётся");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn вставка_выборки_страниц_донора() {
        let dir = каталог_вставки("выборка");
        let (base, donor) = база_и_донор(&dir);

        // Из донора берётся только его вторая страница.
        let mut other = источник(&donor);
        other.pages = Some("2".into());
        let out = dir.join("выборка.pdf");
        let outcome = insert_pages(&источник(&base), &other, 2, &out).expect("вставка выборки");
        assert_eq!(outcome.page_count, 4, "три листа базы и один лист донора");

        let doc = pdfdoc::load(&out, None).expect("итог читается");
        let ids = pdfdoc::page_ids(&doc);
        assert_eq!(ids.len(), 4, "в файле четыре страницы");
        assert!(
            (pdfdoc::display_size(&doc, ids[2]).0 - 200.0).abs() < 0.01,
            "третья страница — из донора"
        );
        assert!(
            (pdfdoc::display_size(&doc, ids[3]).1 - 841.89).abs() < 0.01,
            "четвёртая страница — из базы"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
