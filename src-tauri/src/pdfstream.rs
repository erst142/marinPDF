//! Потоковая запись PDF: объекты уходят на диск по мере готовности.
//!
//! ## Зачем, если есть `lopdf`
//!
//! `lopdf::Document` держит в памяти **весь** документ до вызова `save`. Для
//! правки существующего файла это естественно, но для сборки книги из сотен
//! страниц означает, что к концу работы в памяти лежат все сжатые картинки
//! разом: пятьсот листов по полмегабайта — четверть гигабайта, и растёт это
//! линейно. Постраничное чтение исходника при этом ничего бы не дало.
//!
//! Здесь объект сериализуется и пишется в файл сразу, а в памяти остаётся
//! только его смещение — восемь байт на объект, для таблицы `xref`. Модель
//! объектов та же, что у `lopdf` (`Object`, `Dictionary`, `Stream`): свой здесь
//! только сериализатор, потому что писатель `lopdf` наружу не открыт.
//!
//! ## Формат записи
//!
//! Документ пишется в современном виде: мелкие объекты (словари, массивы)
//! уезжают в общий **объектный поток**, а таблица ссылок заменяется **потоком
//! ссылок**. Выигрыш зависит от числа объектов: на книге с сотнями страниц это
//! единицы процентов, на текстовой — десятки.
//!
//! ## Порядок объектов
//!
//! PDF не требует, чтобы объект шёл после ссылок на него. Поэтому номер можно
//! **зарезервировать** заранее ([`PdfStream::reserve`]) — например, для дерева
//! страниц, которое станет известно только в конце, или для шрифта, набор глифов
//! которого копится по мере чтения книги, — и записать объект позже.
//!
//! ## Что остаётся в памяти
//!
//! Потоки (картинки, содержимое страниц) уходят в файл сразу — это и была
//! причина появления писателя. Словари и массивы копятся до конца: их на
//! книгу сотни мегабайт не набирается, это десятки килобайт на страницу.
//!
//! ## Недописанный файл
//!
//! Пишется во временный файл рядом с целевым и переименовывается только в
//! [`PdfStream::finish`]. Оборванная на середине сборка не оставляет на месте
//! результата файл без таблицы `xref`, который выглядел бы как PDF и не
//! открывался бы ничем.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};

use crate::error::{AppError, AppResult};

/// Сколько объектов класть в один объектный поток.
///
/// Специального ограничения нет: поток может содержать сколько угодно
/// объектов. Число взято с запасом — на книгу в сотни страниц хватает одного
/// потока, а на тысячи страниц потоков будет несколько, и каждый со своей
/// записью в таблице ссылок.
const ОБЪЕКТОВ_В_ПОТОКЕ: usize = 2000;

/// Файл PDF, собираемый объект за объектом.
pub struct PdfStream {
    /// `Option` — чтобы в [`PdfStream::finish`] вынуть файл и закрыть его до
    /// переименования: Windows открытый файл не переименует.
    out: Option<BufWriter<File>>,
    /// Сколько байтов уже записано — смещение следующего объекта.
    position: u64,
    /// Смещения объектов, записанных прямо в файл (номер 1 — индекс 0).
    /// `None` — номер зарезервирован, но объект ещё не записан.
    offsets: Vec<Option<u64>>,
    /// Объекты, отложенные до конца: словари и массивы уедут в объектный
    /// поток. Ключ — номер объекта, значение — сам объект.
    packed: BTreeMap<u32, Object>,
    part: PathBuf,
    target: PathBuf,
    finished: bool,
}

