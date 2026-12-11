//! Пакетная обработка: цепочка действий, применённая к папке документов.
//!
//! ## Устройство
//!
//! Задание — это список файлов и **конвейер** шагов. Каждый шаг получает на
//! вход результат предыдущего, промежуточные файлы живут во временной папке и
//! удаляются в конце. Наружу выходит только итог. Такая схема позволяет
//! собирать осмысленные последовательности вроде «сжать → вычистить метаданные
//! → зашифровать» без ручного перекладывания файлов.
//!
//! ## Почему `rayon`
//!
//! Файлы независимы друг от друга — это классическая «неловко параллельная»
//! задача, и `rayon` решает её одной строкой: `par_iter`. Он сам делит работу
//! между потоками и сам перераспределяет её, если один документ оказался
//! тяжелее остальных (work stealing). Ручной пул потоков дал бы то же самое, но
//! с кодом, который надо отлаживать.
//!
//! Оговорка про PDFium: движок не потокобезопасен, и обёртка сериализует
//! обращения к нему через мьютекс. Поэтому шаги, работающие с растром
//! (растеризация, распознавание, экспорт в картинки), масштабируются хуже, чем
//! чисто структурные (сжатие, шифрование, очистка метаданных) — те ускоряются
//! линейно по числу ядер.
//!
//! ## Отзывчивость интерфейса
//!
//! Обработка никогда не идёт в потоке интерфейса: наружу отдаётся канал
//! событий прогресса, а само задание крутится в фоне и умеет останавливаться
//! по флагу отмены между файлами и между шагами.
//!
//! ## Вопрос по ходу дела
//!
//! Проблемный документ больше не обрывает задание молча: ядро задаёт вопрос
//! через `on_question` и ждёт ответа — пропустить, заменить другим файлом или
//! остановиться. Оболочка отправляет вопрос событием и возвращает ответ
//! командой; ядро про Tauri по-прежнему не знает.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::{
    convert_from, edit, optimize, organize, privacy, secure, SourceRef, Timer,
};
use crate::util;

// ---------------------------------------------------------------------------
// Описание конвейера
// ---------------------------------------------------------------------------

/// Один шаг обработки. Порядок в списке — порядок применения.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum BatchStep {
    /// Сжать документ.
    Compress {
        #[serde(default)]
        options: optimize::CompressOptions,
    },
    /// Починить структуру.
    Repair,
    /// Стереть метаданные.
    ShredMetadata {
        #[serde(default)]
        options: privacy::ShredderOptions,
    },
    /// Скрыть персональные данные.
    Redact {
        #[serde(default)]
        options: privacy::RedactOptions,
    },
    /// Поставить пароль и ограничения.
    Protect { options: secure::ProtectOptions },
    /// Снять защиту.
    Unlock,
    /// Нанести водяной знак.
    Watermark { options: edit::WatermarkOptions },
    /// Пронумеровать страницы.
    PageNumbers {
        #[serde(default)]
        options: edit::PageNumberOptions,
    },
    /// Повернуть страницы.
    Rotate {
        #[serde(default)]
        pages: String,
        angle: i64,
        #[serde(default)]
        mode: organize::RotateMode,
    },
    /// Обрезать поля.
    Crop { options: edit::CropOptions },
    /// Оставить только указанные страницы.
    ExtractPages { pages: String },
    /// Удалить указанные страницы.
    DeletePages { pages: String },
    /// Привести к PDF/A.
    ToPdfa,
    /// Выгрузить страницы картинками. Завершающий шаг: дальше цепочка не идёт.
    ToImages {
        #[serde(default)]
        options: convert_from::ToImagesOptions,
    },
    /// Сохранить как документ Word. Завершающий шаг.
    ToDocx {
        #[serde(default)]
        options: convert_from::ToDocxOptions,
    },
    /// Сохранить как книгу Excel. Завершающий шаг.
    ToXlsx {
        #[serde(default)]
        options: convert_from::ToXlsxOptions,
    },
    /// Сохранить как текст. Завершающий шаг.
    ToText {
        #[serde(default)]
        options: convert_from::ToTextOptions,
    },
}

