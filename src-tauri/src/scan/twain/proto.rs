//! Словарь общения с процессом-посредником.
//!
//! Этот файл компилируется **дважды**: в составе ядра и в составе
//! 32-разрядного посредника (`twain-worker`), который подключает его через
//! `#[path]`. Отсюда правило: здесь не должно быть ничего, кроме `serde` и
//! стандартной библиотеки. Ни типов из `scan::backend`, ни обращений к
//! системе — иначе посреднику пришлось бы тащить за собой половину ядра
//! вместе с PDFium и ONNX Runtime, а он должен собираться за секунды.
//!
//! Перевод в общие типы интерфейса (`ColourMode`, `ScannerDevice` и прочие)
//! делает сторона ядра, в `super`.
//!
//! ## Как устроен обмен
//!
//! Управление — строки JSON, по одной на сообщение, через `stdin`/`stdout`
//! посредника. Компактный JSON не содержит переводов строки внутри себя
//! (в строковых значениях они экранируются), поэтому разделителя `\n`
//! достаточно, и разбирать поток можно обычным `BufRead::read_line`.
//!
//! Растр по этому каналу **не идёт**. Лист в 600 dpi формата A4 — это около
//! ста мегабайт; в JSON он превратился бы в base64 вдвое большего объёма,
//! который обе стороны ещё и перекодируют. Вместо этого посредник кладёт
//! пиксели в именованную секцию общей памяти и присылает сюда только её имя
//! и размеры — см. [`super::shm`].

use serde::{Deserialize, Serialize};

/// Что ядро просит у посредника.
///
/// Первое сообщение задаёт всю работу процесса: посредник живёт ровно одну
/// операцию. Дальше по этому же каналу приходят только [`Command::Cancel`] и
/// [`Command::Ack`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Command {
    /// Перечислить установленные источники.
    List,
    /// Показать системный выбор источника.
    Select,
    /// Спросить у источника, что он умеет.
    Capabilities { name: Option<String> },
    /// Отсканировать пачку.
    Scan(Job),
    /// Прервать начатое сканирование.
    Cancel,
    /// Кадр забран — секцию можно освобождать.
    Ack,
}

/// Задание на сканирование в том виде, в каком его понимает протокол.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// Имя источника, как его назвал сам драйвер. Пусто — источник по
    /// умолчанию.
    pub name: Option<String>,
    pub dpi: u32,
    pub colour: Colour,
    pub source: Paper,
    /// Сколько листов брать. 0 — пока не кончатся.
    pub pages: u32,
    /// Показать окно настроек самого драйвера.
    pub native_ui: bool,
}

/// Цветность. Значения совпадают с `scan::backend::ColourMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Colour {
    Colour,
    Grayscale,
    BlackAndWhite,
}

/// Откуда берётся бумага. Значения совпадают с `scan::backend::PaperSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Paper {
    Flatbed,
    Feeder,
    Duplex,
}

/// Что посредник рассказывает о ходе дел.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "camelCase")]
pub enum Event {
    /// Диспетчер загружен, протокол готов. Приходит первым.
    Ready {
        /// Какой именно диспетчер удалось загрузить — для разбора неполадок.
        dsm: String,
    },
    Devices {
        items: Vec<Device>,
        /// Почему список оборвался, если он оборвался не по-хорошему.
        #[serde(default)]
        note: Option<String>,
    },
    Selected { name: Option<String> },
    Capabilities(Caps),
    Progress {
        page: u32,
        pages_done: u32,
        percent: u32,
        message: String,
    },
    /// Посредник жив.
    ///
    /// Два разных смысла, и путать их нельзя.
    ///
    /// `busy: false` — признак идёт **из рабочего цикла**: посредник крутит
    /// очередь сообщений и получает управление обратно. Зависший драйвер не
    /// возвращает управление из `DS_Entry`, и такой признак замолкает вместе
    /// с ним. Поэтому тишина здесь означает именно зависание.
    ///
    /// `busy: true` — посредник находится **внутри** длинного вызова к
    /// драйверу (приём листа), и признак подаёт сторожевой поток. Отличить
    /// здесь работу от зависания нельзя в принципе: лист физически
    /// сканируется как раз в это время. Единственное, что можно, — ограничить
    /// это время сверху, чем ядро и занимается.
    Beat { busy: bool },
    /// Готовый лист лежит в общей памяти.
    Frame(Frame),
    Done {
        dpi: u32,
        notes: Vec<String>,
        cancelled: bool,
    },
    Failed { message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub name: String,
    pub family: String,
    pub vendor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Caps {
    pub name: String,
    /// Перечень разрешений. Пусто — источник назвал диапазон или промолчал.
    pub resolutions: Vec<u32>,
    /// Диапазон: минимум, максимум, шаг.
    pub range: Option<[u32; 3]>,
    pub colours: Vec<Colour>,
    pub feeder: bool,
    pub duplex: bool,
    pub notes: Vec<String>,
}

/// Расположение готового растра в общей памяти.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    /// Имя секции в пространстве имён `Local\`.
    pub section: String,
    pub width: u32,
    pub height: u32,
    pub kind: Pixel,
    /// Размер полезных данных в байтах.
    pub len: u64,
}

/// Как уложены пиксели. Плотно, без выравнивания строк: сдвиги DIB посредник
/// уже разобрал.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pixel {
    /// Один байт на пиксель.
    Gray8,
    /// Три байта на пиксель, порядок красный-зелёный-синий.
    Rgb8,
}