impl PdfStream {
    /// Начинает файл: заголовок и метка двоичного содержимого.
    pub fn create(target: &Path) -> AppResult<PdfStream> {
        let part = partial_path(target);
        let file = File::create(&part).map_err(|error| {
            AppError::msg(format!("Не удалось создать {}: {error}", part.display()))
        })?;
        let mut stream = PdfStream {
            out: Some(BufWriter::with_capacity(1 << 16, file)),
            position: 0,
            offsets: Vec::new(),
            packed: BTreeMap::new(),
            part,
            target: target.to_path_buf(),
            finished: false,
        };
        // Четыре байта старше 127 во второй строке — знак для программ
        // передачи файлов, что внутри двоичные данные (ISO 32000-1, 7.5.2).
        stream.put(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n")?;
        Ok(stream)
    }

    /// Резервирует номер объекта, который будет записан позже.
    pub fn reserve(&mut self) -> ObjectId {
        self.offsets.push(None);
        (self.offsets.len() as u32, 0)
    }

    /// Записывает объект под зарезервированным номером.
    ///
    /// Поток уходит в файл сразу — он и был причиной появления этого писателя.
    /// Всё остальное (словари, массивы) откладывается до [`PdfStream::finish`]
    /// и уезжает в общий объектный поток.
    pub fn write(&mut self, id: ObjectId, object: &Object) -> AppResult<()> {
        let slot = (id.0 as usize)
            .checked_sub(1)
            .filter(|&index| index < self.offsets.len())
            .ok_or_else(|| AppError::msg(format!("Номер объекта {} не выдавался", id.0)))?;
        if self.offsets[slot].is_some() || self.packed.contains_key(&id.0) {
            return Err(AppError::msg(format!("Объект {} уже записан", id.0)));
        }
        match object {
            // Поток в объектный поток положить нельзя (ISO 32000-1, 7.5.7) —
            // он остаётся отдельным объектом.
            Object::Stream(_) => self.write_direct(id, object),
            _ => {
                self.packed.insert(id.0, object.clone());
                Ok(())
            }
        }
    }

    /// Выдаёт номер и сразу записывает объект.
    pub fn add(&mut self, object: &Object) -> AppResult<ObjectId> {
        let id = self.reserve();
        self.write(id, object)?;
        Ok(id)
    }

    /// Переносит объекты, собранные в отдельном документе `lopdf`, со сменой
    /// номеров. Объект `root` встаёт на заранее зарезервированный `as_id` — так
    /// на него можно было ссылаться ещё до того, как он был собран.
    ///
    /// Нужен шрифту: [`crate::textfont::TextFont::install`] умеет писать только
    /// в `lopdf::Document`, а переписывать его ради потоковой записи значило
    /// бы держать две версии одного кода. Потоки сжимаются здесь же, как это
    /// сделал бы `pdfdoc::save`.
    pub fn absorb(&mut self, scratch: &Document, root: ObjectId, as_id: ObjectId) -> AppResult<()> {
        let mut renumber = std::collections::HashMap::new();
        for &id in scratch.objects.keys() {
            let new = if id == root { as_id } else { self.reserve() };
            renumber.insert(id, new);
        }
        for (id, object) in &scratch.objects {
            let mut object = object.clone();
            relink(&mut object, &renumber);
            if let Object::Stream(stream) = &mut object {
                if stream.allows_compression {
                    stream.compress()?;
                }
            }
            self.write(renumber[id], &object)?;
        }
        Ok(())
    }

    /// Закрывает документ: пишет объектный поток, поток ссылок и хвост, потом
    /// переименовывает файл в целевой.
    ///
    /// Номер, зарезервированный и так и не записанный, получает объект `null`:
    /// это законный объект, в отличие от дыры в таблице, где пришлось бы
    /// вести цепочку свободных номеров.
    pub fn finish(mut self, catalog: ObjectId, info: Option<ObjectId>) -> AppResult<PathBuf> {
        for index in 0..self.offsets.len() {
            let номер = index as u32 + 1;
            if self.offsets[index].is_none() && !self.packed.contains_key(&номер) {
                self.write_direct((номер, 0), &Object::Null)?;
            }
        }

        // Номера объектных потоков и потока ссылок — за концом выданных.
        // Где объект лежит: номер потока и индекс внутри него.
        let mut место: BTreeMap<u32, (u32, u16)> = BTreeMap::new();

        // Отложенные объекты забираем из структуры: дальше `self` меняется, а
        // ссылки на объекты должны остаться в силе.
        let packed = std::mem::take(&mut self.packed);

        // Объектные потоки: словари и массивы, каждый со своим смещением
        // внутри потока. Смещения считаются от начала тела потока, а не от
        // начала файла (ISO 32000-1, 7.5.7).
        let mut текущая: Vec<(&u32, &Object)> = Vec::new();
        let mut группы: Vec<Vec<(&u32, &Object)>> = Vec::new();
        for пара in packed.iter() {
            текущая.push(пара);
            if текущая.len() >= ОБЪЕКТОВ_В_ПОТОКЕ {
                группы.push(std::mem::take(&mut текущая));
            }
        }
        if !текущая.is_empty() {
            группы.push(текущая);
        }

        for группа in &группы {
            let номер_потока = self.reserve();
            let mut пары = String::new();
            let mut тела = Vec::new();
            for (номер, объект) in группа {
                let начало = тела.len();
                serialize(&mut тела, объект)?;
                пары.push_str(&format!("{номер} {начало} "));
            }
            let mut содержимое = пары.into_bytes();
            let first = содержимое.len();
            содержимое.extend_from_slice(&тела);
            let сжатое = сжать(&содержимое)?;

            let mut словарь = Dictionary::new();
            словарь.set("Type", Object::Name(b"ObjStm".to_vec()));
            словарь.set("N", Object::Integer(группа.len() as i64));
            словарь.set("First", Object::Integer(first as i64));
            словарь.set("Filter", Object::Name(b"FlateDecode".to_vec()));
            словарь.set("Length", Object::Integer(сжатое.len() as i64));
            let mut body = Vec::new();
            write!(body, "{} 0 obj\n", номер_потока.0)?;
            serialize(&mut body, &Object::Stream(Stream::new(словарь, сжатое)))?;
            body.extend_from_slice(b"\nendobj\n");
            self.write_body(номер_потока, &body)?;

            for (индекс, (номер, _)) in группа.iter().enumerate() {
                место.insert(**номер, (номер_потока.0, индекс as u16));
            }
        }

        // Поток ссылок: по записи на объект — тип, смещение (или номер потока) и
        // третье поле (поколение или индекс внутри потока).
        let номер_ссылок = self.reserve();
        let xref_at = self.position;
        if xref_at > u32::MAX as u64 {
            return Err(AppError::msg(
                "Документ больше 4 ГБ: поток ссылок его не опишет",
            ));
        }
        let count = номер_ссылок.0 as usize + 1;
        let mut записи = Vec::with_capacity(count * 7);
        // Нулевой объект — свободный.
        записи.push(0u8);
        записи.extend_from_slice(&0u32.to_be_bytes());
        записи.extend_from_slice(&65535u16.to_be_bytes());

        for номер in 1..номер_ссылок.0 {
            if let Some((поток, индекс)) = место.get(&номер) {
                // Объект лежит в объектном потоке.
                записи.push(2u8);
                записи.extend_from_slice(&поток.to_be_bytes());
                записи.extend_from_slice(&индекс.to_be_bytes());
            } else {
                let смещение = self.offsets[(номер as usize) - 1].unwrap_or(0);
                if смещение > u32::MAX as u64 {
                    return Err(AppError::msg(
                        "Документ больше 4 ГБ: поток ссылок его не опишет",
                    ));
                }
                записи.push(1u8);
                записи.extend_from_slice(&(смещение as u32).to_be_bytes());
                записи.extend_from_slice(&0u16.to_be_bytes());
            }
        }
        // Сам поток ссылок — он последний, и его смещение известно заранее.
        записи.push(1u8);
        записи.extend_from_slice(&(xref_at as u32).to_be_bytes());
        записи.extend_from_slice(&0u16.to_be_bytes());

        let сжатые_записи = сжать(&записи)?;
        let mut словарь = Dictionary::new();
        словарь.set("Type", Object::Name(b"XRef".to_vec()));
        словарь.set("Size", Object::Integer(count as i64));
        словарь.set(
            "W",
            Object::Array(vec![
                Object::Integer(1),
                Object::Integer(4),
                Object::Integer(2),
            ]),
        );
        словарь.set(
            "Index",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(count as i64),
            ]),
        );
        словарь.set("Root", Object::Reference(catalog));
        if let Some(info) = info {
            словарь.set("Info", Object::Reference(info));
        }
        // `/ID` обязателен (см. `pdfdoc::ensure_file_id`); у нового файла обе
        // половины совпадают.
        let id = uuid::Uuid::new_v4().as_bytes().to_vec();
        словарь.set(
            "ID",
            Object::Array(vec![
                Object::String(id.clone(), StringFormat::Hexadecimal),
                Object::String(id, StringFormat::Hexadecimal),
            ]),
        );
        словарь.set("Filter", Object::Name(b"FlateDecode".to_vec()));
        словарь.set("Length", Object::Integer(сжатые_записи.len() as i64));

