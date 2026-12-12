//! Извлечение текста против независимого движка: `pdftotext` на корпусе pdf.js.
//!
//! Разбор вёрстки (`info::page_text_lines`: символы → слова → строки)
//! проверяется модульными тестами на придуманных страницах, а ломается на
//! настоящих: повёрнутое содержимое, колонки, ложный полужирный. Здесь каждый
//! файл корпуса читают два движка — наш (PDFium плюс своя группировка) и
//! `pdftotext` из xpdf, — и сравниваются слова. Две меры:
//!
//! * **слова** — F1 по мешку слов: извлеклись ли слова вообще и не рассыпались
//!   ли на буквы;
//! * **пары** — F1 по парам соседних слов, то есть порядок чтения. Мешок слов
//!   его не видит: строки, собранные задом наперёд, дают те же самые слова.
//!
//! Эталон — не истина: у xpdf свои решения о переносах и порядке колонок,
//! а на части файлов он не читает ничего там, где у нас вся статья. Поэтому
//! полезны не сами числа, а их изменение — прогон до правки и после.
//!
//! Текст комментариев и значения полей формы xpdf извлекает вместе со
//! страницей, а мы — нет: поиск по ним сейчас не делается, это решение. Файл,
//! где расхождение объясняется именно им, получает свой исход («аннотации и
//! поля — по решению») и не попадает ни в меры, ни в ухудшения.
//!
//! Каждый файл читается в **отдельном процессе** — этом же тестовом бинарнике,
//! запущенном на один файл. Корпус нарочно собран из сломанных файлов, и
//! падение внутри PDFium — нарушение доступа, а не паника: `catch_unwind` его
//! не ловит, и прогон оборвался бы на первом таком файле. Заодно прогон
//! показывает файлы, на которых программа падает или зависает.
//!
//! Запуск:
//!
//! ```text
//! cargo test --test text_oracle -- --ignored --nocapture corpus
//! ```
//!
//! Переменные окружения:
//! * `MARINPDF_TEXT_CORPUS` — папка с PDF (по умолчанию корпус pdf.js на E:);
//! * `MARINPDF_TEXT_REPORT` — куда записать отчёт (по умолчанию рядом с корпусом);
//! * `MARINPDF_TEXT_BASELINE` — прежний отчёт: тест падает, если какой-то файл
//!   стал читаться хуже или начал падать;
//! * `MARINPDF_PDFTOTEXT` — путь к `pdftotext`, если его нет в `PATH`.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use marinpdf_lib::ops::info;
use marinpdf_lib::pdfdoc;

const DEFAULT_CORPUS: &str = r"E:\corpus\pdfjs\test\pdfs";
const DEFAULT_REPORTS: &str = r"E:\corpus\reports";

/// Меньше слов у эталона — значит, в файле скан или пусто: сравнивать нечего.
const MIN_WORDS: usize = 20;

/// На один файл одной стороне. Самые тяжёлые файлы корпуса читаются за
/// единицы секунд; минута — это уже зависание.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Насколько мера может просесть от прогона к прогону, прежде чем это
/// считается ухудшением. Сама мера детерминирована, но мелкая правка
/// группировки законно сдвигает пробел-другой.
const TOLERANCE: f64 = 0.02;

/// На сколько текст комментариев и полей должен поднять меру, чтобы
/// расхождение считалось ими, а не разбором. На `freetexts.pdf` и
/// `annotation-text-widget.pdf` без них 0 и 0,31; у обычного файла с парой
/// заметок прибавка — сотые.
const OUTSIDE_GAIN: f64 = 0.2;

const CHILD_FILE: &str = "MARINPDF_ORACLE_FILE";
const CHILD_OUT: &str = "MARINPDF_ORACLE_OUT";

/// Половина прогона, которая читает один файл в отдельном процессе.
///
/// Без переменных окружения ничего не делает, поэтому обычный прогон
/// `--ignored` её спокойно проходит. Ответ пишется в файл, а не в stdout:
/// там же печатает сам тестовый раннер.
#[test]
#[ignore]
fn oracle_child_reads_one_file() {
    let (Some(file), Some(out)) = (std::env::var_os(CHILD_FILE), std::env::var_os(CHILD_OUT)) else {
        return;
    };
    let path = Path::new(&file);
    let text = info::extract_text(path, None, None);
    let answer = match &text {
        Ok(text) => format!("OK\n{text}"),
        Err(e) => format!("ERR\n{e}"),
    };
    std::fs::write(&out, answer).expect("не удалось записать ответ");

    // Текст вне страниц читается уже после ответа и чужим движком (`lopdf`):
    // если тот упадёт или зависнет на сломанном файле, родитель возьмёт
    // готовый ответ, и сбой не запишется на счёт нашего разбора.
    if text.is_ok() {
        let outside = std::panic::catch_unwind(|| outside_text(path)).unwrap_or_default();
        let _ = std::fs::write(sidecar(Path::new(&out)), outside);
    }
}