impl Pixel {
    pub fn channels(self) -> usize {
        match self {
            Pixel::Gray8 => 1,
            Pixel::Rgb8 => 3,
        }
    }
}

/// Код возврата посредника, когда он сам понял, что не справился.
///
/// Всё, что отличается и от нуля, и от него, — это уже аварийное завершение
/// в чужом коде, и ядро расшифровывает такой код как исключение системы.
pub const EXIT_FAILED: i32 = 2;

// ---------------------------------------------------------------------------
// Кадрирование потока
// ---------------------------------------------------------------------------

/// Пишет одно сообщение и сразу проталкивает его.
///
/// Сброс буфера обязателен: обе стороны ждут ответа на то, что отправили, и
/// сообщение, застрявшее в буфере трубы, — это взаимная блокировка.
pub fn send<W: std::io::Write, T: Serialize>(out: &mut W, value: &T) -> std::io::Result<()> {
    let line = serde_json::to_string(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Разбирает строку, прочитанную из канала.
///
/// Мусор молча пропускается: драйверы иногда печатают в стандартный вывод
/// своё, и падать из-за чужой отладочной строки протокол не должен.
pub fn parse<T: for<'de> Deserialize<'de>>(line: &str) -> Option<T> {
    // Метку порядка байтов срезаем до разбора. Формально в UTF-8 её быть не
    // должно, но её приписывает всё подряд — от `Out-File` в PowerShell до
    // сторонних средств отладки, — а `serde_json` на ней спотыкается, и
    // выглядит это как молчащий канал.
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str(line).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_survive_a_round_trip() {
        let job = Command::Scan(Job {
            name: Some("Сетевой МФУ".into()),
            dpi: 300,
            colour: Colour::Grayscale,
            source: Paper::Feeder,
            pages: 0,
            native_ui: true,
        });

        let mut buffer = Vec::new();
        send(&mut buffer, &job).expect("записать команду");

        let text = String::from_utf8(buffer).expect("команда должна быть текстом");
        assert!(
            text.ends_with('\n') && text.matches('\n').count() == 1,
            "сообщение обязано занимать ровно одну строку: {text}"
        );

        let back: Command = parse(&text).expect("разобрать команду");
        match back {
            Command::Scan(job) => {
                assert_eq!(job.dpi, 300);
                assert_eq!(job.colour, Colour::Grayscale);
                assert_eq!(job.source, Paper::Feeder);
                assert!(job.native_ui);
            }
            other => panic!("получили не то: {other:?}"),
        }
    }

    #[test]
    fn events_survive_a_round_trip() {
        let frame = Event::Frame(Frame {
            section: "Local\\marinpdf-twain-1-0".into(),
            width: 1240,
            height: 1754,
            kind: Pixel::Rgb8,
            len: 1240 * 1754 * 3,
        });

        let mut buffer = Vec::new();
        send(&mut buffer, &frame).expect("записать событие");
        let text = String::from_utf8(buffer).expect("событие должно быть текстом");

        match parse::<Event>(&text).expect("разобрать событие") {
            Event::Frame(frame) => {
                assert_eq!(frame.width, 1240);
                assert_eq!(frame.kind.channels(), 3);
                assert_eq!(frame.len, frame.width as u64 * frame.height as u64 * 3);
            }
            other => panic!("получили не то: {other:?}"),
        }
    }

    /// Перевод строки внутри сообщения разорвал бы кадрирование.
    #[test]
    fn a_newline_inside_a_message_is_escaped() {
        let event = Event::Failed {
            message: "первая строка\nвторая строка".into(),
        };
        let mut buffer = Vec::new();
        send(&mut buffer, &event).expect("записать событие");
        let text = String::from_utf8(buffer).expect("текст");
        assert_eq!(text.matches('\n').count(), 1, "получили {text}");

        match parse::<Event>(&text).expect("разобрать") {
            Event::Failed { message } => assert!(message.contains('\n')),
            other => panic!("получили не то: {other:?}"),
        }
    }

    /// Мусор в канале не должен валить разбор.
    #[test]
    fn rubbish_in_the_channel_is_ignored() {
        assert!(parse::<Event>("не JSON вовсе").is_none());
        assert!(parse::<Event>("   ").is_none());
        assert!(parse::<Event>("{\"ev\":\"такого события нет\"}").is_none());
    }
}