impl BatchStep {
    /// Человеческое название — попадает в события прогресса и в отчёт.
    pub fn label(&self) -> &'static str {
        match self {
            BatchStep::Compress { .. } => "Сжатие",
            BatchStep::Repair => "Восстановление",
            BatchStep::ShredMetadata { .. } => "Очистка метаданных",
            BatchStep::Redact { .. } => "Анонимизация",
            BatchStep::Protect { .. } => "Шифрование",
            BatchStep::Unlock => "Снятие защиты",
            BatchStep::Watermark { .. } => "Водяной знак",
            BatchStep::PageNumbers { .. } => "Нумерация страниц",
            BatchStep::Rotate { .. } => "Поворот",
            BatchStep::Crop { .. } => "Обрезка",
            BatchStep::ExtractPages { .. } => "Извлечение страниц",
            BatchStep::DeletePages { .. } => "Удаление страниц",
            BatchStep::ToPdfa => "Приведение к PDF/A",
            BatchStep::ToImages { .. } => "Экспорт в изображения",
            BatchStep::ToDocx { .. } => "Экспорт в Word",
            BatchStep::ToXlsx { .. } => "Экспорт в Excel",
            BatchStep::ToText { .. } => "Экспорт в текст",
        }
    }

    /// Шаг выдаёт не-PDF и потому обязан быть последним.
    fn is_terminal(&self) -> bool {
        matches!(
            self,
            BatchStep::ToImages { .. }
                | BatchStep::ToDocx { .. }
                | BatchStep::ToXlsx { .. }
                | BatchStep::ToText { .. }
        )
    }

    fn output_extension(&self) -> &'static str {
        match self {
            BatchStep::ToDocx { .. } => "docx",
            BatchStep::ToXlsx { .. } => "xlsx",
            BatchStep::ToText { .. } => "txt",
            _ => "pdf",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchJob {
    /// Пути к файлам. Каталоги раскрываются автоматически.
    pub inputs: Vec<String>,
    /// Заходить ли во вложенные папки.
    #[serde(default)]
    pub recursive: bool,
    /// Куда складывать результат. Пусто — рядом с исходниками.
    #[serde(default)]
    pub output_dir: Option<String>,
    /// Что дописать к имени файла.
    #[serde(default = "default_suffix")]
    pub suffix: String,
    /// Пароль, общий для всех файлов задания.
    #[serde(default)]
    pub password: Option<String>,
    pub steps: Vec<BatchStep>,
    /// Число одновременно обрабатываемых файлов. 0 — по числу ядер.
    #[serde(default)]
    pub parallelism: usize,
    /// Что делать, когда документ не обработался.
    #[serde(default)]
    pub on_error: OnError,
}

/// Что делать, когда документ не обработался.
///
/// Раньше варианта было два — идти дальше или остановиться, — и остановка
/// была окончательной: о проблемном документе человек узнавал только из
/// отчёта, когда остальные файлы уже лежали готовыми. Теперь остановка
/// превратилась в вопрос: задание ждёт решения и продолжает работу по ответу.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum OnError {
    /// Спросить, что делать с проблемным документом.
    #[default]
    Ask,
    /// Пропустить проблемный документ и обрабатывать остальные.
    Skip,
    /// Остановить задание на первом же проблемном документе.
    Stop,
}

fn default_suffix() -> String {
    "обработано".into()
}

// ---------------------------------------------------------------------------
// Прогресс и результат
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchProgress {
    pub job_id: String,
    pub file_index: usize,
    pub total_files: usize,
    pub file_name: String,
    pub step_index: usize,
    pub total_steps: usize,
    pub step_label: String,
    /// Общая готовность, 0…1.
    pub fraction: f32,
    pub completed_files: usize,
    pub failed_files: usize,
}