/// Текст, который живёт вне содержимого страниц: комментарии (`/Contents`
/// аннотаций) и значения полей формы (`/V`). pdftotext извлекает его вместе
/// со страницей, а наш разбор — нет: поиск по комментариям и полям сейчас не
/// делается, это решение, а не ошибка (`freetexts.pdf` давал ноль именно
/// поэтому). Здесь он нужен только затем, чтобы такое расхождение узнать.
fn outside_text(path: &Path) -> String {
    let Ok(doc) = pdfdoc::load(path, None) else {
        return String::new();
    };
    let mut out = String::new();
    for object in doc.objects.values() {
        let Ok(dict) = object.as_dict() else {
            continue;
        };
        // У подписи в `/Contents` двоичный PKCS #7, а не текст.
        if dict.has(b"ByteRange") {
            continue;
        }
        for key in [&b"Contents"[..], b"V"] {
            if let Ok(value @ lopdf::Object::String(..)) = dict.get(key) {
                if let Ok(text) = lopdf::decode_text_string(value) {
                    out.push_str(&text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// Файл рядом с ответом, куда процесс кладёт текст вне страниц.
fn sidecar(answer: &Path) -> PathBuf {
    let mut name = answer.as_os_str().to_owned();
    name.push(".outside");
    PathBuf::from(name)
}

#[test]
#[ignore]
fn text_extraction_matches_pdftotext_on_the_corpus() {
    let corpus = env_path("MARINPDF_TEXT_CORPUS", DEFAULT_CORPUS);
    if !corpus.is_dir() {
        println!("корпуса нет ({}) — пропускаем", corpus.display());
        return;
    }
    let pdftotext = std::env::var_os("MARINPDF_PDFTOTEXT").unwrap_or_else(|| "pdftotext".into());
    if Command::new(&pdftotext).arg("-v").output().is_err() {
        println!("pdftotext не найден — пропускаем (MARINPDF_PDFTOTEXT задаёт путь)");
        return;
    }

    let mut files: Vec<PathBuf> = std::fs::read_dir(&corpus)
        .expect("корпус не читается")
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")))
        .collect();
    files.sort();

    let scratch = std::env::temp_dir().join(format!("marinpdf-oracle-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).expect("временная папка");
    let started = Instant::now();
    let mut rows = Vec::with_capacity(files.len());
    for (i, file) in files.iter().enumerate() {
        rows.push(Row {
            name: file_name(file),
            outcome: measure(file, &pdftotext, &scratch),
        });
        if (i + 1) % 100 == 0 {
            println!("{}/{} за {:.0} с", i + 1, files.len(), started.elapsed().as_secs_f64());
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);

    let report = std::env::var_os("MARINPDF_TEXT_REPORT").map(PathBuf::from).unwrap_or_else(|| {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        PathBuf::from(DEFAULT_REPORTS).join(format!("text-oracle-{stamp}.tsv"))
    });
    if let Some(dir) = report.parent() {
        std::fs::create_dir_all(dir).expect("папка отчёта");
    }
    std::fs::write(&report, to_tsv(&rows)).expect("не удалось записать отчёт");

    print_summary(&rows);
    println!("отчёт: {}", report.display());

    let compared = rows.iter().filter(|r| matches!(r.outcome, Outcome::Compared { .. })).count();
    assert!(compared > 0, "сравнивать было нечего: проверьте корпус и pdftotext");

    if let Some(baseline) = std::env::var_os("MARINPDF_TEXT_BASELINE") {
        let before = std::fs::read_to_string(&baseline).expect("прежний отчёт не читается");
        let worse = regressions(&from_tsv(&before), &rows);
        if !worse.is_empty() {
            panic!("хуже, чем в {}:\n{}", PathBuf::from(baseline).display(), worse.join("\n"));
        }
        println!("против {}: ухудшений нет", PathBuf::from(baseline).display());
    }
}

// ---------------------------------------------------------------------------
// Один файл
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    /// Обе стороны прочитали, у эталона достаточно слов.
    Compared { words: usize, word_f1: f64, pair_f1: f64 },
    /// Расхождение — текст комментариев и полей формы, который извлекает
    /// эталон, а мы по решению нет. Ни ошибкой, ни ухудшением не считается.
    Outside { words: usize, word_f1: f64, with_outside: f64 },
    /// У эталона почти нет слов: скан или пустой файл. `letters` — сколько
    /// букв видим мы: по ним узнаётся, не пропал ли текст «только у нас».
    NoText { letters: usize },
    /// У эталона почти нет слов, а мы текст видим. На корпусе pdf.js это
    /// почти всегда отказ самого xpdf (`issue16316.pdf`: у нас статья целиком,
    /// у него одно слово), поэтому меру не считаем — но и молча в «без
    /// текста» не прячем: если такой файл однажды опустеет и у нас, это
    /// ухудшение, которого эталон бы не заметил.
    ///
    /// Опустение меряется буквами, а не словами. Когда правка справа налево
    /// склеила арабские буквы обратно в слова, у `ArabicCIDTrueType.pdf`
    /// слов стало меньше двадцати — при тексте, ставшем наконец верным.
    OnlyOurs { words: usize, letters: usize },
    /// Эталон файл не прочёл (пароль, поломка) — сравнивать не с чем.
    OracleFailed,
    /// Наш разбор вернул ошибку там, где эталон прочёл.
    Error(String),
    /// Процесс упал: паника, нарушение доступа, переполнение стека.
    Crash(String),
    /// Не уложился в `TIMEOUT`.
    Hang,
}

impl Outcome {
    fn label(&self) -> &'static str {
        match self {
            Outcome::Compared { .. } => "сравнен",
            Outcome::Outside { .. } => "аннотации и поля — по решению",
            Outcome::NoText { .. } => "без текста",
            Outcome::OnlyOurs { .. } => "только у нас",
            Outcome::OracleFailed => "эталон не прочёл",
            Outcome::Error(_) => "ошибка",
            Outcome::Crash(_) => "падение",
            Outcome::Hang => "зависание",
        }
    }

    /// Программа упала или зависла — то, что человек увидел бы как поломку.
    fn broke(&self) -> bool {
        matches!(self, Outcome::Crash(_) | Outcome::Hang)
    }
}

struct Row {
    name: String,
    outcome: Outcome,
}

fn measure(file: &Path, pdftotext: &std::ffi::OsStr, scratch: &Path) -> Outcome {
    // Наш разбор — всегда, даже если эталон файл не прочтёт: падение на
    // файле, который не открывает никто, всё равно падение программы.
    let ours = read_ours(file, scratch);
    if let Err(broken) = &ours {
        if broken.broke() {
            return broken.clone();
        }
    }

    // Без `-q`: сообщения нужны. Без данных набора символов (Adobe-Japan1 и
    // соседи — у сборки xpdf из Git их нет) pdftotext не отказывает, а
    // выдаёт кашу, которая случайно задевает коды иврита и арабского
    // (`issue16538.pdf`, японский). Сравнивать с ней — значит записать сбой
    // эталона на наш счёт.
    let mut cmd = Command::new(pdftotext);
    cmd.args(["-enc", "UTF-8"]).arg(file).arg("-");
    let theirs = match run(cmd, TIMEOUT) {
        Some(done)
            if done.status.success()
                && !String::from_utf8_lossy(&done.stderr).contains("Unknown character collection") =>
        {
            String::from_utf8_lossy(&done.stdout).into_owned()
        }
        _ => return Outcome::OracleFailed,
    };
    let reference = words(&theirs);
    if reference.len() < MIN_WORDS {
        let (count, chars) = match &ours {
            Ok(ours) => (words(&ours.text).len(), letters(&ours.text)),
            Err(_) => (0, 0),
        };
        return if count >= MIN_WORDS {
            Outcome::OnlyOurs { words: count, letters: chars }
        } else {
            Outcome::NoText { letters: chars }
        };
    }
    // Только для файлов, которые идут в сравнение. Короткий образец из одних
    // акцентированных букв (`french_diacritics.pdf`: «àÀâÂäÄ…») — честный
    // текст, а по доле Latin-1 неотличим от кракозябр.
    if looks_garbled(&theirs) {
        return Outcome::OracleFailed;
    }
    match ours {
        Ok(ours) => compare(&ours.text, &ours.outside, &reference),
        Err(outcome) => outcome,
    }
}

/// Сравнение нашего текста с эталоном — и проверка, не объясняет ли
/// расхождение текст комментариев и полей формы.
fn compare(text: &str, outside: &str, reference: &[String]) -> Outcome {
    let ours = words(text);
    let theirs = bag(reference.iter().cloned());
    let word_f1 = f1(&bag(ours.iter().cloned()), &theirs);
    let pair_f1 = f1(&bag(pairs(&ours)), &bag(pairs(reference)));
    let outside = words(outside);
    if !outside.is_empty() {
        let with_outside = f1(&bag(ours.iter().chain(&outside).cloned()), &theirs);
        if with_outside >= word_f1 + OUTSIDE_GAIN {
            return Outcome::Outside { words: reference.len(), word_f1, with_outside };
        }
    }
    Outcome::Compared { words: reference.len(), word_f1, pair_f1 }
}

/// Что прочёл наш процесс: текст страниц и, отдельно, текст вне их.
struct Ours {
    text: String,
    outside: String,
}

/// Наш текст файла — из отдельного процесса.
fn read_ours(file: &Path, scratch: &Path) -> Result<Ours, Outcome> {
    let exe = std::env::current_exe().expect("путь к тестовому бинарнику");
    let answer = scratch.join("answer.txt");
    let _ = std::fs::remove_file(&answer);
    let _ = std::fs::remove_file(sidecar(&answer));
    let mut cmd = Command::new(exe);
    cmd.args(["--exact", "oracle_child_reads_one_file", "--ignored", "--test-threads=1", "-q"])
        .env(CHILD_FILE, file)
        .env(CHILD_OUT, &answer);
    let done = run(cmd, TIMEOUT);

    // Ответ пишется раньше, чем читается текст вне страниц: если процесс
    // упал или завис уже после ответа, виноват не наш разбор, а `lopdf`.
    if let Ok(written) = std::fs::read_to_string(&answer) {
        let outside = std::fs::read_to_string(sidecar(&answer)).unwrap_or_default();
        return match written.split_once('\n') {
            Some(("OK", text)) => Ok(Ours { text: text.to_string(), outside }),
            Some(("ERR", message)) => Err(Outcome::Error(message.trim().to_string())),
            _ => Err(Outcome::Crash("ответ не разобран".into())),
        };
    }
    match done {
        None => Err(Outcome::Hang),
        Some(done) if !done.status.success() => {
            Err(Outcome::Crash(describe_failure(done.status, &done.stdout, &done.stderr)))
        }
        Some(_) => Err(Outcome::Crash("процесс завершился, не оставив ответа".into())),
    }
}

/// Паника — строкой из её сообщения, остальное — кодом завершения: по нему на
/// Windows видно, что именно случилось (0xC0000005 — нарушение доступа,
/// 0xC00000FD — переполнение стека).
fn describe_failure(status: ExitStatus, stdout: &[u8], stderr: &[u8]) -> String {
    let output = format!("{}{}", String::from_utf8_lossy(stdout), String::from_utf8_lossy(stderr));
    if let Some(line) = output.lines().find(|l| l.contains("panicked at")) {
        let message = output
            .lines()
            .skip_while(|l| !l.contains("panicked at"))
            .nth(1)
            .unwrap_or("")
            .trim();
        return format!("паника: {} {message}", line.trim());
    }
    match status.code() {
        Some(code) => format!("код 0x{:08X}", code as u32),
        None => "завершён без кода".into(),
    }
}

// ---------------------------------------------------------------------------
// Меры
// ---------------------------------------------------------------------------

/// Слова в порядке чтения, в нижнем регистре. Разделитель — всё, что не буква
/// и не цифра, как и у printcraft: так мера не зависит от того, как движки
/// расставили пробелы вокруг знаков препинания.
///
/// Иероглифы и кана идут без пробелов, и без поправки абзац китайского текста
/// был бы одним «словом»: стоит движкам по-разному разрезать его на строки —
/// и мера падает в ноль при верном тексте (`XiaoBiaoSong.pdf` давал 0,000).
/// Поэтому каждый такой знак — отдельное слово. Хангыль сюда не входит:
/// корейский пишется с пробелами между словами.
///
/// Комбинирующие знаки — огласовки иврита и арабского, диакритика — не
/// буквы и не цифры, и без поправки резали бы слово пополам. Они
/// выбрасываются: движки расходятся в том, пишут ли их внутри слова, отдельно
/// или вовсе нет (xpdf рассыпает урду на огласовки, `issue5874.pdf`), а слово
/// узнаётся по основным буквам. Признак знака — класс Bidi `NSM`: у всех
/// непробельных комбинирующих знаков он такой, и `unicode-bidi` уже в
/// зависимостях.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if matches!(unicode_bidi::bidi_class(c), unicode_bidi::BidiClass::NSM) {
            continue;
        }
        if is_ideographic(c) {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current).to_lowercase());
            }
            out.push(c.to_string());
        } else if c.is_alphanumeric() {
            current.push(c);
        } else if !current.is_empty() {
            out.push(std::mem::take(&mut current).to_lowercase());
        }
    }
    if !current.is_empty() {
        out.push(current.to_lowercase());
    }
    out
}

/// Сколько в тексте букв и цифр — мера «сколько текста», не зависящая от
/// того, как его разрезали на слова.
fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

fn is_ideographic(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30FF}'     // хирагана и катакана
        | '\u{3400}'..='\u{4DBF}'   // иероглифы, расширение A
        | '\u{4E00}'..='\u{9FFF}'   // основной блок иероглифов
        | '\u{F900}'..='\u{FAFF}'   // совместимые иероглифы
        | '\u{FF66}'..='\u{FF9F}'   // полуширинная катакана
        | '\u{20000}'..='\u{3134F}' // дополнительные плоскости
    )
}