        let mut body = Vec::new();
        write!(body, "{} 0 obj\n", номер_ссылок.0)?;
        serialize(&mut body, &Object::Stream(Stream::new(словарь, сжатые_записи)))?;
        body.extend_from_slice(b"\nendobj\n");
        self.put(&body)?;
        write!(body, "\nstartxref\n{xref_at}\n%%EOF\n")?;
        self.put(&body)?;

        if let Some(out) = self.out.take() {
            drop(out.into_inner().map_err(|error| AppError::Io(error.into_error()))?);
        }
        std::fs::rename(&self.part, &self.target)?;
        self.finished = true;
        Ok(self.target.clone())
    }

    /// Пишет объект прямо в файл — так поступают потоки и пустые объекты.
    fn write_direct(&mut self, id: ObjectId, object: &Object) -> AppResult<()> {
        let slot = (id.0 as usize)
            .checked_sub(1)
            .filter(|&index| index < self.offsets.len())
            .ok_or_else(|| AppError::msg(format!("Номер объекта {} не выдавался", id.0)))?;
        if self.offsets[slot].is_some() {
            return Err(AppError::msg(format!("Объект {} уже записан", id.0)));
        }
        let mut body = Vec::new();
        write!(body, "{} 0 obj\n", id.0)?;
        serialize(&mut body, object)?;
        body.extend_from_slice(b"\nendobj\n");
        self.write_body(id, &body)
    }

    /// Записывает уже собранное тело объекта и запоминает его смещение.
    fn write_body(&mut self, id: ObjectId, body: &[u8]) -> AppResult<()> {
        let slot = (id.0 as usize)
            .checked_sub(1)
            .filter(|&index| index < self.offsets.len())
            .ok_or_else(|| AppError::msg(format!("Номер объекта {} не выдавался", id.0)))?;
        self.offsets[slot] = Some(self.position);
        self.put(body)
    }

    fn put(&mut self, bytes: &[u8]) -> AppResult<()> {
        let out = self
            .out
            .as_mut()
            .ok_or_else(|| AppError::msg("Запись в уже закрытый PDF"))?;
        out.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }
}