/// Вопрос по ходу дела: задание встало на проблемном документе и ждёт решения.
///
/// Ядро про Tauri не знает, поэтому вопрос — обычная структура: оболочка
/// отправляет её событием в интерфейс и возвращает ответ.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchQuestion {
    pub job_id: String,
    /// Номер файла в задании, с нуля.
    pub file_index: usize,
    pub total_files: usize,
    pub file_name: String,
    pub input: String,
    /// На каком шаге споткнулись.
    pub step_label: String,
    /// Что именно не получилось — текст ошибки ядра.
    pub error: String,
}

/// Ответ на вопрос по ходу дела.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum BatchAnswer {
    /// Пропустить этот документ и идти дальше.
    Skip,
    /// Пропустить и все следующие проблемные документы.
    SkipAll,
    /// Обработать вместо проблемного другой файл.
    Replace { path: String },
    /// Остановить задание.
    Stop,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchFileResult {
    pub input: String,
    pub outputs: Vec<String>,
    pub ok: bool,
    /// Документ пропущен по решению человека, а не сломался сам.
    pub skipped: bool,
    /// Какой файл обработали вместо проблемного.
    pub replaced_with: Option<String>,
    pub error: Option<String>,
    pub elapsed_ms: u64,
    pub size_before: u64,
    pub size_after: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchReport {
    pub job_id: String,
    pub results: Vec<BatchFileResult>,
    pub succeeded: usize,
    pub failed: usize,
    /// Сколько документов пропущено по решению человека.
    pub skipped: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub total_size_before: u64,
    pub total_size_after: u64,
}

/// Задаёт вопросы по ходу дела: по одному за раз и помнит «пропускать все».
struct Questions<F> {
    ask: F,
    cancel: Arc<AtomicBool>,
    /// `Some(SkipAll)` — человек уже решил не спрашивать дальше.
    memory: Mutex<Option<BatchAnswer>>,
}

impl<F> Questions<F>
where
    F: Fn(BatchQuestion) -> BatchAnswer + Send + Sync,
{
    fn resolve(&self, question: BatchQuestion) -> BatchAnswer {
        // Замок держится, пока человек думает: второй вопрос появится только
        // после ответа на первый, а не вторым окном поверх первого.
        let mut memory = self.memory.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(answer) = memory.clone() {
            return answer;
        }
        if self.cancel.load(Ordering::Relaxed) {
            // Задание уже останавливают — спрашивать не о чем.
            return BatchAnswer::Stop;
        }
        let answer = (self.ask)(question);
        if answer == BatchAnswer::SkipAll {
            *memory = Some(BatchAnswer::SkipAll);
        }
        answer
    }
}

// ---------------------------------------------------------------------------
// Выполнение
// ---------------------------------------------------------------------------

/// Раскрывает каталоги в списки файлов и убирает дубликаты.
fn expand_inputs(job: &BatchJob) -> AppResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    for input in &job.inputs {
        let path = PathBuf::from(input);
        if path.is_dir() {
            files.extend(organize::collect_pdfs(&path, job.recursive)?);
        } else if path.is_file() {
            files.push(path);
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(AppError::msg(
            "Не найдено ни одного файла для обработки",
        ));
    }
    Ok(files)
}

/// Применяет один шаг: читает `input`, пишет в `output`.
fn run_step(
    step: &BatchStep,
    input: &Path,
    output: &Path,
    password: Option<&str>,
    cancel: &AtomicBool,
) -> AppResult<Vec<PathBuf>> {
    // Шаг получает тот же флаг, что и само задание: остановка внутри шага
    // приходит из пакета, а не из окна.
    let watch = crate::ops::cancel::Watch::new(cancel);
    let source = SourceRef {
        path: util::path_str(input),
        pages: None,
        password: password.map(|s| s.to_string()),
    };

    let outcome = match step {
        BatchStep::Compress { options } => {
            optimize::compress_watched(&source, options, output, &watch)?.outcome
        }
        BatchStep::Repair => optimize::repair(&source, output)?.outcome,
        BatchStep::ShredMetadata { options } => {
            privacy::shred_metadata(&source, options, output)?.outcome
        }
        BatchStep::Redact { options } => privacy::redact(&source, options, output)?.outcome,
        BatchStep::Protect { options } => secure::protect(&source, options, output)?,
        BatchStep::Unlock => secure::unlock(&source, output)?,
        BatchStep::Watermark { options } => edit::watermark_watched(&source, options, output, &watch)?,
        BatchStep::PageNumbers { options } => {
            edit::add_page_numbers_watched(&source, options, output, &watch)?
        }
        BatchStep::Rotate { pages, angle, mode } => {
            organize::rotate(&source, pages, *angle, *mode, output)?
        }
        BatchStep::Crop { options } => edit::crop_watched(&source, options, output, &watch)?,
        BatchStep::ExtractPages { pages } => organize::extract_pages(&source, pages, output)?,
        BatchStep::DeletePages { pages } => organize::delete_pages(&source, pages, output)?,
        BatchStep::ToPdfa => convert_from::to_pdfa(&source, output)?.outcome,
        BatchStep::ToImages { options } => {
            // Картинок много — им нужна собственная папка рядом с результатом.
            let dir = output.with_extension("");
            std::fs::create_dir_all(&dir)?;
            convert_from::to_images(&source, options, Some(&dir))?
        }
        BatchStep::ToDocx { options } => {
            convert_from::to_docx_watched(&source, options, output, &watch)?
        }
        BatchStep::ToXlsx { options } => {
            convert_from::to_xlsx_watched(&source, options, output, &watch)?
        }
        BatchStep::ToText { options } => convert_from::to_text(&source, options, output)?,
    };

    Ok(outcome.outputs.iter().map(PathBuf::from).collect())
}

/// Обрабатывает один файл всей цепочкой.
fn process_file(
    file: &Path,
    job: &BatchJob,
    work_root: &Path,
    cancel: &AtomicBool,
    report_step: &dyn Fn(usize, &BatchStep),
    names: &NameRegistry,
) -> AppResult<Vec<PathBuf>> {
    let work = work_root.join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&work)?;

    let result = (|| -> AppResult<Vec<PathBuf>> {
        let mut current = file.to_path_buf();
        let mut produced: Vec<PathBuf> = Vec::new();

        for (index, step) in job.steps.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(AppError::msg("Задание остановлено"));
            }
            report_step(index, step);

            let is_last = index + 1 == job.steps.len();
            let extension = step.output_extension();

            // Последний шаг пишет сразу в итоговую папку — лишнего копирования
            // на десятках мегабайт не происходит.
            let target = if is_last {
                final_output_path(file, job, extension, names)?
            } else {
                work.join(format!("шаг{index}.{extension}"))
            };

            let step_outputs =
                match run_step(step, &current, &target, job.password.as_deref(), cancel) {
                    Ok(outputs) => outputs,
                    // Остановка внутри шага — то же самое, что остановка между
                    // шагами: задание останавливается, а не задаёт вопрос.
                    Err(AppError::Cancelled) => {
                        return Err(AppError::msg("Задание остановлено"))
                    }
                    Err(error) => return Err(error),
                };

            if step.is_terminal() {
                produced = step_outputs;
                break;
            }
            produced = step_outputs;
            current = target;
        }

        Ok(produced)
    })();

    let _ = std::fs::remove_dir_all(&work);
    result
}