/// Кракозябры эталона: байты двухбайтовой кодировки, прочитанные как Latin-1.
/// У `XiaoBiaoSong.pdf` xpdf выдаёт «¹ØÓÚºì¾ü» вместо «关于红军» — и, в отличие
/// от японского файла, ни слова в stderr. Признак — доля знаков U+0080…U+00FF
/// среди букв и цифр. Замер на корпусе: у кракозябр 100 %, у самого
/// «акцентированного» честного файла (`standard_fonts.pdf`, образцы шрифтов) —
/// 26 %; плотная исландская фраза доходит до 36 %. Порог — больше половины.
fn looks_garbled(text: &str) -> bool {
    let (mut letters, mut latin1) = (0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphanumeric()) {
        letters += 1;
        if ('\u{80}'..='\u{FF}').contains(&c) {
            latin1 += 1;
        }
    }
    letters >= MIN_WORDS && latin1 * 2 > letters
}

fn pairs(words: &[String]) -> impl Iterator<Item = String> + '_ {
    words.windows(2).map(|w| format!("{} {}", w[0], w[1]))
}

fn bag(items: impl Iterator<Item = String>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for item in items {
        *counts.entry(item).or_insert(0) += 1;
    }
    counts
}

fn f1(ours: &HashMap<String, usize>, theirs: &HashMap<String, usize>) -> f64 {
    let common: usize = ours.iter().map(|(w, n)| (*n).min(*theirs.get(w).unwrap_or(&0))).sum();
    let (a, b): (usize, usize) = (ours.values().sum(), theirs.values().sum());
    if a == 0 || b == 0 || common == 0 {
        return 0.0;
    }
    let (precision, recall) = (common as f64 / a as f64, common as f64 / b as f64);
    2.0 * precision * recall / (precision + recall)
}