/// Сжимает содержимое потока: картинки и содержимое страниц уже сжаты своими
/// фильтрами, а словари и записи ссылок — нет.
fn сжать(данные: &[u8]) -> AppResult<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(данные)?;
    Ok(encoder.finish()?)
}

impl Drop for PdfStream {
    fn drop(&mut self) {
        if !self.finished {
            // Сначала закрыть: открытый файл Windows не удалит.
            drop(self.out.take());
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

/// Временный файл сборки: рядом с целевым, чтобы переименование не
/// превращалось в копирование между дисками.
fn partial_path(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| "document.pdf".into());
    name.push(".part");
    target.with_file_name(name)
}

/// Заменяет номера в ссылках по таблице.
fn relink(object: &mut Object, renumber: &std::collections::HashMap<ObjectId, ObjectId>) {
    match object {
        Object::Reference(id) => {
            if let Some(new) = renumber.get(id) {
                *id = *new;
            }
        }
        Object::Array(items) => items.iter_mut().for_each(|item| relink(item, renumber)),
        Object::Dictionary(dict) => dict.iter_mut().for_each(|(_, value)| relink(value, renumber)),
        Object::Stream(stream) => stream
            .dict
            .iter_mut()
            .for_each(|(_, value)| relink(value, renumber)),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Сериализация
// ---------------------------------------------------------------------------

/// Пишет объект в синтаксисе PDF (ISO 32000-1, 7.3).
pub fn serialize(out: &mut Vec<u8>, object: &Object) -> AppResult<()> {
    match object {
        Object::Null => out.extend_from_slice(b"null"),
        Object::Boolean(value) => out.extend_from_slice(if *value { b"true" } else { b"false" }),
        Object::Integer(value) => write!(out, "{value}")?,
        Object::Real(value) => write_real(out, *value),
        Object::Name(name) => write_name(out, name),
        Object::String(bytes, StringFormat::Literal) => write_literal(out, bytes),
        Object::String(bytes, StringFormat::Hexadecimal) => {
            out.push(b'<');
            for byte in bytes {
                write!(out, "{byte:02X}")?;
            }
            out.push(b'>');
        }
        Object::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b' ');
                }
                serialize(out, item)?;
            }
            out.push(b']');
        }
        Object::Dictionary(dict) => write_dictionary(out, dict, None)?,
        Object::Stream(stream) => write_stream(out, stream)?,
        Object::Reference(id) => write!(out, "{} {} R", id.0, id.1)?,
    }
    Ok(())
}