/// Реестр занятых имён результата.
///
/// Файлы в пакете обрабатываются параллельно, и проверка «есть ли такой файл»
/// на диске до записи давала гонку: два потока одновременно решали, что имя
/// свободно, и один результат затирал другой. Имя резервируется под замком до
/// начала обработки файла.
#[derive(Default)]
struct NameRegistry {
    taken: Mutex<std::collections::HashSet<PathBuf>>,
}

impl NameRegistry {
    fn reserve(&self, dir: &Path, base: &str, ext: &str) -> PathBuf {
        let mut taken = self.taken.lock().unwrap_or_else(|error| error.into_inner());
        util::unique_path_reserved(dir, base, ext, &mut taken)
    }
}

fn final_output_path(
    input: &Path,
    job: &BatchJob,
    extension: &str,
    names: &NameRegistry,
) -> AppResult<PathBuf> {
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".into());
    let name = if job.suffix.trim().is_empty() {
        stem
    } else {
        format!("{stem}_{}", job.suffix.trim())
    };

    let dir = match job.output_dir.as_deref().filter(|d| !d.trim().is_empty()) {
        Some(d) => PathBuf::from(d),
        None => input.parent().unwrap_or_else(|| Path::new(".")).to_path_buf(),
    };
    std::fs::create_dir_all(&dir)?;
    Ok(names.reserve(&dir, &name, extension))
}