// ---------------------------------------------------------------------------
// Отчёт
// ---------------------------------------------------------------------------

fn print_summary(rows: &[Row]) {
    let count = |label: &str| rows.iter().filter(|r| r.outcome.label() == label).count();
    println!(
        "корпус: {} файлов; сравнено {}, аннотации и поля {}, без текста {}, текст только у нас {}, эталон не прочёл {}, ошибки {}, падения {}, зависания {}",
        rows.len(),
        count("сравнен"),
        count("аннотации и поля — по решению"),
        count("без текста"),
        count("только у нас"),
        count("эталон не прочёл"),
        count("ошибка"),
        count("падение"),
        count("зависание"),
    );

    let scored: Vec<(&str, f64, f64)> = rows
        .iter()
        .filter_map(|r| match r.outcome {
            Outcome::Compared { word_f1, pair_f1, .. } => Some((r.name.as_str(), word_f1, pair_f1)),
            _ => None,
        })
        .collect();
    for (title, pick) in [("слова", 1usize), ("пары ", 2)] {
        let mut values: Vec<f64> = scored.iter().map(|s| if pick == 1 { s.1 } else { s.2 }).collect();
        if values.is_empty() {
            continue;
        }
        values.sort_by(f64::total_cmp);
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        println!(
            "{title}: медиана {:.3}, среднее {:.3}, 10-й процентиль {:.3}",
            values[values.len() / 2],
            mean,
            values[values.len() / 10]
        );
    }

    for (title, pick) in [("хуже всего по словам", 1usize), ("хуже всего по парам", 2)] {
        let mut worst = scored.clone();
        worst.sort_by(|a, b| {
            let (x, y) = if pick == 1 { (a.1, b.1) } else { (a.2, b.2) };
            x.total_cmp(&y)
        });
        println!("{title}:");
        for (name, w, p) in worst.iter().take(15) {
            println!("  слова {w:.3}  пары {p:.3}  {name}");
        }
    }

    for row in rows {
        match &row.outcome {
            Outcome::Crash(why) => println!("падение: {} — {why}", row.name),
            Outcome::Hang => println!("зависание: {}", row.name),
            Outcome::OnlyOurs { words, letters } => {
                println!("текст только у нас: {} — слов {words}, букв {letters}", row.name)
            }
            Outcome::Outside { word_f1, with_outside, .. } => println!(
                "аннотации и поля — по решению: {} — слова {word_f1:.3}, с их текстом {with_outside:.3}",
                row.name
            ),
            Outcome::Error(why) => println!("ошибка: {} — {why}", row.name),
            _ => {}
        }
    }
}

