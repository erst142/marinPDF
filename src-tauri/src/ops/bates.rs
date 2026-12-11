//! Нумерация Бейтса — сквозная маркировка страниц через массив документов.
//!
//! Приём пришёл из юридической практики: перед передачей материалов дела
//! каждый лист получает уникальный несбрасывающийся номер, чтобы на него можно
//! было однозначно сослаться («см. ACME-0001427»). Ключевое отличие от обычной
//! нумерации — счётчик не обнуляется на границе файлов и идёт через всю пачку.
//!
//! Практические требования, которые здесь учтены:
//!
//! * **Постоянная ширина номера.** `ACME-0000042` сортируется как строка так же,
//!   как число, — иначе десятый лист окажется между сотым и тысячным.
//! * **Отчёт о присвоенных диапазонах.** В описи материалов нужно указать, какой
//!   файл получил какие номера; функция возвращает это явно.
//! * **Подложка под штампом.** На плотной вёрстке номер сливается с текстом,
//!   поэтому можно подложить непрозрачную плашку.

use std::path::{Path, PathBuf};

use lopdf::content::{Content, Operation};
use lopdf::Object;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{progress, Anchor, OpOutcome, Rgb, SourceRef, Timer};
use crate::pdfdoc;
use crate::textfont::TextFont;
use crate::util;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatesOptions {
    /// Постоянная часть перед номером: обычно код дела или организации.
    #[serde(default)]
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
    /// Номер первого листа во всей пачке.
    #[serde(default = "default_start")]
    pub start: u64,
    /// Шаг счётчика. Обычно 1; иногда 10, чтобы оставить место под вставки.
    #[serde(default = "default_step")]
    pub step: u64,
    /// Ширина числовой части с ведущими нулями.
    #[serde(default = "default_digits")]
    pub digits: u32,
    #[serde(default = "default_anchor")]
    pub anchor: Anchor,
    #[serde(default = "default_margin")]
    pub margin: f32,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default)]
    pub color: String,
    /// Цвет подложки под номером. Пусто — без подложки.
    #[serde(default)]
    pub background: Option<String>,
    /// Ограничение по страницам внутри каждого документа.
    #[serde(default)]
    pub pages: Option<String>,
    /// Куда складывать результат. Пусто — рядом с исходниками.
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Что дописать к имени файла.
    #[serde(default = "default_suffix_name")]
    pub file_suffix: String,
}

fn default_start() -> u64 {
    1
}
fn default_step() -> u64 {
    1
}
fn default_digits() -> u32 {
    6
}
fn default_anchor() -> Anchor {
    Anchor::BottomRight
}
fn default_margin() -> f32 {
    18.0
}
fn default_font_size() -> f32 {
    9.0
}
fn default_suffix_name() -> String {
    "bates".into()
}

impl Default for BatesOptions {
    fn default() -> Self {
        BatesOptions {
            prefix: String::new(),
            suffix: String::new(),
            start: 1,
            step: 1,
            digits: 6,
            anchor: Anchor::BottomRight,
            margin: 18.0,
            font_size: 9.0,
            font_family: None,
            color: String::new(),
            background: None,
            pages: None,
            output_dir: None,
            file_suffix: "bates".into(),
        }
    }
}

impl BatesOptions {
    /// Собирает штамп для конкретного номера.
    pub fn render(&self, value: u64) -> String {
        format!(
            "{}{:0width$}{}",
            self.prefix,
            value,
            self.suffix,
            width = self.digits.min(18) as usize
        )
    }
}

/// Какие номера достались одному файлу.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatesAssignment {
    pub source: String,
    pub output: String,
    pub pages_stamped: u32,
    pub first_label: String,
    pub last_label: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatesReport {
    pub outcome: OpOutcome,
    pub assignments: Vec<BatesAssignment>,
    /// Следующий свободный номер — пригодится, если пачку продолжат позже.
    pub next_number: u64,
}

/// Файлы, которые операция уже успела промаркировать.
///
/// Если операцию остановили, написанные файлы убираются: человек просил
/// остановить, а не получить половину пачки с пропусками в нумерации.
struct StampedFiles {
    paths: Vec<PathBuf>,
    keep: bool,
}