fn write_dictionary(out: &mut Vec<u8>, dict: &Dictionary, length: Option<usize>) -> AppResult<()> {
    out.extend_from_slice(b"<<");
    for (key, value) in dict.iter() {
        if length.is_some() && key.as_slice() == b"Length" {
            continue;
        }
        write_name(out, key);
        out.push(b' ');
        serialize(out, value)?;
    }
    if let Some(length) = length {
        write!(out, "/Length {length}")?;
    }
    out.extend_from_slice(b">>");
    Ok(())
}

/// Поток: длину берём у содержимого, а не из словаря — словарь мог достаться
/// от кода, который содержимое потом поменял.
fn write_stream(out: &mut Vec<u8>, stream: &Stream) -> AppResult<()> {
    write_dictionary(out, &stream.dict, Some(stream.content.len()))?;
    out.extend_from_slice(b"\nstream\n");
    out.extend_from_slice(&stream.content);
    out.extend_from_slice(b"\nendstream");
    Ok(())
}

/// Число без экспоненты: запись `1e-7` PDF не понимает.
///
/// `Display` у `f32` экспоненты не ставит, но выдаёт хвост из девяти знаков
/// там, где хватило бы четырёх, — на тысячах координат текстового слоя это
/// заметная доля файла. Бесконечность и `NaN` в PDF не выразить вовсе;
/// вместо них ноль — так объект хотя бы разберётся.
fn write_real(out: &mut Vec<u8>, value: f32) {
    if !value.is_finite() {
        out.push(b'0');
        return;
    }
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    out.extend_from_slice(if text.is_empty() || text == "-" { b"0" } else { text.as_bytes() });
}