/// Отчёт — таблица с табуляцией: её открывает Excel, её сравнивает `diff`,
/// и её же читает следующий прогон как прежний.
fn to_tsv(rows: &[Row]) -> String {
    let mut out = String::from("файл\tисход\tслов у эталона\tслова\tпары\tпримечание\n");
    for row in rows {
        let (words, word_f1, pair_f1, note) = match &row.outcome {
            Outcome::Compared { words, word_f1, pair_f1 } => {
                (words.to_string(), format!("{word_f1:.4}"), format!("{pair_f1:.4}"), String::new())
            }
            Outcome::Outside { words, word_f1, with_outside } => (
                words.to_string(),
                format!("{word_f1:.4}"),
                String::new(),
                format!("с текстом аннотаций и полей: {with_outside:.4}"),
            ),
            Outcome::Error(why) | Outcome::Crash(why) => (String::new(), String::new(), String::new(), why.clone()),
            Outcome::OnlyOurs { words, letters } => {
                (String::new(), String::new(), String::new(), format!("у нас слов: {words}, букв: {letters}"))
            }
            Outcome::NoText { letters } if *letters > 0 => {
                (String::new(), String::new(), String::new(), format!("у нас букв: {letters}"))
            }
            _ => (String::new(), String::new(), String::new(), String::new()),
        };
        let note = note.replace(['\t', '\n', '\r'], " ");
        out.push_str(&format!("{}\t{}\t{words}\t{word_f1}\t{pair_f1}\t{note}\n", row.name, row.outcome.label()));
    }
    out
}

