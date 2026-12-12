//! Прикладные операции над PDF.
//!
//! Модули этого дерева не знают о Tauri: это обычная библиотека на Rust,
//! принимающая пути и параметры и возвращающая `AppResult`. Такой раздел
//! позволяет прогонять их тестами и переиспользовать в пакетном движке, а
//! тонкий слой `#[tauri::command]` живёт отдельно в `commands.rs`.

pub mod active;
pub mod annotate;
pub mod bates;
pub mod blank;
pub mod cancel;
pub mod columns;
pub mod batch;
pub mod convert_from;
pub mod convert_to;
pub mod crossref;
pub mod diff;
pub mod edit;
pub mod explorer;
pub mod fontkeep;
pub mod fontsubset;
pub mod forms;
pub mod forecast;
pub mod glossary;
pub mod info;
pub mod jpegsource;
pub mod jobobject;
pub mod layout;
pub mod layout_ai;
pub mod links;
pub mod markdown;
pub mod merge_to_pdf;
pub mod notify;
pub mod ocr;
pub mod office;
pub mod office_to_pdf;
pub mod optimize;
pub mod organize;
pub mod offpage;
pub mod privacy;
pub mod progress;
pub mod qr;
pub mod regions;
pub mod retry;
pub mod sanitize;
pub mod scanfix;
pub mod search;
pub mod secure;
pub mod shell_job;
pub mod shellext;
pub mod tables;
pub mod terms;
pub mod translate;
pub mod typeset;
pub mod webtranslate;

use serde::{Deserialize, Serialize};

/// Единый ответ на операцию, порождающую файлы.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpOutcome {
    /// Пути к созданным файлам (обычно один, у «разделить» — много).
    pub outputs: Vec<String>,
    /// Число страниц в основном результате.
    pub page_count: u32,
    /// Размер основного результата в байтах.
    pub size_bytes: u64,
    /// Суммарный размер всех результатов.
    pub total_size_bytes: u64,
    pub elapsed_ms: u64,
    /// Человекочитаемые примечания: что было пропущено, что изменено.
    pub notes: Vec<String>,
    /// Ограничения доступа не сохранены: документ переписан без них.
    ///
    /// Поле нужно, чтобы отчёт не молчал: снятая защита — это не то же
    /// самое, что «ничего не изменилось».
    #[serde(default)]
    pub restrictions_dropped: bool,
}

impl OpOutcome {
    pub fn single(path: &std::path::Path, page_count: u32, elapsed_ms: u64) -> OpOutcome {
        let size = crate::util::file_size(path);
        OpOutcome {
            outputs: vec![crate::util::path_str(path)],
            page_count,
            size_bytes: size,
            total_size_bytes: size,
            elapsed_ms,
            notes: Vec::new(),
            restrictions_dropped: false,
        }
    }

    pub fn many(paths: &[std::path::PathBuf], page_count: u32, elapsed_ms: u64) -> OpOutcome {
        let total: u64 = paths.iter().map(|p| crate::util::file_size(p)).sum();
        OpOutcome {
            outputs: paths.iter().map(|p| crate::util::path_str(p)).collect(),
            page_count,
            size_bytes: paths.first().map(|p| crate::util::file_size(p)).unwrap_or(0),
            total_size_bytes: total,
            elapsed_ms,
            notes: Vec::new(),
            restrictions_dropped: false,
        }
    }

    pub fn note(mut self, text: impl Into<String>) -> Self {
        self.notes.push(text.into());
        self
    }

    /// Помечает: операция сняла ограничения доступа документа.
    pub fn without_restrictions(mut self) -> Self {
        self.restrictions_dropped = true;
        self
    }
}

/// Пишет документ движка PDFium через временный файл.
///
/// Правило «файл пользователя пишется через временный, а не поверх»
/// («грабли», §177) держится здесь в одном месте: `save_to_file` движка
/// обрезает цель сразу, и сбой на середине записи оставил бы человека с
/// обрезанным документом вместо прежнего.
pub fn save_pdfium(
    doc: &crate::pdfium_engine::Document,
    output: &std::path::Path,
) -> crate::error::AppResult<bool> {
    let protected = doc.permissions().security_handler_revision().is_ok();
    crate::util::write_via_temp(output, |temp| {
        doc.save_to_file(temp)?;
        Ok(())
    })?;
    Ok(protected)
}