impl Drop for StampedFiles {
    fn drop(&mut self) {
        if !self.keep {
            for path in &self.paths {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

pub fn apply(sources: &[SourceRef], options: &BatesOptions) -> AppResult<BatesReport> {
    apply_watched(sources, options, &crate::ops::cancel::Watch::quiet())
}

/// [`apply`] с отменой и ходом работы: флаг проверяется на границе документа и
/// страницы.
pub fn apply_watched(
    sources: &[SourceRef],
    options: &BatesOptions,
    watch: &crate::ops::cancel::Watch,
) -> AppResult<BatesReport> {
    let timer = Timer::start();
    watch.check()?;
    if sources.is_empty() {
        return Err(AppError::msg("Не выбрано ни одного документа"));
    }

    let mut counter = options.start;
    let mut assignments = Vec::with_capacity(sources.len());
    let mut outputs = StampedFiles {
        paths: Vec::with_capacity(sources.len()),
        keep: false,
    };
    let mut total_pages = 0u32;

    let color = if options.color.is_empty() {
        Rgb::default()
    } else {
        Rgb::parse(&options.color)
    };
    let background = options.background.as_deref().map(Rgb::parse);
    let family = options.font_family.as_deref().unwrap_or("sans");

    for source in sources {
        watch.check()?;
        let input = source.as_path();
        let output = match options.output_dir.as_deref().filter(|d| !d.trim().is_empty()) {
            Some(dir) => {
                let dir = Path::new(dir);
                std::fs::create_dir_all(dir)?;
                let stem = input
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "document".into());
                util::unique_path(dir, &format!("{stem}_{}", options.file_suffix), "pdf")
            }
            None => util::derive_output_path(&input, &options.file_suffix, "pdf"),
        };

        let mut doc = pdfdoc::load(&input, source.password())?;
        let pages = pdfdoc::page_ids(&doc);
        let page_count = pages.len() as u32;
        let spec = options.pages.clone().unwrap_or_default();
        let targets = util::parse_page_ranges(&spec, page_count)?;

        // Все подписи известны заранее — шрифт узнаёт полный набор символов до
        // того, как попадёт в документ.
        let labels: Vec<String> = (0..targets.len())
            .map(|i| options.render(counter + i as u64 * options.step))
            .collect();

        let mut font = TextFont::load_named_for(family, &labels.concat());
        for label in &labels {
            font.prepare(label);
        }
        let font_id = font.install(&mut doc)?;

        let total_targets = targets.len() as u32;
        for (i, number) in targets.iter().enumerate() {
            watch.check()?;
            let page_id = pages[(*number - 1) as usize];
            let area = pdfdoc::visible_box(&doc, page_id);
            let label = &labels[i];

            let font_name = pdfdoc::free_resource_name(&doc, page_id, "Font", "MPBF");
            pdfdoc::add_page_resource(&mut doc, page_id, "Font", &font_name, font_id)?;

            let text_width = font.width(label, options.font_size);
            let text_height = font.cap_height(options.font_size);
            let (x, y) = options
                .anchor
                .place(area, text_width, text_height, options.margin);

            let mut ops: Vec<Operation> = Vec::new();

            if let Some(bg) = background {
                // Подложка с небольшим полем, чтобы номер не касался краёв.
                let pad = options.font_size * 0.3;
                ops.push(Operation::new(
                    "rg",
                    vec![
                        Object::Real(bg.r),
                        Object::Real(bg.g),
                        Object::Real(bg.b),
                    ],
                ));
                ops.push(Operation::new(
                    "re",
                    vec![
                        Object::Real(x - pad),
                        Object::Real(y - pad),
                        Object::Real(text_width + pad * 2.0),
                        Object::Real(text_height + pad * 2.0),
                    ],
                ));
                ops.push(Operation::new("f", vec![]));
            }

            ops.push(Operation::new(
                "rg",
                vec![
                    Object::Real(color.r),
                    Object::Real(color.g),
                    Object::Real(color.b),
                ],
            ));
            ops.push(Operation::new("BT", vec![]));
            ops.push(Operation::new(
                "Tf",
                vec![
                    Object::Name(font_name.as_bytes().to_vec()),
                    Object::Real(options.font_size),
                ],
            ));
            ops.push(Operation::new(
                "Td",
                vec![Object::Real(x), Object::Real(y)],
            ));
            ops.extend(font.show(label, options.font_size));
            ops.push(Operation::new("ET", vec![]));

            let bytes = Content { operations: ops }.encode().map_err(AppError::Pdf)?;
            pdfdoc::overlay(&mut doc, page_id, bytes)?;
            progress::page(i as u32 + 1, total_targets, *number);
        }

        watch.check()?;
        pdfdoc::save(&mut doc, &output)?;

        assignments.push(BatesAssignment {
            source: util::path_str(&input),
            output: util::path_str(&output),
            pages_stamped: targets.len() as u32,
            first_label: labels.first().cloned().unwrap_or_default(),
            last_label: labels.last().cloned().unwrap_or_default(),
        });
        counter += targets.len() as u64 * options.step;
        total_pages += targets.len() as u32;
        outputs.paths.push(output);
    }

    outputs.keep = true;
    Ok(BatesReport {
        outcome: OpOutcome::many(&outputs.paths, total_pages, timer.ms())
            .note(format!("Промаркировано листов: {total_pages}")),
        assignments,
        next_number: counter,
    })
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

    /// Остановленная нумерация Бейтса: ошибка отмены и ни одного лишнего файла.
    #[test]
    fn остановленная_нумерация_не_оставляет_файлов() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-bates");
        let first = crate::ops::cancel::sample_pdf(&dir, "первый.pdf");
        let second = crate::ops::cancel::sample_pdf(&dir, "второй.pdf");
        let flag = AtomicBool::new(true);
        let watch = crate::ops::cancel::Watch::new(&flag);
        let options: BatesOptions = serde_json::from_str("{}").expect("параметры по умолчанию");

        let error = apply_watched(&[source_of(&first), source_of(&second)], &options, &watch)
            .expect_err("операция должна остановиться");
        assert!(matches!(error, AppError::Cancelled));

        let files: Vec<String> = std::fs::read_dir(&dir)
            .expect("каталог")
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(files.len(), 2, "остались лишние файлы: {files:?}");
    }

    /// Файлы, написанные до остановки, убираются: половина пачки с пропусками
    /// в нумерации человеку не нужна.
    #[test]
    fn написанные_до_остановки_файлы_убираются() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-bates-drop");
        std::fs::create_dir_all(&dir).expect("каталог");
        let path = dir.join("помечен.pdf");
        std::fs::write(&path, b"x").expect("файл");

        {
            let mut files = StampedFiles {
                paths: vec![path.clone()],
                keep: false,
            };
            files.paths.push(dir.join("ещё.pdf"));
            std::fs::write(&dir.join("ещё.pdf"), b"y").expect("файл");
        }

        assert!(!path.exists(), "файл остался после остановки");
        assert!(!dir.join("ещё.pdf").exists(), "второй файл остался");
    }
}