/// Строка прежнего отчёта.
struct Before {
    outcome: String,
    word_f1: Option<f64>,
    pair_f1: Option<f64>,
    /// Сколько букв видели мы, если файл был «только у нас» или «без
    /// текста». В отчётах до этой правки его нет.
    letters: Option<usize>,
}

fn from_tsv(text: &str) -> HashMap<String, Before> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            let name = cells.first()?;
            let number = |i: usize| cells.get(i).and_then(|v| v.parse::<f64>().ok());
            let letters = cells
                .get(5)
                .and_then(|note| note.split("букв: ").nth(1))
                .and_then(|tail| tail.split(|c: char| !c.is_ascii_digit()).next())
                .and_then(|digits| digits.parse().ok());
            let before = Before { outcome: cells.get(1)?.to_string(), word_f1: number(3), pair_f1: number(4), letters };
            Some((name.to_string(), before))
        })
        .collect()
}

/// Что стало хуже: мера просела больше допуска, файл перестал читаться,
/// программа начала на нём падать или у нас пропал текст, который видели
/// только мы.
///
/// Переходы в исход «аннотации и поля» и из него ухудшением не считаются:
/// это перекладка по решению, а не перемена в разборе.
fn regressions(before: &HashMap<String, Before>, rows: &[Row]) -> Vec<String> {
    let mut worse = Vec::new();
    for row in rows {
        let Some(then) = before.get(&row.name) else {
            continue;
        };
        let was = then.outcome.as_str();
        let was_broken = was == "падение" || was == "зависание";
        match &row.outcome {
            outcome if outcome.broke() && !was_broken => {
                worse.push(format!("  {}: был «{was}», стал «{}»", row.name, outcome.label()));
            }
            Outcome::Error(why) if was == "сравнен" => {
                worse.push(format!("  {}: читался, теперь ошибка — {why}", row.name));
            }
            Outcome::OnlyOurs { letters, .. } | Outcome::NoText { letters } if was == "только у нас" => {
                if let Some(before) = then.letters {
                    if letters * 2 < before {
                        worse.push(format!("  {}: текст был только у нас, букв {before} → {letters}", row.name));
                    }
                }
            }
            Outcome::Compared { word_f1, pair_f1, .. } if was == "сравнен" => {
                for (title, now, then) in [("слова", word_f1, then.word_f1), ("пары", pair_f1, then.pair_f1)] {
                    if let Some(then) = then {
                        if *now < then - TOLERANCE {
                            worse.push(format!("  {}: {title} {then:.3} → {now:.3}", row.name));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    worse
}

// ---------------------------------------------------------------------------
// Процессы
// ---------------------------------------------------------------------------

struct Finished {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Запускает команду с ограничением по времени; `None` — не уложилась.
///
/// Оба потока вывода вычитываются параллельно: процесс, упёршийся в
/// заполненный канал, ждал бы нас вечно, и это выглядело бы как зависание
/// разбора.
fn run(mut cmd: Command, timeout: Duration) -> Option<Finished> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().ok()?;
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    };
    Some(Finished {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    })
}

fn env_path(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(default))
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Проверка самих мер — без корпуса и без PDFium
// ---------------------------------------------------------------------------

#[test]
fn the_word_measure_ignores_order_and_the_pair_measure_does_not() {
    let reference = words("Первая строка текста, вторая строка текста.");
    let reversed = words("вторая строка текста. Первая строка текста,");
    let word = f1(&bag(reversed.iter().cloned()), &bag(reference.iter().cloned()));
    let pair = f1(&bag(pairs(&reversed)), &bag(pairs(&reference)));
    assert!((word - 1.0).abs() < 1e-9, "мешок слов порядок не видит: {word}");
    assert!(pair < 0.9, "пары соседних слов видят перестановку строк: {pair}");
}

#[test]
fn letters_on_separate_lines_score_low_on_words() {
    // Ровно так выглядела строка, которую разбор собрал по буквам.
    let reference = words("Пример строки на повёрнутой странице");
    let broken = words("П\nр\nи\nм\nе\nр строки на повёрнутой странице");
    let score = f1(&bag(broken.iter().cloned()), &bag(reference.iter().cloned()));
    assert!(score < 0.8, "слово, рассыпанное на буквы, обязано снижать меру: {score}");
}

#[test]
fn a_new_crash_or_a_drop_is_a_regression_and_noise_is_not() {
    let before = from_tsv(
        "файл\tисход\tслов у эталона\tслова\tпары\tпримечание\n\
         a.pdf\tсравнен\t100\t0.9800\t0.9500\t\n\
         b.pdf\tсравнен\t100\t0.9800\t0.9500\t\n\
         c.pdf\tэталон не прочёл\t\t\t\t\n\
         d.pdf\tсравнен\t100\t0.9000\t0.9000\t\n\
         e.pdf\tтолько у нас\t\t\t\tу нас слов: 80, букв: 400\n\
         f.pdf\tтолько у нас\t\t\t\tу нас слов: 48, букв: 400\n\
         g.pdf\tсравнен\t100\t0.3100\t0.2300\t\n\
         h.pdf\tтолько у нас\t\t\t\tу нас слов: 48\n",
    );
    let rows = vec![
        Row { name: "a.pdf".into(), outcome: Outcome::Compared { words: 100, word_f1: 0.97, pair_f1: 0.94 } },
        Row { name: "b.pdf".into(), outcome: Outcome::Compared { words: 100, word_f1: 0.98, pair_f1: 0.80 } },
        Row { name: "c.pdf".into(), outcome: Outcome::Hang },
        Row { name: "d.pdf".into(), outcome: Outcome::Compared { words: 100, word_f1: 0.95, pair_f1: 0.95 } },
        // Текст «только у нас» сократился впятеро — это потеря.
        Row { name: "e.pdf".into(), outcome: Outcome::NoText { letters: 80 } },
        // Буквы на месте, слов меньше двадцати — так выглядит арабский,
        // склеенный обратно в слова (`ArabicCIDTrueType.pdf`). Не потеря.
        Row { name: "f.pdf".into(), outcome: Outcome::NoText { letters: 390 } },
        // Перекладка в «аннотации и поля» — по решению, не ухудшение.
        Row { name: "g.pdf".into(), outcome: Outcome::Outside { words: 100, word_f1: 0.0, with_outside: 0.9 } },
        // В отчёте старого формата букв нет — судить не по чему.
        Row { name: "h.pdf".into(), outcome: Outcome::NoText { letters: 0 } },
    ];
    let worse = regressions(&before, &rows);
    assert_eq!(worse.len(), 3, "{worse:#?}");
    assert!(worse[0].contains("b.pdf") && worse[0].contains("пары"));
    assert!(worse[1].contains("c.pdf") && worse[1].contains("зависание"));
    assert!(worse[2].contains("e.pdf") && worse[2].contains("400 → 80"));
}

#[test]
fn comments_and_field_values_explain_a_gap_only_when_they_close_it() {
    let reference = words(
        "Quarterly report for the board of directors, prepared by finance. \
         Please double check the totals before the meeting on Friday morning.",
    );
    // Страница — первая фраза, вторая лежит в комментарии.
    let page = "Quarterly report for the board of directors, prepared by finance.";
    let comment = "Please double check the totals before the meeting on Friday morning.";
    assert!(matches!(compare(page, comment, &reference), Outcome::Outside { .. }));
    // Посторонний комментарий расхождения не объясняет: файл сравнивается как обычно.
    assert!(matches!(compare(page, "ok", &reference), Outcome::Compared { .. }));
    // Без комментариев — обычное сравнение.
    assert!(matches!(compare(page, "", &reference), Outcome::Compared { .. }));
}

#[test]
fn ideographs_count_one_by_one_whatever_the_line_breaks() {
    // Китайский абзац без пробелов: движки режут его на строки по-разному,
    // и мера не должна от этого зависеть.
    let reference = words("汉字文本，第二行");
    let split = words("汉字文\n本，第二行");
    assert_eq!(reference.len(), 7);
    let score = f1(&bag(split.iter().cloned()), &bag(reference.iter().cloned()));
    assert!((score - 1.0).abs() < 1e-9, "{score}");
    assert_eq!(words("PDF文件 test"), vec!["pdf", "文", "件", "test"]);
    // Хангыль пишется словами — его не режем.
    assert_eq!(words("한국어 문서"), vec!["한국어", "문서"]);
}

#[test]
fn garbled_oracle_output_is_told_from_accented_text() {
    // Ровно то, что xpdf выдал на XiaoBiaoSong.pdf.
    assert!(looks_garbled("¹ØÓÚºì¾ü×÷Õ½µÄÔ-Ôò £¨Ò»¾ÅÈýÆßÄê°ËÔÂÒ»ÈÕ£© ¶Ô¹ú·ÀÎÊÌâµÄÒâ¼û"));
    assert!(!looks_garbled(
        "À côté de l'église, Hélène a préféré déjeuner à l'hôtel où l'été dernier elle était."
    ));
    assert!(!looks_garbled("Þórður og Ásdís fóru út á bát með Ægi í gærkvöldi."));
}

#[test]
fn vowel_marks_do_not_split_a_word() {
    // «шалом» с огласовками: шин, точка шина, камац, ламед, вав, холам, мем.
    let hebrew = words("\u{05E9}\u{05C1}\u{05B8}\u{05DC}\u{05D5}\u{05B9}\u{05DD} x");
    assert_eq!(hebrew, vec!["\u{05E9}\u{05DC}\u{05D5}\u{05DD}", "x"]);
    // «катаба» с фатхами — и то же слово без них.
    let marked = words("\u{0643}\u{064E}\u{062A}\u{064E}\u{0628}\u{064E}");
    let bare = words("\u{0643}\u{062A}\u{0628}");
    assert_eq!(marked, bare);
    // Разложенная диакритика латиницы тоже не режет слово.
    assert_eq!(words("cafe\u{0301} au lait"), vec!["cafe", "au", "lait"]);
}