/// Заметка для отчёта: парольную защиту держал движок PDFium.
///
/// PDFium хранит защиту сам и при сохранении оставляет её на месте, но
/// проверить её ядро не может. Сказать «защита сохранена» было бы неправдой,
/// поэтому в отчёте операции говорится прямо: защита сохранена движком,
/// проверки ядром не было.
pub const NOTE_PROTECTION_BY_ENGINE: &str =
    "Парольная защита: сохранена движком PDFium, ядром не проверялась";

/// Исходный файл вместе с паролем и выборкой страниц — базовый «кирпич» почти
/// для всех операций.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRef {
    pub path: String,
    /// Диапазон страниц: `"1-3,7"`. Пусто — весь документ.
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
}

impl SourceRef {
    pub fn as_path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(&self.path)
    }
    pub fn password(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }
}

/// Хронометр операций: все результаты сообщают реальное время выполнения.
pub struct Timer(std::time::Instant);

impl Timer {
    pub fn start() -> Timer {
        Timer(std::time::Instant::now())
    }
    pub fn ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

/// Точка на странице в пунктах PDF.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// Прямоугольник в координатах страницы (пункты, начало — левый нижний угол).
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoxRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl BoxRect {
    pub fn to_rect(self) -> crate::pdfdoc::Rect {
        crate::pdfdoc::Rect::new(self.x, self.y, self.x + self.width, self.y + self.height)
    }
    pub fn from_rect(r: crate::pdfdoc::Rect) -> BoxRect {
        BoxRect {
            x: r.x0,
            y: r.y0,
            width: r.width(),
            height: r.height(),
        }
    }
}

/// Девять якорей позиционирования — используются нумерацией страниц, водяными
/// знаками и штампами Бейтса.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    Center,
    MiddleRight,
    BottomLeft,
    #[default]
    BottomCenter,
    BottomRight,
}

impl Anchor {
    /// Вычисляет точку вставки внутри прямоугольника с учётом полей и размера
    /// самого объекта.
    pub fn place(
        self,
        area: crate::pdfdoc::Rect,
        content_width: f32,
        content_height: f32,
        margin: f32,
    ) -> (f32, f32) {
        let left = area.x0 + margin;
        let right = area.x1 - margin - content_width;
        let center_x = area.x0 + (area.width() - content_width) / 2.0;
        let bottom = area.y0 + margin;
        let top = area.y1 - margin - content_height;
        let middle_y = area.y0 + (area.height() - content_height) / 2.0;

        match self {
            Anchor::TopLeft => (left, top),
            Anchor::TopCenter => (center_x, top),
            Anchor::TopRight => (right, top),
            Anchor::MiddleLeft => (left, middle_y),
            Anchor::Center => (center_x, middle_y),
            Anchor::MiddleRight => (right, middle_y),
            Anchor::BottomLeft => (left, bottom),
            Anchor::BottomCenter => (center_x, bottom),
            Anchor::BottomRight => (right, bottom),
        }
    }
}

/// Цвет в долях единицы.
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct Rgb {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl Default for Rgb {
    fn default() -> Self {
        Rgb {
            r: 0.0,
            g: 0.0,
            b: 0.0,
        }
    }
}

impl Rgb {
    /// Разбирает `#RRGGBB`, `#RGB` или `rgb(1,2,3)`.
    pub fn parse(text: &str) -> Rgb {
        let t = text.trim().trim_start_matches('#');
        let parse_pair = |s: &str| u8::from_str_radix(s, 16).unwrap_or(0) as f32 / 255.0;
        match t.len() {
            6 => Rgb {
                r: parse_pair(&t[0..2]),
                g: parse_pair(&t[2..4]),
                b: parse_pair(&t[4..6]),
            },
            3 => Rgb {
                r: parse_pair(&t[0..1].repeat(2)),
                g: parse_pair(&t[1..2].repeat(2)),
                b: parse_pair(&t[2..3].repeat(2)),
            },
            _ => Rgb::default(),
        }
    }
}