/// Запускает задание. Блокирует вызывающий поток, поэтому вызывать её нужно из
/// фоновой задачи; отчёт о ходе работы уходит через `on_progress`.
///
/// `on_question` отвечает за вопросы по ходу дела: когда документ не
/// обработался, а `on_error` — `Ask`, ядро зовёт её и ждёт решения.
pub fn run(
    job: &BatchJob,
    job_id: &str,
    cancel: Arc<AtomicBool>,
    on_progress: impl Fn(BatchProgress) + Send + Sync,
    on_question: impl Fn(BatchQuestion) -> BatchAnswer + Send + Sync,
) -> AppResult<BatchReport> {
    let timer = Timer::start();
    if job.steps.is_empty() {
        return Err(AppError::msg("В задании нет ни одного действия"));
    }
    // Шаг, выдающий не-PDF, обрывает цепочку — предупреждаем заранее, а не
    // после часа обработки.
    if let Some(position) = job.steps.iter().position(BatchStep::is_terminal) {
        if position + 1 != job.steps.len() {
            return Err(AppError::msg(format!(
                "Шаг «{}» создаёт файл не в формате PDF, поэтому должен быть последним",
                job.steps[position].label()
            )));
        }
    }

    let files = expand_inputs(job)?;
    let total_files = files.len();
    let total_steps = job.steps.len();
    let work_root = util::scratch_dir("batch")?;
    // Имена результатов резервируются до обработки файла: потоки пула идут
    // параллельно, и «свободно ли имя» на диске они проверяли бы одновременно.
    let names = NameRegistry::default();

    let completed = AtomicUsize::new(0);
    let failed = AtomicUsize::new(0);
    let skipped = AtomicUsize::new(0);
    let questions = Questions {
        ask: on_question,
        cancel: cancel.clone(),
        memory: Mutex::new(None),
    };

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(if job.parallelism == 0 {
            // Оставляем одно ядро интерфейсу: полностью загруженная машина
            // ощущается как зависшая, даже если формально всё работает.
            (num_cpus().saturating_sub(1)).max(1)
        } else {
            job.parallelism
        })
        .build()
        .map_err(|e| AppError::msg(format!("Не удалось создать пул потоков: {e}")))?;

    let results: Vec<BatchFileResult> = pool.install(|| {
        files
            .par_iter()
            .enumerate()
            .map(|(index, file)| {
                let file_timer = Timer::start();
                let mut size_before = util::file_size(file);
                let name = file
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();

                if cancel.load(Ordering::Relaxed) {
                    return BatchFileResult {
                        input: util::path_str(file),
                        outputs: Vec::new(),
                        ok: false,
                        skipped: false,
                        replaced_with: None,
                        error: Some("Отменено".into()),
                        elapsed_ms: 0,
                        size_before,
                        size_after: 0,
                    };
                }

                // Какой шаг выполнялся, когда файл сломался: без этого вопрос не
                // объясняет, что именно не получилось.
                let step_at_failure = AtomicUsize::new(0);
                let report_step = |step_index: usize, step: &BatchStep| {
                    step_at_failure.store(step_index, Ordering::Relaxed);
                    let done = completed.load(Ordering::Relaxed);
                    let fraction = (done as f32 * total_steps as f32 + step_index as f32)
                        / (total_files as f32 * total_steps as f32).max(1.0);
                    on_progress(BatchProgress {
                        job_id: job_id.to_string(),
                        file_index: index,
                        total_files,
                        file_name: name.clone(),
                        step_index,
                        total_steps,
                        step_label: step.label().to_string(),
                        fraction: fraction.clamp(0.0, 1.0),
                        completed_files: done,
                        failed_files: failed.load(Ordering::Relaxed),
                    });
                };

                let mut attempt = process_file(file, job, &work_root, &cancel, &report_step, &names);
                let mut skipped_by_user = false;
                let mut replaced_with = None;

                // Вопрос по ходу дела: задание не останавливается подчистую, а
                // ждёт решения — пропустить, заменить другим файлом или остановиться.
                if attempt.is_err() && job.on_error == OnError::Ask {
                    let error = attempt
                        .as_ref()
                        .err()
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    let question = BatchQuestion {
                        job_id: job_id.to_string(),
                        file_index: index,
                        total_files,
                        file_name: name.clone(),
                        input: util::path_str(file),
                        step_label: job
                            .steps
                            .get(step_at_failure.load(Ordering::Relaxed))
                            .map(|step| step.label().to_string())
                            .unwrap_or_default(),
                        error,
                    };
                    match questions.resolve(question) {
                        BatchAnswer::Skip | BatchAnswer::SkipAll => skipped_by_user = true,
                        BatchAnswer::Replace { path } => {
                            let replacement = PathBuf::from(path);
                            if replacement.is_file() {
                                replaced_with = Some(util::path_str(&replacement));
                                size_before = util::file_size(&replacement);
                                attempt = process_file(
                                    &replacement,
                                    job,
                                    &work_root,
                                    &cancel,
                                    &report_step,
                                    &names,
                                );
                            } else {
                                attempt = Err(AppError::msg("Файл для замены не найден"));
                            }
                        }
                        BatchAnswer::Stop => cancel.store(true, Ordering::Relaxed),
                    }
                }

                match attempt {
                    Ok(outputs) => {
                        completed.fetch_add(1, Ordering::Relaxed);
                        let size_after = outputs.first().map(|p| util::file_size(p)).unwrap_or(0);
                        BatchFileResult {
                            input: util::path_str(file),
                            outputs: outputs.iter().map(|p| util::path_str(p)).collect(),
                            ok: true,
                            skipped: false,
                            replaced_with,
                            error: None,
                            elapsed_ms: file_timer.ms(),
                            size_before,
                            size_after,
                        }
                    }
                    Err(error) => {
                        completed.fetch_add(1, Ordering::Relaxed);
                        if skipped_by_user {
                            skipped.fetch_add(1, Ordering::Relaxed);
                        } else {
                            failed.fetch_add(1, Ordering::Relaxed);
                            if job.on_error == OnError::Stop {
                                cancel.store(true, Ordering::Relaxed);
                            }
                        }
                        BatchFileResult {
                            input: util::path_str(file),
                            outputs: Vec::new(),
                            ok: false,
                            skipped: skipped_by_user,
                            replaced_with,
                            error: Some(error.to_string()),
                            elapsed_ms: file_timer.ms(),
                            size_before,
                            size_after: 0,
                        }
                    }
                }
            })
            .collect()
    });

    let _ = std::fs::remove_dir_all(&work_root);

    let succeeded = results.iter().filter(|r| r.ok).count();
    let skipped_count = results.iter().filter(|r| r.skipped).count();
    let failed_count = results.len() - succeeded - skipped_count;
    let total_size_before = results.iter().map(|r| r.size_before).sum();
    let total_size_after = results.iter().map(|r| r.size_after).sum();

    Ok(BatchReport {
        job_id: job_id.to_string(),
        results,
        succeeded,
        failed: failed_count,
        skipped: skipped_count,
        cancelled: cancel.load(Ordering::Relaxed),
        elapsed_ms: timer.ms(),
        total_size_before,
        total_size_after,
    })
}