/// Число таким, каким его прочтёт читалка после [`write_real`]: четыре знака
/// после запятой.
///
/// Нужно там, где одно и то же число уходит в файл двумя путями. Размер листа
/// пишется здесь, в `MediaBox`, а масштаб картинки — в потоке содержимого
/// через `lopdf::Content`, полной точностью `f32`. Разница в пятом знаке
/// (426.4186 против 426.41864) — это картинка на волосок шире листа, и PDFium
/// округляет её рамку наружу: 764 столбца растягиваются в 765, и половина
/// листа съезжает на пиксель. Приведённое число оба пути пишут одинаково.
pub fn as_written(value: f32) -> f32 {
    if !value.is_finite() {
        return 0.0;
    }
    format!("{value:.4}").parse().unwrap_or(value)
}

/// Имя: всё, что не печатный ASCII, и разделители идут как `#XX` (7.3.5).
fn write_name(out: &mut Vec<u8>, name: &[u8]) {
    out.push(b'/');
    for &byte in name {
        let delimiter = matches!(
            byte,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%' | b'#'
        );
        if (0x21..=0x7E).contains(&byte) && !delimiter {
            out.push(byte);
        } else {
            out.extend_from_slice(format!("#{byte:02X}").as_bytes());
        }
    }
}

/// Литеральная строка: обратная косая и скобки экранируются, управляющие
/// байты — восьмеричной записью, чтобы переводы строк внутри не менялись при
/// пересылке файла (7.3.4.2).
fn write_literal(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'(');
    for &byte in bytes {
        match byte {
            b'\\' | b'(' | b')' => {
                out.push(b'\\');
                out.push(byte);
            }
            0x20..=0x7E => out.push(byte),
            _ => out.extend_from_slice(format!("\\{byte:03o}").as_bytes()),
        }
    }
    out.push(b')');
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    fn text(object: Object) -> String {
        let mut out = Vec::new();
        serialize(&mut out, &object).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Есть ли в файле фрагмент байтов.
    fn есть(файл: &[u8], фрагмент: &[u8]) -> bool {
        файл.windows(фрагмент.len()).any(|окно| окно == фрагмент)
    }

    #[test]
    fn names_escape_delimiters_and_non_ascii() {
        assert_eq!(text(Object::Name(b"Font".to_vec())), "/Font");
        assert_eq!(text(Object::Name(b"A B#(".to_vec())), "/A#20B#23#28");
        assert_eq!(text(Object::Name("Ш".as_bytes().to_vec())), "/#D0#A8");
    }

    #[test]
    fn literal_strings_survive_parentheses_and_line_breaks() {
        assert_eq!(
            text(Object::String(b"a(b)\\c\n".to_vec(), StringFormat::Literal)),
            "(a\\(b\\)\\\\c\\012)"
        );
    }

    #[test]
    fn a_number_as_written_reads_back_the_same_from_both_writers() {
        // Размеры листов корпуса DjVu, на которых картинка выходила на волосок
        // шире `MediaBox`: 764 × 72 / 129 и 770 × 72 / 130.
        for value in [764.0f32 * 72.0 / 129.0, 770.0 * 72.0 / 130.0, 595.2756, 1.0, 0.5] {
            let snapped = as_written(value);
            let ours = text(Object::Real(snapped));
            let content = lopdf::content::Content {
                operations: vec![lopdf::content::Operation::new("cm", vec![Object::Real(snapped)])],
            }
            .encode()
            .unwrap();
            let theirs = String::from_utf8(content).unwrap();
            let theirs = theirs.trim().trim_end_matches("cm").trim();
            assert_eq!(ours.parse::<f32>().unwrap(), theirs.parse::<f32>().unwrap(), "{value}: {ours} и {theirs}");
            assert_eq!(as_written(snapped), snapped, "приведение устойчиво");
        }
    }

    #[test]
    fn reals_are_short_and_never_exponential() {
        assert_eq!(text(Object::Real(1.0)), "1");
        assert_eq!(text(Object::Real(0.5)), "0.5");
        assert_eq!(text(Object::Real(-12.25)), "-12.25");
        assert_eq!(text(Object::Real(1e-7)), "0");
        assert_eq!(text(Object::Real(595.2756)), "595.2756");
        assert_eq!(text(Object::Real(f32::NAN)), "0");
    }

    #[test]
    fn stream_length_comes_from_the_content() {
        let mut stream = Stream::new(dictionary! { "Type" => "XObject" }, b"12345".to_vec());
        // Словарь врёт — писатель обязан поверить содержимому.
        stream.dict.set("Length", 99);
        let written = text(Object::Stream(stream));
        assert!(written.contains("/Length 5"), "{written}");
        assert!(!written.contains("99"), "{written}");
        assert!(written.ends_with("stream\n12345\nendstream"), "{written}");
    }

    #[test]
    fn a_streamed_file_is_read_back_by_lopdf() {
        let dir = std::env::temp_dir().join(format!("pdfstream-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.pdf");

        let mut pdf = PdfStream::create(&target).unwrap();
        let pages = pdf.reserve();
        let content = pdf
            .add(&Object::Stream(Stream::new(dictionary! {}, b"0 0 m 10 10 l S".to_vec())))
            .unwrap();
        let page = pdf
            .add(&Object::Dictionary(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages),
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
                "Contents" => Object::Reference(content),
            }))
            .unwrap();
        // Зарезервированный и забытый номер не должен ломать таблицу.
        let _forgotten = pdf.reserve();
        pdf.write(
            pages,
            &Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Count" => 1,
                "Kids" => vec![Object::Reference(page)],
            }),
        )
        .unwrap();
        let catalog = pdf
            .add(&Object::Dictionary(dictionary! {
                "Type" => "Catalog",
                "Pages" => Object::Reference(pages),
            }))
            .unwrap();
        pdf.finish(catalog, None).unwrap();

        assert!(!partial_path(&target).exists(), "временный файл переименован");
        let doc = Document::load(&target).expect("lopdf читает результат");
        assert_eq!(doc.get_pages().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_abandoned_build_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("pdfstream-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.pdf");
        {
            let mut pdf = PdfStream::create(&target).unwrap();
            pdf.add(&Object::Null).unwrap();
        }
        assert!(!target.exists());
        assert!(!partial_path(&target).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Собранный документ должен уехать в современный формат: словари — в
    /// общий объектный поток, ссылки — в поток ссылок, а не в таблицу.
    #[test]
    fn a_streamed_file_uses_object_streams() {
        let dir = std::env::temp_dir().join(format!("pdfstream-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("out.pdf");

        let mut pdf = PdfStream::create(&target).unwrap();
        let pages = pdf.reserve();
        let content = pdf
            .add(&Object::Stream(Stream::new(dictionary! {}, b"0 0 m 10 10 l S".to_vec())))
            .unwrap();
        let page = pdf
            .add(&Object::Dictionary(dictionary! {
                "Type" => "Page",
                "Parent" => Object::Reference(pages),
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 100.into()],
                "Contents" => Object::Reference(content),
            }))
            .unwrap();
        pdf.write(
            pages,
            &Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Count" => 1,
                "Kids" => vec![Object::Reference(page)],
            }),
        )
        .unwrap();
        let catalog = pdf
            .add(&Object::Dictionary(dictionary! {
                "Type" => "Catalog",
                "Pages" => Object::Reference(pages),
            }))
            .unwrap();
        pdf.finish(catalog, None).unwrap();

        let bytes = std::fs::read(&target).expect("прочитать файл");
        assert!(
            есть(&bytes, b"/ObjStm"),
            "в файле должен быть объектный поток"
        );
        assert!(есть(&bytes, b"/XRef"), "ссылки должны быть потоком");
        assert!(
            !есть(&bytes, b"\nxref\n"),
            "классической таблицы ссылок быть не должно"
        );

        // И документ должен читаться: страница на месте, содержимое цело.
        let doc = Document::load(&target).expect("lopdf читает результат");
        assert_eq!(doc.get_pages().len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