fn num_cpus() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> BatchQuestion {
        BatchQuestion {
            job_id: "задание".into(),
            file_index: 0,
            total_files: 2,
            file_name: "a.pdf".into(),
            input: "a.pdf".into(),
            step_label: "Сжатие".into(),
            error: "файл повреждён".into(),
        }
    }

    /// Задание без поля `onError` не должно молча останавливаться: по
    /// умолчанию проблемный документ вызывает вопрос, а не конец работы.
    #[test]
    fn on_error_defaults_to_ask() {
        let job: BatchJob =
            serde_json::from_str(r#"{"inputs":[],"steps":[{"op":"repair"}]}"#).unwrap();
        assert_eq!(job.on_error, OnError::Ask);
    }

    /// Ответ приходит из интерфейса объектом с полем `action`; вариант «заменить»
    /// несёт путь к файлу, который обработают вместо проблемного.
    #[test]
    fn answers_come_as_tagged_objects() {
        let parse = |text: &str| serde_json::from_str::<BatchAnswer>(text).unwrap();
        assert_eq!(parse(r#"{"action":"skip"}"#), BatchAnswer::Skip);
        assert_eq!(parse(r#"{"action":"skip-all"}"#), BatchAnswer::SkipAll);
        assert_eq!(parse(r#"{"action":"stop"}"#), BatchAnswer::Stop);
        assert_eq!(
            parse(r#"{"action":"replace","path":"C:\\tmp\\good.pdf"}"#),
            BatchAnswer::Replace {
                path: "C:\\tmp\\good.pdf".into()
            }
        );
    }

    /// «Пропускать все» запоминается: второй проблемный документ не должен
    /// открывать второе окно поверх первого.
    #[test]
    fn skip_all_is_remembered() {
        let asked = AtomicUsize::new(0);
        let questions = Questions {
            ask: |_: BatchQuestion| {
                asked.fetch_add(1, Ordering::Relaxed);
                BatchAnswer::SkipAll
            },
            cancel: Arc::new(AtomicBool::new(false)),
            memory: Mutex::new(None),
        };
        assert_eq!(questions.resolve(question()), BatchAnswer::SkipAll);
        assert_eq!(questions.resolve(question()), BatchAnswer::SkipAll);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
    }

    /// Отменённое задание вопросов не задаёт: останавливать его уже решили.
    #[test]
    fn cancelled_job_is_not_asked() {
        let questions = Questions {
            ask: |_: BatchQuestion| -> BatchAnswer { panic!("отменённое задание не спрашивает") },
            cancel: Arc::new(AtomicBool::new(true)),
            memory: Mutex::new(None),
        };
        assert_eq!(questions.resolve(question()), BatchAnswer::Stop);
    }


    /// Шаг получает флаг задания: остановка внутри шага — та же остановка, а
    /// недописанного файла не остаётся.
    #[test]
    fn остановленный_шаг_возвращает_отмену() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-batch-step");
        let input = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let output = dir.join("сжато.pdf");
        let flag = AtomicBool::new(true);

        let error = run_step(
            &BatchStep::Compress {
                options: Default::default(),
            },
            &input,
            &output,
            None,
            &flag,
        )
        .expect_err("шаг должен остановиться");
        assert!(matches!(error, AppError::Cancelled));
        assert!(!output.exists(), "остановленный шаг оставил файл");
    }

    /// Остановленное задание не обрабатывает файлы, не задаёт вопросов и не
    /// оставляет результатов.
    #[test]
    fn остановленное_задание_не_обрабатывает_файлы() {
        let dir = std::env::temp_dir().join("marinpdf-cancel-batch-run");
        let input = crate::ops::cancel::sample_pdf(&dir, "исходник.pdf");
        let job: BatchJob = serde_json::from_str(&format!(
            r#"{{"inputs":[{}],"steps":[{{"op":"compress"}}]}}"#,
            serde_json::to_string(&util::path_str(&input)).expect("путь")
        ))
        .expect("задание");
        let cancel = Arc::new(AtomicBool::new(true));

        let report = run(
            &job,
            "задание-1",
            cancel,
            |_| {},
            |_| panic!("отменённое задание не спрашивает"),
        )
        .expect("отчёт");

        assert!(report.cancelled, "задание не помечено остановленным");
        assert_eq!(report.succeeded, 0);
        assert!(report.results.iter().all(|result| !result.ok));
        let files = std::fs::read_dir(&dir).expect("каталог").count();
        assert_eq!(files, 1, "остановленное задание оставило файлы");
    }
}
